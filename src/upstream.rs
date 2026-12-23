//! Outbound AniDB HTTP XML API fetcher with ban circuit-breaker integration.

use std::time::Duration;

use suyori_contracts::connectrpc::ErrorCode;
use url::Url;

use crate::AniDbError;
use crate::cache::CachedFetchError;
use crate::config::AniDbConfig;
use crate::rate_limit::{BanSnapshot, PoliteRateLimiter};
use crate::xml::{AnimeParseOptions, ParsedAnime, parse_anime_xml_with_options};

const MAX_RETRY_AFTER_SECS: u64 = 86_400;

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
    if let Some(backoff) = rate_limiter.check_backoff().await {
        return Err(backoff_to_fetch_error(&backoff));
    }

    if let Err(cooldown) = rate_limiter.acquire().await {
        return Err(ban_to_fetch_error(&cooldown));
    }

    let url = build_anime_request_url(config, aid)?;
    let response = match http.get(url).send().await {
        Ok(resp) => resp,
        Err(err) => {
            let reason = format!("AniDB HTTP request failed: {err}");
            rate_limiter.record_transient_failure(&reason).await;
            return Err(CachedFetchError::new(ErrorCode::Unavailable, reason));
        }
    };

    let status = response.status();
    let retry_after = parse_retry_after(response.headers());
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let reason = "AniDB HTTP API returned HTTP 429 Too Many Requests";
        let duration = retry_after.unwrap_or(config.ban_cooldown);
        rate_limiter.trip_ban_for(duration, reason).await;
        return Err(CachedFetchError::new(ErrorCode::ResourceExhausted, reason));
    }
    if status == reqwest::StatusCode::SERVICE_UNAVAILABLE {
        let reason = "AniDB HTTP API returned HTTP 503 Service Unavailable";
        let duration = retry_after.unwrap_or(config.ban_cooldown);
        rate_limiter.trip_ban_for(duration, reason).await;
        return Err(CachedFetchError::new(ErrorCode::Unavailable, reason));
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        rate_limiter.record_success().await;
        return Err(CachedFetchError::new(
            ErrorCode::NotFound,
            format!("AniDB anime `{aid}` not found"),
        ));
    }
    if !status.is_success() {
        let reason = format!("AniDB HTTP API returned status {status}");
        if status.is_server_error() {
            rate_limiter.record_transient_failure(&reason).await;
        }
        return Err(CachedFetchError::new(ErrorCode::Unavailable, reason));
    }

    let body = match response.text().await {
        Ok(text) => text,
        Err(err) => {
            let reason = format!("failed reading AniDB XML response: {err}");
            rate_limiter.record_transient_failure(&reason).await;
            return Err(CachedFetchError::new(ErrorCode::Unavailable, reason));
        }
    };

    match parse_anime_xml_with_options(&body, &config.image_base_url, plugin_id, parse_options) {
        Ok(parsed) => {
            rate_limiter.record_success().await;
            Ok((body, parsed))
        }
        Err(err) => {
            if is_ban_api_error(&err) {
                rate_limiter.trip_ban(err.to_string()).await;
            } else if is_not_found_api_error(&err) {
                rate_limiter.record_success().await;
            }
            Err(anidb_error_to_fetch_error(err))
        }
    }
}

fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let raw = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?;
    let secs = raw.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(secs.clamp(1, MAX_RETRY_AFTER_SECS)))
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
            if matches!(*code, Some(500 | 555)) || message.to_ascii_lowercase().contains("banned")
    )
}

fn is_not_found_api_error(err: &AniDbError) -> bool {
    matches!(
        err,
        AniDbError::ApiError { code, message }
            if *code == Some(320) || message.to_ascii_lowercase().contains("not found")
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

fn backoff_to_fetch_error(backoff: &BanSnapshot) -> CachedFetchError {
    CachedFetchError::new(
        ErrorCode::Unavailable,
        format!(
            "AniDB transient backoff active ({}s remaining): {}",
            backoff.remaining.as_secs(),
            backoff.reason
        ),
    )
}

fn anidb_error_to_fetch_error(err: AniDbError) -> CachedFetchError {
    match err {
        AniDbError::ApiError { code, message } => {
            let lower = message.to_ascii_lowercase();
            if code == Some(320) || lower.contains("not found") {
                CachedFetchError::new(ErrorCode::NotFound, message)
            } else if matches!(code, Some(302 | 303))
                || lower.contains("invalid client")
                || lower.contains("client version")
            {
                CachedFetchError::new(ErrorCode::FailedPrecondition, message)
            } else if code == Some(300) {
                CachedFetchError::new(ErrorCode::InvalidArgument, message)
            } else if matches!(code, Some(500 | 555))
                || lower.contains("banned")
                || lower.contains("limit")
            {
                CachedFetchError::new(ErrorCode::ResourceExhausted, message)
            } else {
                CachedFetchError::new(ErrorCode::Unavailable, message)
            }
        }
        AniDbError::XmlParse(msg) => CachedFetchError::new(ErrorCode::Internal, msg),
        other => CachedFetchError::new(ErrorCode::Unavailable, other.to_string()),
    }
}
