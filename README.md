# Suyori AniDB Metadata Plugin

Official AniDB metadata and episode plugin for [Suyori](https://github.com/suyori-project), licensed under `AGPL-3.0-or-later`.

`suyori-plugin-metadata-anidb` translates AniDB HTTP XML API responses into the Suyori v1 `MetadataPluginService` contract for the `Anime` domain, preserving localized titles (`en`, `ja-Latn`, `ja`), anime formats, directed sequel/prequel relations, and AniDB episode classifications (`Regular`, `Special`, `Credit`, `Trailer`, `Parody`, `Other`).

## Reliability & Normalization

- **Single-flight request coalescing:** Concurrent lookups for the same AniDB `aid` coalesce into a single upstream HTTP call.
- **24-hour caching:** Bounded in-memory LRU cache (default 1024 entries) backed by an optional persistent disk cache (`ANIDB_CACHE_DIR` / `SUYORI_ANIDB_CACHE_DIR`) validated by file modification time so container restarts respect AniDB's 1-fetch/24h guidance.
- **Ban circuit breaker:** Upstream `<error code="500">Banned</error>` responses and HTTP `429`/`503` statuses trip an internal cooldown (default 1 hour), rejecting uncached upstream fetches fail-fast while reporting `DEGRADED` health and `remaining: 0` in `GetRateLimitStatus`.
- **Spoiler filtering & rating scale:** Tags marked `localspoiler="true"` or `globalspoiler="true"` are excluded by default. AniDB ratings (`1.0–10.0`) are normalized onto Suyori's canonical `0.0–100.0` `community_score` scale.

## Configuration

The standalone binary listens on `SUYORI_LISTEN_ADDR` (default `0.0.0.0:8081`), serves `GET /healthz` alongside ConnectRPC/gRPC procedures, and accepts the following environment variables:

| Variable | Default | Description |
| --- | --- | --- |
| `SUYORI_LISTEN_ADDR` | `0.0.0.0:8081` | Bind address for HTTP `/healthz` and ConnectRPC/gRPC traffic |
| `SUYORI_ANIDB_BASE_URL` | `http://api.anidb.net:9001/httpapi` | AniDB HTTP XML API endpoint |
| `SUYORI_ANIDB_CLIENT` | `suyorimeta` | Registered AniDB HTTP API client identifier |
| `SUYORI_ANIDB_CLIENT_FILE` | *(unset)* | Optional `file://` secret path providing the AniDB client identifier |
| `SUYORI_ANIDB_CLIENT_VER` | `1` | Registered AniDB HTTP API client version |
| `SUYORI_ANIDB_MIN_INTERVAL_MS` | `2000` | Minimum interval between upstream AniDB requests (milliseconds) |
| `SUYORI_ANIDB_CACHE_TTL_SECS` | `86400` | Cache TTL for fetched anime XML responses (seconds) |
| `ANIDB_CACHE_DIR` / `SUYORI_ANIDB_CACHE_DIR` | *(unset)* | Optional directory for persisting raw 24h AniDB XML cache files across restarts |
| `SUYORI_ANIDB_MAX_CACHE_ENTRIES` | `1024` | Maximum number of parsed anime documents retained in memory |
| `ANIDB_BAN_COOLDOWN_SECS` / `SUYORI_ANIDB_BAN_COOLDOWN_SECS` | `3600` | Ban circuit-breaker cooldown duration in seconds |
| `SUYORI_ANIDB_INCLUDE_SPOILER_TAGS` | `false` | Set `true` to retain AniDB local/global spoiler tags |
| `SUYORI_ANIDB_TITLES_FILE` | *(unset)* | Optional local `anime-titles.xml` or `.xml.gz` dump for `SearchMediaMetadata` |

## Documentation & Contracts

- Operator setup and plugin guides: [`suyori-project/docs`](https://github.com/suyori-project/docs)
- API and plugin wire contracts: [`suyori-project/contracts`](https://github.com/suyori-project/contracts)
- Contribution guidelines: [`CONTRIBUTING.md`](https://github.com/suyori-project/.github/blob/main/CONTRIBUTING.md)

## Building and Testing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```
