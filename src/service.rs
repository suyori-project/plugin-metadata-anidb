//! ConnectRPC `PluginLifecycle` and `MetadataPluginService` implementation for AniDB.

use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::RwLock;

use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::buffa_types::google::protobuf::Struct;
use suyori_contracts::connectrpc::{
    ConnectError, Encodable, ErrorCode, RequestContext, Response, ServiceRequest, ServiceResult,
};
use suyori_contracts::suyori::common::v1::{ExternalId, MediaDomain};
use suyori_contracts::suyori::plugin::v1::{
    BatchGetMediaMetadataRequest, BatchGetMediaMetadataResponse, GetEpisodesMetadataRequest,
    GetEpisodesMetadataResponse, GetMediaMetadataRequest, GetMediaMetadataResponse,
    GetMetadataCapabilitiesRequest, GetMetadataCapabilitiesResponse, MetadataCapabilities,
    MetadataPluginService, PluginCategory, PluginManifest, RateLimitBucket,
    SearchMediaMetadataRequest, SearchMediaMetadataResponse,
};
use suyori_plugin_sdk::{ConfigValidation, HealthReport, ManifestBuilder, PluginLifecycle};

use crate::AniDbError;
use crate::cache::AnimeCache;
use crate::config::{AniDbConfig, TitleIndexEntry, validate_declarative_config};
use crate::rate_limit::PoliteRateLimiter;
use crate::search::search_title_index;
use crate::upstream::fetch_anime_upstream;
use crate::xml::{
    AnimeParseOptions, ParsedAnime, load_title_dump_file, sort_by_preferred_languages,
};

/// Canonical Suyori plugin manifest identifier for AniDB metadata.
pub const PLUGIN_ID: &str = "metadata_anidb";

/// Maximum batch size accepted by `BatchGetMediaMetadata`.
pub const MAX_BATCH_SIZE: u32 = 25;

#[derive(Debug)]
struct AniDbInner {
    manifest: PluginManifest,
    config: AniDbConfig,
    http: reqwest::Client,
    rate_limiter: PoliteRateLimiter,
    cache: AnimeCache,
    title_index: Vec<TitleIndexEntry>,
    title_dump_warning: Option<String>,
    client_registration_error: RwLock<Option<String>>,
}

/// AniDB metadata plugin handler implementing both [`PluginLifecycle`] and
/// [`MetadataPluginService`].
#[derive(Debug, Clone)]
pub struct AniDbPlugin {
    inner: Arc<AniDbInner>,
}

impl AniDbPlugin {
    /// Construct a validated AniDB plugin instance.
    pub fn try_new(config: AniDbConfig) -> Result<Self, AniDbError> {
        config.validate()?;
        let http = reqwest::Client::builder()
            .user_agent(config.user_agent.clone())
            .timeout(config.request_timeout)
            .build()
            .map_err(|err| AniDbError::HttpClient(err.to_string()))?;

        let mut title_index = config.in_memory_titles.clone();
        if let Some(path) = &config.title_dump_file {
            let loaded = load_title_dump_file(path)?;
            title_index.extend(loaded);
        }
        title_index.sort_by_key(|entry| entry.aid);

        let manifest = build_manifest(&config)?;
        let rate_limiter =
            PoliteRateLimiter::with_ban_cooldown(config.min_request_interval, config.ban_cooldown);
        let cache = AnimeCache::new(
            config.cache_ttl,
            config.negative_cache_ttl,
            config.max_cache_entries,
            config.cache_dir.clone(),
        );

        Ok(Self {
            inner: Arc::new(AniDbInner {
                manifest,
                config,
                http,
                rate_limiter,
                cache,
                title_index,
                title_dump_warning: None,
                client_registration_error: RwLock::new(None),
            }),
        })
    }

    /// Construct an AniDB plugin instance without panicking, recording any title dump loading
    /// issue as degraded health state if present.
    pub(crate) fn new_infallible(config: AniDbConfig) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(config.user_agent.clone())
            .timeout(config.request_timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let mut title_index = config.in_memory_titles.clone();
        let mut title_dump_warning = None;
        if let Some(path) = &config.title_dump_file {
            match load_title_dump_file(path) {
                Ok(loaded) => title_index.extend(loaded),
                Err(err) => {
                    tracing::warn!(error = %err, "failed to load AniDB title dump file");
                    title_dump_warning = Some(err.to_string());
                }
            }
        }
        title_index.sort_by_key(|entry| entry.aid);

        let manifest = build_manifest(&config).unwrap_or_else(|_| fallback_manifest(&config));
        let rate_limiter =
            PoliteRateLimiter::with_ban_cooldown(config.min_request_interval, config.ban_cooldown);
        let cache = AnimeCache::new(
            config.cache_ttl,
            config.negative_cache_ttl,
            config.max_cache_entries,
            config.cache_dir.clone(),
        );

        Self {
            inner: Arc::new(AniDbInner {
                manifest,
                config,
                http,
                rate_limiter,
                cache,
                title_index,
                title_dump_warning,
                client_registration_error: RwLock::new(None),
            }),
        }
    }

    async fn fetch_anime(&self, aid: u32) -> Result<ParsedAnime, ConnectError> {
        let parse_options = AnimeParseOptions {
            include_spoiler_tags: self.inner.config.include_spoiler_tags,
        };
        let image_base_url = self.inner.config.image_base_url.as_str();

        let result = self
            .inner
            .cache
            .get_or_fetch(aid, image_base_url, PLUGIN_ID, parse_options, || {
                fetch_anime_upstream(
                    &self.inner.http,
                    &self.inner.config,
                    &self.inner.rate_limiter,
                    aid,
                    PLUGIN_ID,
                    parse_options,
                )
            })
            .await;

        match &result {
            Ok(_) => {
                if self.inner.client_registration_error.read().await.is_some() {
                    *self.inner.client_registration_error.write().await = None;
                }
            }
            Err(err) if err.code == ErrorCode::FailedPrecondition => {
                *self.inner.client_registration_error.write().await = Some(
                    err.message
                        .clone()
                        .unwrap_or_else(|| "AniDB client rejected".to_owned()),
                );
            }
            Err(_) => {}
        }

        result
    }
}

impl PluginLifecycle for AniDbPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.inner.manifest
    }

    async fn health_check(&self) -> HealthReport {
        let cached_entries = self.inner.cache.memory_len();
        let negative_cached_entries = self.inner.cache.negative_len();
        let stale_hits = self.inner.cache.stale_hits();
        let active_ban = self.inner.rate_limiter.check_ban().await;
        let active_backoff = self.inner.rate_limiter.check_backoff().await;
        let client_reg_error = self.inner.client_registration_error.read().await.clone();
        let client_name_warning = self.inner.config.client_name_warning();

        let mut report = if let Some(err) = &client_reg_error {
            HealthReport::unhealthy(format!("AniDB client registration rejected: {err}"))
        } else if let Some(ban) = &active_ban {
            HealthReport::degraded(format!(
                "AniDB ban circuit breaker active ({}s remaining): {}",
                ban.remaining.as_secs(),
                ban.reason
            ))
        } else if let Some(backoff) = &active_backoff {
            HealthReport::degraded(format!(
                "AniDB transient failure backoff active ({}s remaining): {}",
                backoff.remaining.as_secs(),
                backoff.reason
            ))
        } else if let Some(warning) = &self.inner.title_dump_warning {
            HealthReport::degraded(format!("title dump failed to load: {warning}"))
        } else if let Some(warning) = client_name_warning {
            HealthReport::degraded(warning.to_owned())
        } else if let Err(err) = self.inner.config.validate() {
            HealthReport::unhealthy(err.to_string())
        } else {
            HealthReport::healthy("ready")
        };

        report = report
            .with_detail("base_url", self.inner.config.base_url.clone())
            .with_detail(
                "min_interval_ms",
                self.inner.rate_limiter.window().as_millis().to_string(),
            )
            .with_detail("cached_entries", cached_entries.to_string())
            .with_detail(
                "negative_cached_entries",
                negative_cached_entries.to_string(),
            )
            .with_detail("stale_fallback_hits", stale_hits.to_string())
            .with_detail(
                "disk_cache_enabled",
                self.inner.cache.cache_dir().is_some().to_string(),
            )
            .with_detail("ban_active", active_ban.is_some().to_string())
            .with_detail("backoff_active", active_backoff.is_some().to_string())
            .with_detail(
                "title_index_entries",
                self.inner.title_index.len().to_string(),
            );

        if let Some(ban) = active_ban {
            report = report.with_detail("ban_remaining_secs", ban.remaining.as_secs().to_string());
        }
        if let Some(backoff) = active_backoff {
            report = report.with_detail(
                "backoff_remaining_secs",
                backoff.remaining.as_secs().to_string(),
            );
        }
        if let Some(err) = client_reg_error {
            report = report.with_detail("client_registration_error", err);
        }

        report
    }

    async fn validate_config(&self, config: Option<&Struct>) -> ConfigValidation {
        validate_declarative_config(config)
    }

    async fn rate_limits(&self) -> Vec<RateLimitBucket> {
        vec![self.inner.rate_limiter.status().await]
    }
}

impl MetadataPluginService for AniDbPlugin {
    async fn get_metadata_capabilities<'a>(
        &'a self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, GetMetadataCapabilitiesRequest>,
    ) -> ServiceResult<impl Encodable<GetMetadataCapabilitiesResponse> + Send + use<'a>> {
        let capabilities = MetadataCapabilities {
            supported_domains: vec![EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME)],
            supported_id_providers: vec!["anidb".to_owned()],
            supports_episodes: true,
            supports_relations: true,
            supports_artwork: true,
            supports_search: !self.inner.title_index.is_empty(),
            max_batch_size: MAX_BATCH_SIZE,
            native_id_provider: "anidb".to_owned(),
            ..Default::default()
        };

        Ok(Response::new(GetMetadataCapabilitiesResponse {
            capabilities: MessageField::some(capabilities),
            ..Default::default()
        }))
    }

    async fn get_media_metadata<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, GetMediaMetadataRequest>,
    ) -> ServiceResult<impl Encodable<GetMediaMetadataResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let ext_id = req
            .external_id
            .as_option()
            .ok_or_else(|| ConnectError::invalid_argument("external_id is required"))?;
        let aid = parse_anidb_external_id(ext_id)?;

        let mut parsed = self.fetch_anime(aid).await?;
        sort_by_preferred_languages(&mut parsed.metadata.titles, &req.preferred_languages);

        Ok(Response::new(GetMediaMetadataResponse {
            metadata: MessageField::some(parsed.metadata),
            ..Default::default()
        }))
    }

    async fn batch_get_media_metadata<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, BatchGetMediaMetadataRequest>,
    ) -> ServiceResult<impl Encodable<BatchGetMediaMetadataResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        if req.external_ids.len() > MAX_BATCH_SIZE as usize {
            return Err(ConnectError::invalid_argument(format!(
                "batch size {} exceeds max_batch_size {MAX_BATCH_SIZE}",
                req.external_ids.len()
            )));
        }

        let mut seen = HashSet::with_capacity(req.external_ids.len());
        let mut aids = Vec::with_capacity(req.external_ids.len());
        for ext_id in &req.external_ids {
            let aid = parse_anidb_external_id(ext_id)?;
            if seen.insert(aid) {
                aids.push(aid);
            }
        }

        let mut items = Vec::with_capacity(aids.len());
        let mut last_err = None;
        for aid in aids {
            match self.fetch_anime(aid).await {
                Ok(mut parsed) => {
                    sort_by_preferred_languages(
                        &mut parsed.metadata.titles,
                        &req.preferred_languages,
                    );
                    items.push(parsed.metadata);
                }
                Err(err) if err.code == ErrorCode::NotFound => continue,
                Err(err)
                    if matches!(
                        err.code,
                        ErrorCode::Unavailable | ErrorCode::ResourceExhausted
                    ) =>
                {
                    tracing::warn!(
                        aid,
                        code = ?err.code,
                        error = %err.message.as_deref().unwrap_or("unavailable"),
                        "skipping unavailable AniDB entry during batch metadata fetch"
                    );
                    last_err = Some(err);
                }
                Err(err) => return Err(err),
            }
        }

        if items.is_empty()
            && let Some(err) = last_err
        {
            return Err(err);
        }

        Ok(Response::new(BatchGetMediaMetadataResponse {
            items,
            ..Default::default()
        }))
    }

    async fn get_episodes_metadata<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, GetEpisodesMetadataRequest>,
    ) -> ServiceResult<impl Encodable<GetEpisodesMetadataResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let ext_id = req
            .external_id
            .as_option()
            .ok_or_else(|| ConnectError::invalid_argument("external_id is required"))?;
        let aid = parse_anidb_external_id(ext_id)?;

        let mut parsed = self.fetch_anime(aid).await?;
        for ep in &mut parsed.episodes {
            sort_by_preferred_languages(&mut ep.titles, &req.preferred_languages);
        }

        Ok(Response::new(GetEpisodesMetadataResponse {
            episodes: parsed.episodes,
            ..Default::default()
        }))
    }

    async fn search_media_metadata<'a>(
        &'a self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, SearchMediaMetadataRequest>,
    ) -> ServiceResult<impl Encodable<SearchMediaMetadataResponse> + Send + use<'a>> {
        let req = request.to_owned_message();
        let resp = search_title_index(&self.inner.title_index, &req, PLUGIN_ID)?;
        Ok(Response::new(resp))
    }
}

fn parse_anidb_external_id(ext_id: &ExternalId) -> Result<u32, ConnectError> {
    if ext_id.domain != EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME) {
        return Err(ConnectError::invalid_argument(
            "metadata_anidb only supports MEDIA_DOMAIN_ANIME external IDs",
        ));
    }
    if !ext_id.provider.eq_ignore_ascii_case("anidb") {
        return Err(ConnectError::invalid_argument(format!(
            "unsupported external ID provider `{}` (expected `anidb`)",
            ext_id.provider
        )));
    }
    let aid = ext_id.value.trim().parse::<u32>().map_err(|_| {
        ConnectError::invalid_argument(format!("invalid AniDB anime ID `{}`", ext_id.value))
    })?;
    if aid == 0 {
        return Err(ConnectError::invalid_argument(
            "AniDB anime ID must be positive",
        ));
    }
    Ok(aid)
}

fn build_manifest(config: &AniDbConfig) -> Result<PluginManifest, AniDbError> {
    let mut builder = ManifestBuilder::new(
        PLUGIN_ID,
        "AniDB Metadata",
        env!("CARGO_PKG_VERSION"),
        "AGPL-3.0-or-later",
    )
    .category(PluginCategory::PLUGIN_CATEGORY_METADATA)
    .domain(MediaDomain::MEDIA_DOMAIN_ANIME)
    .supports_batching(true);

    if let Some(host) = config.egress_host_hint() {
        builder = builder.egress_host(host);
    }

    Ok(builder.build()?)
}

fn fallback_manifest(config: &AniDbConfig) -> PluginManifest {
    PluginManifest {
        id: PLUGIN_ID.to_owned(),
        name: "AniDB Metadata".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        contract_version: suyori_contracts::CONTRACT_VERSION.to_owned(),
        license_spdx: "AGPL-3.0-or-later".to_owned(),
        categories: vec![EnumValue::from(PluginCategory::PLUGIN_CATEGORY_METADATA)],
        supported_domains: vec![EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME)],
        egress_hosts_hint: config.egress_host_hint().into_iter().collect(),
        supports_batching: true,
        ..Default::default()
    }
}
