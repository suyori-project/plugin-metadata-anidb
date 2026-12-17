# Suyori AniDB Metadata Plugin

Official AniDB metadata and episode plugin for [Suyori](https://github.com/suyori-project), licensed under `AGPL-3.0-or-later`.

`suyori-plugin-metadata-anidb` translates AniDB HTTP XML API responses into the Suyori v1 `MetadataPluginService` contract for the `Anime` domain, preserving localized titles (`en`, `ja-Latn`, `ja`), anime formats, directed sequel/prequel relations, and AniDB episode classifications (`Regular`, `Special`, `Credit`, `Trailer`, `Parody`, `Other`).

## Configuration

The standalone binary listens on `SUYORI_LISTEN_ADDR` (default `0.0.0.0:8081`) and accepts the following environment variables:

| Variable | Default | Description |
| --- | --- | --- |
| `SUYORI_LISTEN_ADDR` | `0.0.0.0:8081` | Bind address for ConnectRPC/gRPC traffic |
| `SUYORI_ANIDB_BASE_URL` | `http://api.anidb.net:9001/httpapi` | AniDB HTTP XML API endpoint |
| `SUYORI_ANIDB_CLIENT` | `suyorimeta` | Registered AniDB HTTP API client identifier |
| `SUYORI_ANIDB_CLIENT_FILE` | *(unset)* | Optional `file://` secret path providing the AniDB client identifier |
| `SUYORI_ANIDB_CLIENT_VER` | `1` | Registered AniDB HTTP API client version |
| `SUYORI_ANIDB_MIN_INTERVAL_MS` | `2000` | Minimum interval between upstream AniDB requests (milliseconds) |
| `SUYORI_ANIDB_CACHE_TTL_SECS` | `86400` | In-memory cache TTL for fetched anime XML responses (seconds) |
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
