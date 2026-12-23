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

/// Default anime XML cache TTL (24 hours, aligned with AniDB API guidelines).
pub const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(86_400);

/// Default upper bound on cached parsed anime documents retained in memory.
pub const DEFAULT_MAX_CACHE_ENTRIES: usize = 1024;

/// Default ban circuit breaker cooldown (1 hour) after `<error code="500">` or HTTP 429/503.
pub const DEFAULT_BAN_COOLDOWN: Duration = Duration::from_secs(3600);

/// Default negative cache TTL (5 minutes) for missing AniDB anime IDs (`NotFound`).
pub const DEFAULT_NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(300);

/// Default upper bound on negative cache entries retained in memory.
pub const DEFAULT_MAX_NEGATIVE_CACHE_ENTRIES: usize = 1024;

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
    /// TTL for cached anime XML documents (in-memory and optional disk cache).
    pub cache_ttl: Duration,
    /// TTL for negative-cached `NotFound` anime IDs to avoid wasting rate budget.
    pub negative_cache_ttl: Duration,
    /// Optional persistent directory for caching raw AniDB XML responses across restarts
    /// (`ANIDB_CACHE_DIR` / `SUYORI_ANIDB_CACHE_DIR`).
    pub cache_dir: Option<PathBuf>,
    /// Maximum number of parsed anime documents held in the in-memory cache before eviction.
    pub max_cache_entries: usize,
    /// Cooldown duration after AniDB returns `<error code="500">Banned</error>` or HTTP 429/503
    /// (`ANIDB_BAN_COOLDOWN_SECS` / `SUYORI_ANIDB_BAN_COOLDOWN_SECS`).
    pub ban_cooldown: Duration,
    /// Whether to include spoiler-flagged tags (`localspoiler="true"` / `globalspoiler="true"`).
    /// Defaults to `false`.
    pub include_spoiler_tags: bool,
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
            .field("negative_cache_ttl", &self.negative_cache_ttl)
            .field("cache_dir", &self.cache_dir)
            .field("max_cache_entries", &self.max_cache_entries)
            .field("ban_cooldown", &self.ban_cooldown)
            .field("include_spoiler_tags", &self.include_spoiler_tags)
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
            negative_cache_ttl: DEFAULT_NEGATIVE_CACHE_TTL,
            cache_dir: None,
            max_cache_entries: DEFAULT_MAX_CACHE_ENTRIES,
            ban_cooldown: DEFAULT_BAN_COOLDOWN,
            include_spoiler_tags: false,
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

        if let Some(base_url) = env_non_empty(&["SUYORI_ANIDB_BASE_URL"]) {
            cfg.base_url = base_url;
        }

        if let Some(secret_uri) = env_non_empty(&["SUYORI_ANIDB_CLIENT_FILE"]) {
            let secret = read_secret_file(&secret_uri)?;
            cfg.client_name = secret.expose().to_owned();
        } else if let Some(client) = env_non_empty(&["SUYORI_ANIDB_CLIENT"]) {
            cfg.client_name = client;
        }

        if let Some(raw) = env_non_empty(&["SUYORI_ANIDB_CLIENT_VER"]) {
            cfg.client_version = parse_u32_env("SUYORI_ANIDB_CLIENT_VER", &raw)?;
        }

        if let Some(raw) = env_non_empty(&["SUYORI_ANIDB_MIN_INTERVAL_MS"]) {
            let ms = parse_u64_env("SUYORI_ANIDB_MIN_INTERVAL_MS", &raw)?;
            cfg.min_request_interval = Duration::from_millis(ms);
        }

        if let Some(raw) = env_non_empty(&["SUYORI_ANIDB_CACHE_TTL_SECS"]) {
            let secs = parse_u64_env("SUYORI_ANIDB_CACHE_TTL_SECS", &raw)?;
            cfg.cache_ttl = Duration::from_secs(secs);
        }

        if let Some(raw) = env_non_empty(&["SUYORI_ANIDB_NEGATIVE_CACHE_TTL_SECS"]) {
            let secs = parse_u64_env("SUYORI_ANIDB_NEGATIVE_CACHE_TTL_SECS", &raw)?;
            cfg.negative_cache_ttl = Duration::from_secs(secs);
        }

        if let Some(dir) = env_non_empty(&["SUYORI_ANIDB_CACHE_DIR", "ANIDB_CACHE_DIR"]) {
            cfg.cache_dir = Some(PathBuf::from(dir));
        }

        if let Some(raw) = env_non_empty(&["SUYORI_ANIDB_MAX_CACHE_ENTRIES"]) {
            cfg.max_cache_entries = raw.parse::<usize>().map_err(|err| {
                AniDbError::Config(format!(
                    "invalid SUYORI_ANIDB_MAX_CACHE_ENTRIES `{raw}`: {err}"
                ))
            })?;
        }

        if let Some(raw) =
            env_non_empty(&["SUYORI_ANIDB_BAN_COOLDOWN_SECS", "ANIDB_BAN_COOLDOWN_SECS"])
        {
            let secs = parse_u64_env("ANIDB_BAN_COOLDOWN_SECS", &raw)?;
            cfg.ban_cooldown = Duration::from_secs(secs);
        }

        if let Some(raw) = env_non_empty(&["SUYORI_ANIDB_INCLUDE_SPOILER_TAGS"]) {
            cfg.include_spoiler_tags = parse_bool_env("SUYORI_ANIDB_INCLUDE_SPOILER_TAGS", &raw)?;
        }

        if let Some(raw) = env_non_empty(&["SUYORI_ANIDB_TITLES_FILE"]) {
            cfg.title_dump_file = Some(PathBuf::from(raw));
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
        if self.client_name.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '?' | '&' | '=' | '/' | '#')
        }) {
            return Err(AniDbError::Config(
                "client_name must not contain whitespace, control, or URL delimiter characters"
                    .into(),
            ));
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
        if self.max_cache_entries == 0 && !self.cache_ttl.is_zero() {
            return Err(AniDbError::Config(
                "max_cache_entries must be greater than zero when caching is enabled".into(),
            ));
        }
        Ok(())
    }

    /// Return a warning if `client_name` does not match AniDB's lowercase alphanumeric convention.
    pub fn client_name_warning(&self) -> Option<&'static str> {
        if !self
            .client_name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        {
            Some("AniDB client_name is normally lowercase ASCII letters and digits")
        } else {
            None
        }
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

    if let Some(val) = cfg.fields.get("cache_dir") {
        match &val.kind {
            Some(Kind::StringValue(raw)) if !raw.trim().is_empty() => {}
            _ => {
                result = result.with_error("cache_dir must be a non-empty string");
            }
        }
    }

    if let Some(val) = cfg.fields.get("ban_cooldown_secs") {
        match &val.kind {
            Some(Kind::NumberValue(secs)) if *secs >= 0.0 && secs.is_finite() => {}
            _ => {
                result = result.with_error("ban_cooldown_secs must be a non-negative number");
            }
        }
    }

    result
}

fn env_non_empty(keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn parse_u32_env(name: &str, raw: &str) -> Result<u32, AniDbError> {
    raw.parse::<u32>()
        .map_err(|err| AniDbError::Config(format!("invalid {name} `{raw}`: {err}")))
}

fn parse_u64_env(name: &str, raw: &str) -> Result<u64, AniDbError> {
    raw.parse::<u64>()
        .map_err(|err| AniDbError::Config(format!("invalid {name} `{raw}`: {err}")))
}

fn parse_bool_env(name: &str, raw: &str) -> Result<bool, AniDbError> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        _ => Err(AniDbError::Config(format!(
            "invalid {name} `{raw}`: expected true or false"
        ))),
    }
}
