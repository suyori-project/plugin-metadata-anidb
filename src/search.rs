//! Local title-index search helpers for `SearchMediaMetadata`.

use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::connectrpc::ConnectError;
use suyori_contracts::suyori::common::v1::{ExternalId, LocalizedText, MediaDomain, PageResponse};
use suyori_contracts::suyori::plugin::v1::{
    MediaMetadata, SearchMediaMetadataRequest, SearchMediaMetadataResponse,
};

use crate::config::TitleIndexEntry;

const DEFAULT_SEARCH_PAGE_SIZE: usize = 20;
const MAX_SEARCH_PAGE_SIZE: usize = 100;

pub(crate) fn search_title_index(
    title_index: &[TitleIndexEntry],
    req: &SearchMediaMetadataRequest,
    plugin_id: &str,
) -> Result<SearchMediaMetadataResponse, ConnectError> {
    if req.domain != EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME)
        && req.domain != EnumValue::from(MediaDomain::MEDIA_DOMAIN_UNSPECIFIED)
    {
        return Err(ConnectError::invalid_argument(
            "metadata_anidb only supports MEDIA_DOMAIN_ANIME",
        ));
    }

    let query = req.query.trim().to_ascii_lowercase();
    if query.is_empty() {
        return Err(ConnectError::invalid_argument("query must not be empty"));
    }

    let page_req = req.page.as_option();
    let page_size = page_req
        .map(|p| p.page_size as usize)
        .filter(|s| *s > 0)
        .unwrap_or(DEFAULT_SEARCH_PAGE_SIZE)
        .min(MAX_SEARCH_PAGE_SIZE);
    let offset = page_req
        .map(|p| p.page_token.trim())
        .filter(|t| !t.is_empty())
        .map(|t| {
            t.parse::<usize>()
                .map_err(|_| ConnectError::invalid_argument(format!("invalid page_token `{t}`")))
        })
        .transpose()?
        .unwrap_or(0);

    let mut scored: Vec<(u8, &TitleIndexEntry)> = title_index
        .iter()
        .filter_map(|entry| {
            let best_rank = entry
                .titles
                .iter()
                .filter_map(|title| {
                    let lower = title.value.to_ascii_lowercase();
                    if lower == query {
                        Some(0u8)
                    } else if lower.starts_with(&query) {
                        Some(1u8)
                    } else if lower.contains(&query) {
                        Some(2u8)
                    } else {
                        None
                    }
                })
                .min()?;
            Some((best_rank, entry))
        })
        .collect();

    scored.sort_by_key(|(rank, entry)| (*rank, entry.aid));
    let total_size = u64::try_from(scored.len()).unwrap_or(u64::MAX);

    let slice_end = offset.saturating_add(page_size).min(scored.len());
    let items: Vec<MediaMetadata> = if offset < scored.len() {
        scored[offset..slice_end]
            .iter()
            .map(|(_, entry)| title_entry_to_metadata(entry, plugin_id))
            .collect()
    } else {
        Vec::new()
    };

    let next_page_token = if slice_end < scored.len() {
        slice_end.to_string()
    } else {
        String::new()
    };

    Ok(SearchMediaMetadataResponse {
        items,
        page: MessageField::some(PageResponse {
            next_page_token,
            total_size: Some(total_size),
            ..Default::default()
        }),
        ..Default::default()
    })
}

fn title_entry_to_metadata(entry: &TitleIndexEntry, plugin_id: &str) -> MediaMetadata {
    MediaMetadata {
        domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
        external_ids: vec![ExternalId {
            provider: "anidb".to_owned(),
            domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            value: entry.aid.to_string(),
            confidence: 1.0,
            source_plugin_id: plugin_id.to_owned(),
            ..Default::default()
        }],
        titles: entry
            .titles
            .iter()
            .map(|t| LocalizedText {
                language: t.language.clone(),
                value: t.value.clone(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}
