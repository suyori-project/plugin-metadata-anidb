//! Strict polite rate-limiting tracker for the AniDB HTTP XML API (1 request per window).

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use suyori_contracts::buffa::MessageField;
use suyori_contracts::buffa_types::google::protobuf::Timestamp;
use suyori_contracts::suyori::plugin::v1::RateLimitBucket;
use tokio::sync::Mutex;

/// Name of the AniDB HTTP XML API rate-limit bucket reported via `GetRateLimitStatus`.
pub const ANIDB_BUCKET_NAME: &str = "anidb_http_api";

#[derive(Debug, Default)]
struct RateLimitState {
    last_request: Option<Instant>,
    reset_at_wall: Option<SystemTime>,
}

/// Serializes outbound AniDB HTTP requests with a polite minimum spacing (default 1 req / 2s).
#[derive(Debug)]
pub struct PoliteRateLimiter {
    window: Duration,
    state: Mutex<RateLimitState>,
}

impl PoliteRateLimiter {
    /// Create a new polite rate limiter enforcing `window` between consecutive requests.
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            state: Mutex::new(RateLimitState::default()),
        }
    }

    /// Configured minimum request spacing.
    pub fn window(&self) -> Duration {
        self.window
    }

    /// Wait until the polite request window allows the next outbound request, then reserve a slot.
    pub async fn acquire(&self) {
        let mut guard = self.state.lock().await;
        if !self.window.is_zero()
            && let Some(last) = guard.last_request
        {
            let elapsed = last.elapsed();
            if elapsed < self.window {
                tokio::time::sleep(self.window.saturating_sub(elapsed)).await;
            }
        }
        guard.last_request = Some(Instant::now());
        guard.reset_at_wall = Some(SystemTime::now() + self.window);
    }

    /// Return the current AniDB rate-limit bucket snapshot for `GetRateLimitStatus`.
    pub async fn status(&self) -> RateLimitBucket {
        let guard = self.state.lock().await;
        let now_wall = SystemTime::now();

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

/// Convert a [`SystemTime`] into a Protobuf [`Timestamp`].
pub fn system_time_to_timestamp(time: SystemTime) -> Timestamp {
    let dur = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    Timestamp {
        seconds: i64::try_from(dur.as_secs()).unwrap_or(i64::MAX),
        nanos: i32::try_from(dur.subsec_nanos()).unwrap_or(0),
        ..Default::default()
    }
}
