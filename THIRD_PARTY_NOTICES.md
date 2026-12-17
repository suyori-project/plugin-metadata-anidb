# Third-Party Notices

`suyori-project/plugin-metadata-anidb` is licensed under `AGPL-3.0-or-later`.

Key upstream dependencies (audited via `deny.toml` and `cargo-deny` in CI):
- `suyori-contracts`, `suyori-plugin-sdk` (`MIT OR Apache-2.0`) — Suyori v1 Protobuf/ConnectRPC contracts and plugin runtime helpers
- `reqwest`, `url` (`MIT OR Apache-2.0`) — Async HTTP/HTTPS client (rustls TLS backend)
- `roxmltree` (`MIT OR Apache-2.0`) — Pure-Rust read-only XML parser
- `flate2` (`MIT OR Apache-2.0`) — Pure-Rust gzip decompression for local title dumps
- `tokio`, `tracing`, `tracing-subscriber` (`MIT`) — Async runtime and structured logging
- `thiserror`, `time` (`MIT OR Apache-2.0`) — Error derivation and UTC calendar date parsing
