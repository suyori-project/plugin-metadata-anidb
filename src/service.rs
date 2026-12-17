//! ConnectRPC `PluginLifecycle` and `MetadataPluginService` implementation for AniDB.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::buffa_types::google::protobuf::Struct;
use suyori_contracts::connectrpc::{
    ConnectError, Encodable, RequestContext, Response, ServiceRequest, ServiceResult,
};
use suyori_contracts::suyori::common::v1::{ExternalId, LocalizedText, MediaDomain, PageResponse};
use suyori_contracts::suyori::plugin::v1::{
    BatchGetMediaMetadataRequest, BatchGetMediaMetadataResponse, GetEpisodesMetadataRequest,
    GetEpisodesMetadataResponse, GetMediaMetadataRequest, GetMediaMetadataResponse,
    GetMetadataCapabilitiesRequest, GetMetadataCapabilitiesResponse, MediaMetadata,
    MetadataCapabilities, MetadataPluginService, PluginCategory, PluginManifest, RateLimitBucket,
    SearchMediaMetadataRequest, SearchMediaMetadataResponse,
};
use suyori_plugin_sdk::{ConfigValidation, HealthReport, ManifestBuilder, PluginLifecycle};
use tokio::sync::RwLock;
use url::Url;

use crate::AniDbError;
use crate::config::{AniDbConfig, TitleIndexEntry, validate_declarative_config};
use crate::rate_limit::PoliteRateLimiter;
use crate::xml::{ParsedAnime, load_title_dump_file, parse_anime_xml, sort_by_preferred_languages};

/// Canonical Suyori plugin manifest identifier for AniDB metadata.
pub const PLUGIN_ID: &str = "metadata_anidb";

/// Maximum batch size accepted by `BatchGetMediaMetadata`.
pub const MAX_BATCH_SIZE: u32 = 25;

const DEFAULT_SEARCH_PAGE_SIZE: usize = 20;
const MAX_SEARCH_PAGE_SIZE: usize = 100;

#[derive(Debug, Clone)]
struct CachedAnime {
    parsed: ParsedAnime,
    fetched_at: Instant,
}

#[derive(Debug)]
struct AniDbInner {
    manifest: PluginManifest,
    config: AniDbConfig,
    http: reqwest::Client,
    rate_limiter: PoliteRateLimiter,
    cache: RwLock<HashMap<u32, CachedAnime>>,
    title_index: Vec<TitleIndexEntry>,
    title_dump_warning: Option<String>,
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

        Ok(Self {
            inner: Arc::new(AniDbInner {
                manifest,
                rate_limiter: PoliteRateLimiter::new(config.min_request_interval),
                config,
                http,
                cache: RwLock::new(HashMap::new()),
                title_index,
                title_dump_warning: None,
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

        Self {
            inner: Arc::new(AniDbInner {
                manifest,
                rate_limiter: PoliteRateLimiter::new(config.min_request_interval),
                config,
                http,
                cache: RwLock::new(HashMap::new()),
                title_index,
                title_dump_warning,
            }),
        }
    }

    async fn fetch_anime(&self, aid: u32) -> Result<ParsedAnime, ConnectError> {
        // 1. Check in-memory TTL cache first.
        if !self.inner.config.cache_ttl.is_zero() {
            let cache = self.inner.cache.read().await;
            if let Some(entry) = cache.get(&aid)
                && entry.fetched_at.elapsed() < self.inner.config.cache_ttl
            {
                return Ok(entry.parsed.clone());
            }
        }

        // 2. Enforce polite rate limit before hitting upstream AniDB.
        self.inner.rate_limiter.acquire().await;

        let url = build_anime_request_url(&self.inner.config, aid)?;
        let response = self.inner.http.get(url).send().await.map_err(|err| {
            ConnectError::unavailable(format!("AniDB HTTP request failed: {err}"))
        })?;

        let status = response.status();
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err(ConnectError::resource_exhausted(
                "AniDB HTTP API returned HTTP 429 Too Many Requests",
            ));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(ConnectError::not_found(format!(
                "AniDB anime `{aid}` not found"
            )));
        }
        if !status.is_success() {
            return Err(ConnectError::unavailable(format!(
                "AniDB HTTP API returned status {status}"
            )));
        }

        let body = response.text().await.map_err(|err| {
            ConnectError::unavailable(format!("failed reading AniDB XML response: {err}"))
        })?;

        let parsed = parse_anime_xml(&body, &self.inner.config.image_base_url, PLUGIN_ID)
            .map_err(anidb_error_to_connect)?;

        if !self.inner.config.cache_ttl.is_zero() {
            let mut cache = self.inner.cache.write().await;
            cache.insert(
                aid,
                CachedAnime {
                    parsed: parsed.clone(),
                    fetched_at: Instant::now(),
                },
            );
        }

        Ok(parsed)
    }
}

impl PluginLifecycle for AniDbPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.inner.manifest
    }

    async fn health_check(&self) -> HealthReport {
        let cached_entries = self.inner.cache.read().await.len();
        let report = if let Some(warning) = &self.inner.title_dump_warning {
            HealthReport::degraded(format!("title dump failed to load: {warning}"))
        } else if let Err(err) = self.inner.config.validate() {
            HealthReport::unhealthy(err.to_string())
        } else {
            HealthReport::healthy("ready")
        };

        report
            .with_detail("base_url", self.inner.config.base_url.clone())
            .with_detail(
                "min_interval_ms",
                self.inner.rate_limiter.window().as_millis().to_string(),
            )
            .with_detail("cached_entries", cached_entries.to_string())
            .with_detail(
                "title_index_entries",
                self.inner.title_index.len().to_string(),
            )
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

        let mut aids = Vec::with_capacity(req.external_ids.len());
        for ext_id in &req.external_ids {
            aids.push(parse_anidb_external_id(ext_id)?);
        }

        let mut items = Vec::with_capacity(aids.len());
        for aid in aids {
            match self.fetch_anime(aid).await {
                Ok(mut parsed) => {
                    sort_by_preferred_languages(
                        &mut parsed.metadata.titles,
                        &req.preferred_languages,
                    );
                    items.push(parsed.metadata);
                }
                Err(err) if err.code == suyori_contracts::connectrpc::ErrorCode::NotFound => {
                    continue;
                }
                Err(err) => return Err(err),
            }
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
        if req.domain != EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME)
            && req.domain != EnumValue::from(MediaDomain::MEDIA_DOMAIN_UNSPECIFIED)
        {
            return Err(ConnectError::invalid_argument(
                "metadata_anidb only supports MEDIA_DOMAIN_ANIME",
            ));
        }

        let query = req.query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return Err(ConnectError::invalid_argument("query must not be empty"));
        }

        let page_req = req.page.as_option();
        let page_size = page_req
            .map(|p| p.page_size as usize)
            .filter(|s| *s > 0)
            .unwrap_or(DEFAULT_SEARCH_PAGE_SIZE)
            .min(MAX_SEARCH_PAGE_SIZE);
        let offset = page_req
            .map(|p| p.page_token.trim())
            .filter(|t| !t.is_empty())
            .map(|t| {
                t.parse::<usize>().map_err(|_| {
                    ConnectError::invalid_argument(format!("invalid page_token `{t}`"))
                })
            })
            .transpose()?
            .unwrap_or(0);

        let mut scored: Vec<(u8, &TitleIndexEntry)> = self
            .inner
            .title_index
            .iter()
            .filter_map(|entry| {
                let best_rank = entry
                    .titles
                    .iter()
                    .filter_map(|title| {
                        let lower = title.value.to_ascii_lowercase();
                        if lower == query {
                            Some(0u8)
                        } else if lower.starts_with(&query) {
                            Some(1u8)
                        } else if lower.contains(&query) {
                            Some(2u8)
                        } else {
                            None
                        }
                    })
                    .min()?;
                Some((best_rank, entry))
            })
            .collect();

        scored.sort_by_key(|(rank, entry)| (*rank, entry.aid));
        let total_size = u64::try_from(scored.len()).unwrap_or(u64::MAX);

        let slice_end = offset.saturating_add(page_size).min(scored.len());
        let items: Vec<MediaMetadata> = if offset < scored.len() {
            scored[offset..slice_end]
                .iter()
                .map(|(_, entry)| title_entry_to_metadata(entry))
                .collect()
        } else {
            Vec::new()
        };

        let next_page_token = if slice_end < scored.len() {
            slice_end.to_string()
        } else {
            String::new()
        };

        Ok(Response::new(SearchMediaMetadataResponse {
            items,
            page: MessageField::some(PageResponse {
                next_page_token,
                total_size: Some(total_size),
                ..Default::default()
            }),
            ..Default::default()
        }))
    }
}

fn title_entry_to_metadata(entry: &TitleIndexEntry) -> MediaMetadata {
    MediaMetadata {
        domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
        external_ids: vec![ExternalId {
            provider: "anidb".to_owned(),
            domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            value: entry.aid.to_string(),
            confidence: 1.0,
            source_plugin_id: PLUGIN_ID.to_owned(),
            ..Default::default()
        }],
        titles: entry
            .titles
            .iter()
            .map(|t| LocalizedText {
                language: t.language.clone(),
                value: t.value.clone(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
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

fn build_anime_request_url(config: &AniDbConfig, aid: u32) -> Result<Url, ConnectError> {
    let mut url = Url::parse(&config.base_url).map_err(|err| {
        ConnectError::failed_precondition(format!("invalid AniDB base_url: {err}"))
    })?;
    let client_ver = config.client_version.to_string();
    let proto_ver = config.proto_version.to_string();
    let aid_str = aid.to_string();
    url.query_pairs_mut()
        .append_pair("request", "anime")
        .append_pair("client", &config.client_name)
        .append_pair("clientver", &client_ver)
        .append_pair("protover", &proto_ver)
        .append_pair("aid", &aid_str);
    Ok(url)
}

fn anidb_error_to_connect(err: AniDbError) -> ConnectError {
    match err {
        AniDbError::ApiError { code, message } => {
            let lower = message.to_ascii_lowercase();
            if lower.contains("not found") {
                ConnectError::not_found(message)
            } else if code == Some(500) || lower.contains("banned") || lower.contains("limit") {
                ConnectError::resource_exhausted(message)
            } else {
                ConnectError::unavailable(message)
            }
        }
        AniDbError::XmlParse(msg) => ConnectError::internal(msg),
        other => ConnectError::unavailable(other.to_string()),
    }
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
