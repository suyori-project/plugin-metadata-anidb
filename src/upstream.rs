//! Outbound AniDB HTTP XML API fetcher with ban circuit-breaker integration.

use suyori_contracts::connectrpc::ErrorCode;
use url::Url;

use crate::AniDbError;
use crate::cache::CachedFetchError;
use crate::config::AniDbConfig;
use crate::rate_limit::{BanSnapshot, PoliteRateLimiter};
use crate::xml::{AnimeParseOptions, ParsedAnime, parse_anime_xml_with_options};

pub(crate) async fn fetch_anime_upstream(
    http: &reqwest::Client,
    config: &AniDbConfig,
    rate_limiter: &PoliteRateLimiter,
    aid: u32,
    plugin_id: &str,
    parse_options: AnimeParseOptions,
) -> Result<(String, ParsedAnime), CachedFetchError> {
    if let Some(ban) = rate_limiter.check_ban().await {
        return Err(ban_to_fetch_error(&ban));
    }

    if let Err(ban) = rate_limiter.acquire().await {
        return Err(ban_to_fetch_error(&ban));
    }

    let url = build_anime_request_url(config, aid)?;
    let response = http.get(url).send().await.map_err(|err| {
        CachedFetchError::new(
            ErrorCode::Unavailable,
            format!("AniDB HTTP request failed: {err}"),
        )
    })?;

    let status = response.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let reason = "AniDB HTTP API returned HTTP 429 Too Many Requests";
        rate_limiter.trip_ban(reason).await;
        return Err(CachedFetchError::new(ErrorCode::ResourceExhausted, reason));
    }
    if status == reqwest::StatusCode::SERVICE_UNAVAILABLE {
        let reason = "AniDB HTTP API returned HTTP 503 Service Unavailable";
        rate_limiter.trip_ban(reason).await;
        return Err(CachedFetchError::new(ErrorCode::Unavailable, reason));
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(CachedFetchError::new(
            ErrorCode::NotFound,
            format!("AniDB anime `{aid}` not found"),
        ));
    }
    if !status.is_success() {
        return Err(CachedFetchError::new(
            ErrorCode::Unavailable,
            format!("AniDB HTTP API returned status {status}"),
        ));
    }

    let body = response.text().await.map_err(|err| {
        CachedFetchError::new(
            ErrorCode::Unavailable,
            format!("failed reading AniDB XML response: {err}"),
        )
    })?;

    match parse_anime_xml_with_options(&body, &config.image_base_url, plugin_id, parse_options) {
        Ok(parsed) => Ok((body, parsed)),
        Err(err) => {
            if is_ban_api_error(&err) {
                rate_limiter.trip_ban(err.to_string()).await;
            }
            Err(anidb_error_to_fetch_error(err))
        }
    }
}

fn build_anime_request_url(config: &AniDbConfig, aid: u32) -> Result<Url, CachedFetchError> {
    let mut url = Url::parse(&config.base_url).map_err(|err| {
        CachedFetchError::new(
            ErrorCode::FailedPrecondition,
            format!("invalid AniDB base_url: {err}"),
        )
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

fn is_ban_api_error(err: &AniDbError) -> bool {
    matches!(
        err,
        AniDbError::ApiError { code, message }
            if *code == Some(500) || message.to_ascii_lowercase().contains("banned")
    )
}

fn ban_to_fetch_error(ban: &BanSnapshot) -> CachedFetchError {
    CachedFetchError::new(
        ErrorCode::ResourceExhausted,
        format!(
            "AniDB ban circuit breaker active ({}s remaining): {}",
            ban.remaining.as_secs(),
            ban.reason
        ),
    )
}

fn anidb_error_to_fetch_error(err: AniDbError) -> CachedFetchError {
    match err {
        AniDbError::ApiError { code, message } => {
            let lower = message.to_ascii_lowercase();
            if lower.contains("not found") {
                CachedFetchError::new(ErrorCode::NotFound, message)
            } else if code == Some(500) || lower.contains("banned") || lower.contains("limit") {
                CachedFetchError::new(ErrorCode::ResourceExhausted, message)
            } else {
                CachedFetchError::new(ErrorCode::Unavailable, message)
            }
        }
        AniDbError::XmlParse(msg) => CachedFetchError::new(ErrorCode::Internal, msg),
        other => CachedFetchError::new(ErrorCode::Unavailable, other.to_string()),
    }
}
