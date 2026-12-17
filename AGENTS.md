# Repository Instructions (`plugin-metadata-anidb`)

## Scope
Official Suyori `MetadataPluginService` implementation for AniDB (`AGPL-3.0-or-later`), strictly scoped to the `Anime` domain.

## Architectural Rules
- Thin mediator only: translate AniDB HTTP XML API data and optional local title dumps into Suyori v1 ConnectRPC contracts. Never implement library sync, ranking, or metadata precedence here.
- Respect AniDB API politeness: enforce the configured minimum request interval (default 1 request per 2 seconds), report live budget state in `GetRateLimitStatus`, cache fetched anime documents, and never issue outbound AniDB requests inside `HealthCheck`.
- Keep `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`, and zero `.unwrap()` / `.expect()` in library and binary code.
- Expose both `pub fn build_router(config: AniDbConfig) -> Router` for in-process hosting (`plugin-runner`) and the standalone `suyori-plugin-metadata-anidb` binary.
- Use pure-Rust XML parsing (`roxmltree`) and rustls TLS (`reqwest` without `openssl`).
- Remain strictly protocol-generic and public-safe: never reference private repositories, unofficial scrapers, or commercial debrid providers.

## Validation
Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked`, `cargo-deny check`, and `gitleaks` before committing with `git commit -S`.
