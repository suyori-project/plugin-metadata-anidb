//! Strict polite rate-limiting tracker and ban circuit breaker for the AniDB HTTP XML API.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use suyori_contracts::buffa::MessageField;
use suyori_contracts::buffa_types::google::protobuf::Timestamp;
use suyori_contracts::suyori::plugin::v1::RateLimitBucket;
use tokio::sync::Mutex;

use crate::config::DEFAULT_BAN_COOLDOWN;

/// Name of the AniDB HTTP XML API rate-limit bucket reported via `GetRateLimitStatus`.
pub const ANIDB_BUCKET_NAME: &str = "anidb_http_api";

/// Snapshot of an active AniDB ban cooldown window.
#[derive(Debug, Clone)]
pub struct BanSnapshot {
    /// Remaining cooldown duration before upstream fetches are permitted again.
    pub remaining: Duration,
    /// Estimated wall-clock timestamp when cooldown expires.
    pub reset_at: SystemTime,
    /// Human-readable reason that triggered the ban circuit breaker.
    pub reason: String,
}

#[derive(Debug, Default)]
struct RateLimitState {
    last_request: Option<Instant>,
    reset_at_wall: Option<SystemTime>,
    banned_until_mono: Option<Instant>,
    banned_until_wall: Option<SystemTime>,
    ban_reason: Option<String>,
}

/// Serializes outbound AniDB HTTP requests with a polite minimum spacing (default 1 req / 2s)
/// and tracks ban cooldowns triggered by `<error code="500">` or HTTP 429/503 responses.
#[derive(Debug)]
pub struct PoliteRateLimiter {
    window: Duration,
    ban_cooldown: Duration,
    state: Mutex<RateLimitState>,
}

impl PoliteRateLimiter {
    /// Create a new polite rate limiter enforcing `window` between consecutive requests with
    /// the default ban cooldown.
    pub fn new(window: Duration) -> Self {
        Self::with_ban_cooldown(window, DEFAULT_BAN_COOLDOWN)
    }

    /// Create a new polite rate limiter with an explicit ban circuit-breaker cooldown duration.
    pub fn with_ban_cooldown(window: Duration, ban_cooldown: Duration) -> Self {
        Self {
            window,
            ban_cooldown,
            state: Mutex::new(RateLimitState::default()),
        }
    }

    /// Configured minimum request spacing.
    pub fn window(&self) -> Duration {
        self.window
    }

    /// Configured ban cooldown duration.
    pub fn ban_cooldown(&self) -> Duration {
        self.ban_cooldown
    }

    /// Return `Some(BanSnapshot)` if the ban circuit breaker is currently tripped.
    pub async fn check_ban(&self) -> Option<BanSnapshot> {
        let mut guard = self.state.lock().await;
        active_ban(&mut guard)
    }

    /// Trip the ban circuit breaker for `ban_cooldown`, suppressing all further upstream fetches
    /// until the cooldown elapses.
    pub async fn trip_ban(&self, reason: impl Into<String>) {
        if self.ban_cooldown.is_zero() {
            return;
        }
        let now_mono = Instant::now();
        let now_wall = SystemTime::now();
        let until_mono = now_mono + self.ban_cooldown;
        let until_wall = now_wall + self.ban_cooldown;
        let reason = reason.into();

        let mut guard = self.state.lock().await;
        let keep_existing = guard
            .banned_until_mono
            .is_some_and(|existing| existing > until_mono);
        if !keep_existing {
            guard.banned_until_mono = Some(until_mono);
            guard.banned_until_wall = Some(until_wall);
            guard.ban_reason = Some(reason);
        }
    }

    /// Wait until the polite request window allows the next outbound request, then reserve a slot.
    ///
    /// Fails fast with `Err(BanSnapshot)` if the ban circuit breaker is active before or after
    /// waiting for the polite window.
    pub async fn acquire(&self) -> Result<(), BanSnapshot> {
        let mut guard = self.state.lock().await;
        if let Some(ban) = active_ban(&mut guard) {
            return Err(ban);
        }
        if !self.window.is_zero()
            && let Some(last) = guard.last_request
        {
            let elapsed = last.elapsed();
            if elapsed < self.window {
                tokio::time::sleep(self.window.saturating_sub(elapsed)).await;
            }
        }
        if let Some(ban) = active_ban(&mut guard) {
            return Err(ban);
        }
        guard.last_request = Some(Instant::now());
        guard.reset_at_wall = Some(SystemTime::now() + self.window);
        Ok(())
    }

    /// Return the current AniDB rate-limit bucket snapshot for `GetRateLimitStatus`.
    pub async fn status(&self) -> RateLimitBucket {
        let mut guard = self.state.lock().await;
        let now_wall = SystemTime::now();

        if let Some(ban) = active_ban(&mut guard) {
            return RateLimitBucket {
                bucket_name: ANIDB_BUCKET_NAME.to_owned(),
                limit: 1,
                remaining: 0,
                reset_at: MessageField::some(system_time_to_timestamp(ban.reset_at)),
                ..Default::default()
            };
        }

        let (remaining, reset_wall) = match (guard.last_request, guard.reset_at_wall) {
            (Some(last), Some(reset)) if !self.window.is_zero() && last.elapsed() < self.window => {
                (0u32, reset)
            }
            _ => (1u32, now_wall + self.window),
        };

        RateLimitBucket {
            bucket_name: ANIDB_BUCKET_NAME.to_owned(),
            limit: 1,
            remaining,
            reset_at: MessageField::some(system_time_to_timestamp(reset_wall)),
            ..Default::default()
        }
    }
}

fn active_ban(state: &mut RateLimitState) -> Option<BanSnapshot> {
    let until_mono = state.banned_until_mono?;
    let now_mono = Instant::now();
    if now_mono >= until_mono {
        state.banned_until_mono = None;
        state.banned_until_wall = None;
        state.ban_reason = None;
        return None;
    }
    let remaining = until_mono.saturating_duration_since(now_mono);
    let reset_at = state
        .banned_until_wall
        .unwrap_or_else(|| SystemTime::now() + remaining);
    let reason = state
        .ban_reason
        .clone()
        .unwrap_or_else(|| "AniDB ban circuit breaker active".to_owned());
    Some(BanSnapshot {
        remaining,
        reset_at,
        reason,
    })
}

/// Convert a [`SystemTime`] into a Protobuf [`Timestamp`].
pub fn system_time_to_timestamp(time: SystemTime) -> Timestamp {
    let dur = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    Timestamp {
        seconds: i64::try_from(dur.as_secs()).unwrap_or(i64::MAX),
        nanos: i32::try_from(dur.subsec_nanos()).unwrap_or(0),
        ..Default::default()
    }
}
