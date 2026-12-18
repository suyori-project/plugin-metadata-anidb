//! Suyori v1 ConnectRPC metadata plugin for AniDB (`metadata_anidb`).
//!
//! Translates AniDB HTTP XML API responses and optional local `anime-titles.xml` dumps into
//! `suyori.plugin.v1.MetadataPluginService` for the `Anime` domain while enforcing polite
//! rate limiting, single-flight deduplication, optional disk caching, and ban cooldowns.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod cache;
pub mod config;
pub mod rate_limit;
mod search;
pub mod service;
mod upstream;
pub mod xml;

use std::sync::Arc;

use suyori_contracts::connectrpc::Router;
use suyori_contracts::suyori::plugin::v1::MetadataPluginServiceExt;
use suyori_plugin_sdk::{PluginServer, SdkError};
use thiserror::Error;

pub use config::{AniDbConfig, IndexedTitle, TitleIndexEntry};
pub use service::{AniDbPlugin, MAX_BATCH_SIZE, PLUGIN_ID};

/// Errors returned while configuring or running `suyori-plugin-metadata-anidb`.
#[derive(Debug, Error)]
pub enum AniDbError {
    /// Invalid runtime configuration.
    #[error("configuration error: {0}")]
    Config(String),
    /// Error from `suyori-plugin-sdk` (manifest validation, secret loading, or server bind).
    #[error(transparent)]
    Sdk(#[from] SdkError),
    /// Error initializing the outbound HTTP client.
    #[error("HTTP client initialization error: {0}")]
    HttpClient(String),
    /// Error loading or decompressing a local AniDB title dump.
    #[error("title dump error: {0}")]
    TitleDump(String),
    /// Malformed or unexpected AniDB XML payload.
    #[error("XML parse error: {0}")]
    XmlParse(String),
    /// Explicit `<error>` response returned by the AniDB HTTP XML API.
    #[error("AniDB API error (code={code:?}): {message}")]
    ApiError {
        /// Optional numeric AniDB error code attribute.
        code: Option<u32>,
        /// Error text returned inside `<error>...</error>`.
        message: String,
    },
}

/// Build a [`PluginServer`] with validated configuration, ready to bind or convert into a router.
pub fn try_build_server(config: AniDbConfig) -> Result<PluginServer, AniDbError> {
    let plugin = AniDbPlugin::try_new(config)?;
    Ok(PluginServer::with_lifecycle(plugin.clone())
        .register(|router| Arc::new(plugin).register(router)))
}

/// Build a validated ConnectRPC [`Router`] exposing `PluginService` and `MetadataPluginService`.
pub fn try_build_router(config: AniDbConfig) -> Result<Router, AniDbError> {
    Ok(try_build_server(config)?.into_router())
}

/// Build a ConnectRPC [`Router`] mounting `PluginService` and `MetadataPluginService` for
/// in-process hosts such as `plugin-runner`.
pub fn build_router(config: AniDbConfig) -> Router {
    let plugin = AniDbPlugin::new_infallible(config);
    PluginServer::with_lifecycle(plugin.clone())
        .register(|router| Arc::new(plugin).register(router))
        .into_router()
}

/// Build a validated [`suyori_plugin_sdk::axum::Router`] serving `GET /healthz` alongside
/// `PluginService` and `MetadataPluginService`.
pub fn try_build_axum_router(
    config: AniDbConfig,
) -> Result<suyori_plugin_sdk::axum::Router, AniDbError> {
    Ok(try_build_server(config)?.into_axum_router())
}

/// Build an infallible [`suyori_plugin_sdk::axum::Router`] serving `GET /healthz` alongside
/// `PluginService` and `MetadataPluginService` for multiplexed hosts.
pub fn build_axum_router(config: AniDbConfig) -> suyori_plugin_sdk::axum::Router {
    let plugin = AniDbPlugin::new_infallible(config);
    PluginServer::with_lifecycle(plugin.clone())
        .register(|router| Arc::new(plugin).register(router))
        .into_axum_router()
}
