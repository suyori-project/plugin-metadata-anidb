//! Configuration types and environment loading for `suyori-plugin-metadata-anidb`.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use suyori_contracts::buffa_types::google::protobuf::{Struct, value::Kind};
use suyori_plugin_sdk::{ConfigValidation, read_secret_file};
use url::Url;

use crate::AniDbError;

/// Default AniDB HTTP XML API endpoint.
pub const DEFAULT_BASE_URL: &str = "http://api.anidb.net:9001/httpapi";

/// Default AniDB HTTP API client identifier.
pub const DEFAULT_CLIENT_NAME: &str = "suyorimeta";

/// Default AniDB HTTP API client version.
pub const DEFAULT_CLIENT_VERSION: u32 = 1;

/// AniDB HTTP XML API protocol version.
pub const DEFAULT_PROTO_VERSION: u32 = 1;

/// Polite default minimum interval between upstream AniDB requests (1 request / 2 seconds).
pub const DEFAULT_MIN_REQUEST_INTERVAL: Duration = Duration::from_secs(2);

/// Default HTTP request timeout.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Default in-memory anime XML cache TTL (24 hours, aligned with AniDB API guidelines).
pub const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(86_400);

/// Default AniDB CDN base URL for anime poster artwork.
pub const DEFAULT_IMAGE_BASE_URL: &str = "https://cdn.anidb.net/images/main/";

/// A localized title belonging to an indexed AniDB anime entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedTitle {
    /// Normalized BCP-47 language tag (e.g. `en`, `ja-Latn`, `ja`).
    pub language: String,
    /// AniDB title type (`main`, `official`, `syn`, `short`).
    pub title_type: String,
    /// Raw title text.
    pub value: String,
}

/// An entry in the optional local title search index (`anime-titles.xml` or in-memory).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleIndexEntry {
    /// AniDB anime ID (`aid`).
    pub aid: u32,
    /// Localized titles associated with the anime entry.
    pub titles: Vec<IndexedTitle>,
}

/// Runtime configuration for the AniDB metadata plugin.
#[derive(Clone)]
pub struct AniDbConfig {
    /// Base URL of the AniDB HTTP XML API (configurable for testing or proxying).
    pub base_url: String,
    /// Registered AniDB HTTP API client name (`client` query parameter).
    pub client_name: String,
    /// Registered AniDB HTTP API client version (`clientver` query parameter).
    pub client_version: u32,
    /// AniDB HTTP API protocol version (`protover` query parameter, normally `1`).
    pub proto_version: u32,
    /// Minimum spacing between outbound upstream requests (default 2 seconds).
    pub min_request_interval: Duration,
    /// Outbound HTTP request timeout.
    pub request_timeout: Duration,
    /// In-memory TTL for cached parsed anime documents.
    pub cache_ttl: Duration,
    /// Base URL used to resolve `<picture>` filenames into full artwork URLs.
    pub image_base_url: String,
    /// Optional local path to an AniDB `anime-titles.xml` or `.xml.gz` dump for search.
    pub title_dump_file: Option<PathBuf>,
    /// Optional preloaded in-memory title search entries (combined with `title_dump_file`).
    pub in_memory_titles: Vec<TitleIndexEntry>,
    /// HTTP `User-Agent` header sent to AniDB.
    pub user_agent: String,
}

impl fmt::Debug for AniDbConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AniDbConfig")
            .field("base_url", &self.base_url)
            .field("client_name", &"[REDACTED]")
            .field("client_version", &self.client_version)
            .field("proto_version", &self.proto_version)
            .field("min_request_interval", &self.min_request_interval)
            .field("request_timeout", &self.request_timeout)
            .field("cache_ttl", &self.cache_ttl)
            .field("image_base_url", &self.image_base_url)
            .field("title_dump_file", &self.title_dump_file)
            .field("in_memory_titles_len", &self.in_memory_titles.len())
            .field("user_agent", &self.user_agent)
            .finish()
    }
}

impl Default for AniDbConfig {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_BASE_URL.to_owned(),
            client_name: DEFAULT_CLIENT_NAME.to_owned(),
            client_version: DEFAULT_CLIENT_VERSION,
            proto_version: DEFAULT_PROTO_VERSION,
            min_request_interval: DEFAULT_MIN_REQUEST_INTERVAL,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            cache_ttl: DEFAULT_CACHE_TTL,
            image_base_url: DEFAULT_IMAGE_BASE_URL.to_owned(),
            title_dump_file: None,
            in_memory_titles: Vec::new(),
            user_agent: format!("suyori-plugin-metadata-anidb/{}", env!("CARGO_PKG_VERSION")),
        }
    }
}

impl AniDbConfig {
    /// Load configuration from environment variables.
    ///
    /// Supports `SUYORI_ANIDB_CLIENT_FILE` (`file:///...`) via [`read_secret_file`] so operators
    /// can supply credentials from mounted secret files without exposing them in environment
    /// variables or logs.
    pub fn from_env() -> Result<Self, AniDbError> {
        let mut cfg = Self::default();

        if let Ok(base_url) = std::env::var("SUYORI_ANIDB_BASE_URL")
            && !base_url.trim().is_empty()
        {
            cfg.base_url = base_url.trim().to_owned();
        }

        if let Ok(secret_uri) = std::env::var("SUYORI_ANIDB_CLIENT_FILE")
            && !secret_uri.trim().is_empty()
        {
            let secret = read_secret_file(secret_uri.trim())?;
            cfg.client_name = secret.expose().to_owned();
        } else if let Ok(client) = std::env::var("SUYORI_ANIDB_CLIENT")
            && !client.trim().is_empty()
        {
            cfg.client_name = client.trim().to_owned();
        }

        if let Ok(raw) = std::env::var("SUYORI_ANIDB_CLIENT_VER")
            && !raw.trim().is_empty()
        {
            cfg.client_version = raw.trim().parse::<u32>().map_err(|err| {
                AniDbError::Config(format!("invalid SUYORI_ANIDB_CLIENT_VER `{raw}`: {err}"))
            })?;
        }

        if let Ok(raw) = std::env::var("SUYORI_ANIDB_MIN_INTERVAL_MS")
            && !raw.trim().is_empty()
        {
            let ms = raw.trim().parse::<u64>().map_err(|err| {
                AniDbError::Config(format!(
                    "invalid SUYORI_ANIDB_MIN_INTERVAL_MS `{raw}`: {err}"
                ))
            })?;
            cfg.min_request_interval = Duration::from_millis(ms);
        }

        if let Ok(raw) = std::env::var("SUYORI_ANIDB_CACHE_TTL_SECS")
            && !raw.trim().is_empty()
        {
            let secs = raw.trim().parse::<u64>().map_err(|err| {
                AniDbError::Config(format!(
                    "invalid SUYORI_ANIDB_CACHE_TTL_SECS `{raw}`: {err}"
                ))
            })?;
            cfg.cache_ttl = Duration::from_secs(secs);
        }

        if let Ok(raw) = std::env::var("SUYORI_ANIDB_TITLES_FILE")
            && !raw.trim().is_empty()
        {
            cfg.title_dump_file = Some(PathBuf::from(raw.trim()));
        }

        cfg.validate()?;
        Ok(cfg)
    }

    /// Validate structural invariants on the configuration.
    pub fn validate(&self) -> Result<(), AniDbError> {
        let parsed = Url::parse(&self.base_url).map_err(|err| {
            AniDbError::Config(format!("invalid base_url `{}`: {err}", self.base_url))
        })?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(AniDbError::Config(format!(
                "base_url must use http or https scheme, got `{}`",
                parsed.scheme()
            )));
        }
        if self.client_name.trim().is_empty() {
            return Err(AniDbError::Config("client_name must not be empty".into()));
        }
        if self.client_version == 0 {
            return Err(AniDbError::Config(
                "client_version must be greater than zero".into(),
            ));
        }
        if self.proto_version == 0 {
            return Err(AniDbError::Config(
                "proto_version must be greater than zero".into(),
            ));
        }
        Ok(())
    }

    /// Extract the `host[:port]` hint for `PluginManifest.egress_hosts_hint`.
    pub fn egress_host_hint(&self) -> Option<String> {
        let url = Url::parse(&self.base_url).ok()?;
        let host = url.host_str()?;
        match url.port() {
            Some(port) => Some(format!("{host}:{port}")),
            None => Some(host.to_owned()),
        }
    }
}

/// Validate declarative configuration passed via `PluginService::ValidateConfig`.
pub fn validate_declarative_config(config: Option<&Struct>) -> ConfigValidation {
    let mut result = ConfigValidation::ok();
    let Some(cfg) = config else {
        return result;
    };

    if let Some(val) = cfg.fields.get("base_url") {
        match &val.kind {
            Some(Kind::StringValue(raw)) => match Url::parse(raw) {
                Ok(parsed) if parsed.scheme() == "http" || parsed.scheme() == "https" => {}
                Ok(parsed) => {
                    result = result.with_error(format!(
                        "base_url must use http or https scheme, got `{}`",
                        parsed.scheme()
                    ));
                }
                Err(err) => {
                    result = result.with_error(format!("invalid base_url `{raw}`: {err}"));
                }
            },
            _ => {
                result = result.with_error("base_url must be a string");
            }
        }
    }

    if let Some(val) = cfg.fields.get("client_name") {
        match &val.kind {
            Some(Kind::StringValue(raw)) if !raw.trim().is_empty() => {
                if !raw
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                {
                    result = result.with_warning(
                        "AniDB client_name is normally lowercase ASCII letters and digits",
                    );
                }
            }
            _ => {
                result = result.with_error("client_name must be a non-empty string");
            }
        }
    }

    if let Some(val) = cfg.fields.get("min_interval_ms") {
        match &val.kind {
            Some(Kind::NumberValue(ms)) => {
                if *ms < 0.0 || !ms.is_finite() {
                    result = result.with_error("min_interval_ms must be a non-negative number");
                } else if *ms < 2000.0 {
                    result = result.with_warning(
                        "min_interval_ms below 2000ms violates AniDB HTTP API rate guidelines",
                    );
                }
            }
            _ => {
                result = result.with_error("min_interval_ms must be a number");
            }
        }
    }

    result
}
