//! Bounded in-memory cache, optional persistent disk cache, and single-flight request
//! coalescing for AniDB anime XML documents.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use suyori_contracts::connectrpc::{ConnectError, ErrorCode};
use tokio::sync::OnceCell;

use crate::config::DEFAULT_MAX_NEGATIVE_CACHE_ENTRIES;
use crate::xml::{AnimeParseOptions, ParsedAnime, parse_anime_xml_with_options};

static TMP_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Cloneable error representation stored inside single-flight cells.
#[derive(Debug, Clone)]
pub struct CachedFetchError {
    /// ConnectRPC error code.
    pub code: ErrorCode,
    /// Human-readable error message.
    pub message: String,
}

impl CachedFetchError {
    /// Construct a new cloneable fetch error.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Convert into a ConnectRPC [`ConnectError`].
    pub fn into_connect_error(self) -> ConnectError {
        match self.code {
            ErrorCode::InvalidArgument => ConnectError::invalid_argument(self.message),
            ErrorCode::NotFound => ConnectError::not_found(self.message),
            ErrorCode::ResourceExhausted => ConnectError::resource_exhausted(self.message),
            ErrorCode::FailedPrecondition => ConnectError::failed_precondition(self.message),
            ErrorCode::Unavailable => ConnectError::unavailable(self.message),
            ErrorCode::Unimplemented => ConnectError::unimplemented(self.message),
            _ => ConnectError::internal(self.message),
        }
    }
}

#[derive(Debug, Clone)]
struct CachedEntry {
    parsed: ParsedAnime,
    fetched_at: Instant,
    last_accessed: Instant,
}

type InFlightCell = OnceCell<Result<ParsedAnime, CachedFetchError>>;
type InFlightMap = HashMap<u32, Arc<InFlightCell>>;

struct InFlightGuard {
    map: Arc<Mutex<InFlightMap>>,
    aid: u32,
    cell: Arc<InFlightCell>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut map = self.map.lock().unwrap_or_else(PoisonError::into_inner);
        let should_remove = self.cell.initialized() || Arc::strong_count(&self.cell) <= 2;
        if should_remove
            && map
                .get(&self.aid)
                .is_some_and(|e| Arc::ptr_eq(e, &self.cell))
        {
            map.remove(&self.aid);
        }
    }
}

/// Manages bounded in-memory caching, optional disk persistence, and single-flight deduplication
/// keyed by AniDB `aid`.
#[derive(Debug)]
pub struct AnimeCache {
    cache_ttl: Duration,
    negative_cache_ttl: Duration,
    max_entries: usize,
    cache_dir: Option<PathBuf>,
    memory: Mutex<HashMap<u32, CachedEntry>>,
    negative: Mutex<HashMap<u32, Instant>>,
    stale_hits: AtomicU64,
    in_flight: Arc<Mutex<InFlightMap>>,
}

impl AnimeCache {
    /// Construct a new anime cache with TTL, negative TTL, in-memory entry cap, and optional
    /// persistent disk dir.
    pub fn new(
        cache_ttl: Duration,
        negative_cache_ttl: Duration,
        max_entries: usize,
        cache_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            cache_ttl,
            negative_cache_ttl,
            max_entries,
            cache_dir,
            memory: Mutex::new(HashMap::new()),
            negative: Mutex::new(HashMap::new()),
            stale_hits: AtomicU64::new(0),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Number of entries currently stored in the bounded in-memory cache.
    pub fn memory_len(&self) -> usize {
        self.memory
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Number of missing IDs currently retained in the negative cache.
    pub fn negative_len(&self) -> usize {
        let mut map = self.negative.lock().unwrap_or_else(PoisonError::into_inner);
        map.retain(|_, cached_at| cached_at.elapsed() < self.negative_cache_ttl);
        map.len()
    }

    /// Total number of requests served from stale cache entries during upstream failures.
    pub fn stale_hits(&self) -> u64 {
        self.stale_hits.load(Ordering::Relaxed)
    }

    /// Optional configured persistent disk cache directory.
    pub fn cache_dir(&self) -> Option<&Path> {
        self.cache_dir.as_deref()
    }

    /// Resolve anime `aid` from in-memory cache, optional disk cache, or a coalesced single-flight
    /// upstream fetch.
    pub async fn get_or_fetch<F, Fut>(
        &self,
        aid: u32,
        image_base_url: &str,
        source_plugin_id: &str,
        parse_options: AnimeParseOptions,
        fetch_upstream: F,
    ) -> Result<ParsedAnime, ConnectError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(String, ParsedAnime), CachedFetchError>>,
    {
        if let Some(hit) = self.get_memory(aid) {
            return Ok(hit);
        }
        if self.is_negative_cached(aid) {
            return Err(ConnectError::not_found(format!(
                "AniDB anime `{aid}` not found (negative cached)"
            )));
        }

        let (cell, guard) = {
            let mut map = self
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let cell = Arc::clone(map.entry(aid).or_insert_with(|| Arc::new(OnceCell::new())));
            let guard = InFlightGuard {
                map: Arc::clone(&self.in_flight),
                aid,
                cell: Arc::clone(&cell),
            };
            (cell, guard)
        };

        let result = cell
            .get_or_init(|| async {
                if let Some(hit) = self.get_memory(aid) {
                    return Ok(hit);
                }
                if self.is_negative_cached(aid) {
                    return Err(CachedFetchError::new(
                        ErrorCode::NotFound,
                        format!("AniDB anime `{aid}` not found (negative cached)"),
                    ));
                }

                if let Some((parsed, age, false)) = self
                    .read_disk(aid, image_base_url, source_plugin_id, parse_options, false)
                    .await
                {
                    let fetched_at = Instant::now().checked_sub(age).unwrap_or_else(Instant::now);
                    self.insert_memory(aid, parsed.clone(), fetched_at);
                    return Ok(parsed);
                }

                match fetch_upstream().await {
                    Ok((raw_xml, parsed)) => {
                        self.remove_negative(aid);
                        self.write_disk(aid, &raw_xml).await;
                        self.insert_memory(aid, parsed.clone(), Instant::now());
                        Ok(parsed)
                    }
                    Err(err) if err.code == ErrorCode::NotFound => {
                        self.insert_negative(aid);
                        Err(err)
                    }
                    Err(err)
                        if matches!(
                            err.code,
                            ErrorCode::Unavailable | ErrorCode::ResourceExhausted
                        ) =>
                    {
                        if let Some(stale) = self.get_stale_memory(aid) {
                            self.stale_hits.fetch_add(1, Ordering::Relaxed);
                            tracing::warn!(
                                aid,
                                error = %err.message,
                                "serving stale in-memory AniDB cache entry after upstream error"
                            );
                            return Ok(stale);
                        }
                        if let Some((stale, _, _)) = self
                            .read_disk(aid, image_base_url, source_plugin_id, parse_options, true)
                            .await
                        {
                            self.stale_hits.fetch_add(1, Ordering::Relaxed);
                            tracing::warn!(
                                aid,
                                error = %err.message,
                                "serving stale on-disk AniDB cache entry after upstream error"
                            );
                            return Ok(stale);
                        }
                        Err(err)
                    }
                    Err(err) => Err(err),
                }
            })
            .await
            .clone();

        drop(guard);
        result.map_err(CachedFetchError::into_connect_error)
    }

    fn is_negative_cached(&self, aid: u32) -> bool {
        if self.negative_cache_ttl.is_zero() {
            return false;
        }
        let mut map = self.negative.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(cached_at) = map.get(&aid) else {
            return false;
        };
        if cached_at.elapsed() >= self.negative_cache_ttl {
            map.remove(&aid);
            return false;
        }
        true
    }

    fn insert_negative(&self, aid: u32) {
        if self.negative_cache_ttl.is_zero() {
            return;
        }
        let mut map = self.negative.lock().unwrap_or_else(PoisonError::into_inner);
        if map.len() >= DEFAULT_MAX_NEGATIVE_CACHE_ENTRIES && !map.contains_key(&aid) {
            map.retain(|_, cached_at| cached_at.elapsed() < self.negative_cache_ttl);
        }
        if map.len() >= DEFAULT_MAX_NEGATIVE_CACHE_ENTRIES
            && !map.contains_key(&aid)
            && let Some(oldest) = map.iter().min_by_key(|(_, ts)| **ts).map(|(k, _)| *k)
        {
            map.remove(&oldest);
        }
        map.insert(aid, Instant::now());
    }

    fn remove_negative(&self, aid: u32) {
        let mut map = self.negative.lock().unwrap_or_else(PoisonError::into_inner);
        map.remove(&aid);
    }

    fn get_memory(&self, aid: u32) -> Option<ParsedAnime> {
        if self.cache_ttl.is_zero() || self.max_entries == 0 {
            return None;
        }
        let mut map = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = map.get_mut(&aid)?;
        if entry.fetched_at.elapsed() >= self.cache_ttl {
            return None;
        }
        entry.last_accessed = Instant::now();
        Some(entry.parsed.clone())
    }

    fn get_stale_memory(&self, aid: u32) -> Option<ParsedAnime> {
        if self.max_entries == 0 {
            return None;
        }
        let mut map = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = map.get_mut(&aid)?;
        entry.last_accessed = Instant::now();
        Some(entry.parsed.clone())
    }

    fn insert_memory(&self, aid: u32, parsed: ParsedAnime, fetched_at: Instant) {
        if self.cache_ttl.is_zero() || self.max_entries == 0 {
            return;
        }
        let now = Instant::now();
        let mut map = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
        if map.len() >= self.max_entries && !map.contains_key(&aid) {
            map.retain(|_, entry| entry.fetched_at.elapsed() < self.cache_ttl);
        }
        while map.len() >= self.max_entries && !map.contains_key(&aid) {
            let Some(evict_aid) = map
                .iter()
                .min_by_key(|(k, v)| (v.last_accessed, **k))
                .map(|(k, _)| *k)
            else {
                break;
            };
            map.remove(&evict_aid);
        }
        map.insert(
            aid,
            CachedEntry {
                parsed,
                fetched_at,
                last_accessed: now,
            },
        );
    }

    fn disk_path(&self, aid: u32) -> Option<PathBuf> {
        self.cache_dir
            .as_ref()
            .map(|dir| dir.join(format!("anime-{aid}.xml")))
    }

    async fn read_disk(
        &self,
        aid: u32,
        image_base_url: &str,
        source_plugin_id: &str,
        parse_options: AnimeParseOptions,
        allow_stale: bool,
    ) -> Option<(ParsedAnime, Duration, bool)> {
        if !allow_stale && self.cache_ttl.is_zero() {
            return None;
        }
        let path = self.disk_path(aid)?;
        let meta = tokio::fs::metadata(&path).await.ok()?;
        let modified = meta.modified().ok()?;
        let (age, is_stale) = match SystemTime::now().duration_since(modified) {
            Ok(age) if age < self.cache_ttl => (age, false),
            Ok(age) if allow_stale => (age, true),
            Ok(_) => return None,
            Err(skew) if skew.duration() <= Duration::from_secs(5) => (Duration::ZERO, false),
            Err(_) if allow_stale => (Duration::ZERO, true),
            Err(_) => return None,
        };

        let raw_xml = tokio::fs::read_to_string(&path).await.ok()?;
        match parse_anime_xml_with_options(
            &raw_xml,
            image_base_url,
            source_plugin_id,
            parse_options,
        ) {
            Ok(parsed) => Some((parsed, age, is_stale)),
            Err(err) => {
                tracing::warn!(
                    aid,
                    path = %path.display(),
                    error = %err,
                    "ignoring corrupt cached AniDB XML file"
                );
                None
            }
        }
    }

    async fn write_disk(&self, aid: u32, raw_xml: &str) {
        if self.cache_ttl.is_zero() {
            return;
        }
        let Some(dir) = &self.cache_dir else {
            return;
        };
        if let Err(err) = tokio::fs::create_dir_all(dir).await {
            tracing::warn!(
                aid,
                dir = %dir.display(),
                error = %err,
                "failed creating AniDB cache directory"
            );
            return;
        }

        let seq = TMP_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = dir.join(format!(".anime-{aid}-{}-{seq}.tmp", std::process::id()));
        let final_path = dir.join(format!("anime-{aid}.xml"));

        if let Err(err) = tokio::fs::write(&tmp_path, raw_xml.as_bytes()).await {
            tracing::warn!(
                aid,
                path = %tmp_path.display(),
                error = %err,
                "failed writing temporary AniDB cache file"
            );
            return;
        }

        if let Err(err) = tokio::fs::rename(&tmp_path, &final_path).await {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            tracing::warn!(
                aid,
                path = %final_path.display(),
                error = %err,
                "failed committing AniDB cache file"
            );
        }
    }
}
