//! Parser for AniDB HTTP XML API `<anime>` documents.

use std::collections::HashSet;

use roxmltree::{Document, Node};
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::suyori::common::v1::{
    AnimeFormat, Artwork, EpisodeKind, ExternalId, LocalizedText, MediaDomain,
};
use suyori_contracts::suyori::plugin::v1::{EpisodeMetadata, MediaMetadata, MediaRelation};

use crate::AniDbError;
use crate::xml::episodes::parse_episodes;
use crate::xml::titles::parse_titles_container;
use crate::xml::{
    child_text, derive_release_status, is_truthy_attr, map_anime_format, map_relation_type,
    normalize_numeric_id, normalize_rating, parse_anidb_date,
};

/// Options controlling how AniDB `<anime>` XML payloads are translated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnimeParseOptions {
    /// Whether to include tags marked `localspoiler="true"` or `globalspoiler="true"`.
    /// Defaults to `false` to prevent leaking plot spoilers in metadata tags.
    pub include_spoiler_tags: bool,
}

/// Parsed AniDB anime record containing both top-level metadata and episode metadata.
#[derive(Debug, Clone)]
pub struct ParsedAnime {
    /// Canonical-ready `MediaMetadata` mapped from the AniDB `<anime>` document.
    pub metadata: MediaMetadata,
    /// Episode list preserving AniDB episode types and parsed numeric numbers.
    pub episodes: Vec<EpisodeMetadata>,
}

/// Parse an AniDB HTTP XML API `<anime>` document into Suyori v1 Protobuf messages using default
/// options (spoiler tags excluded; ratings normalized from AniDB's 1–10 scale to `0.0..=100.0`).
pub fn parse_anime_xml(
    xml: &str,
    image_base_url: &str,
    source_plugin_id: &str,
) -> Result<ParsedAnime, AniDbError> {
    parse_anime_xml_with_options(
        xml,
        image_base_url,
        source_plugin_id,
        AnimeParseOptions::default(),
    )
}

/// Parse an AniDB HTTP XML API `<anime>` document with explicit [`AnimeParseOptions`].
pub fn parse_anime_xml_with_options(
    xml: &str,
    image_base_url: &str,
    source_plugin_id: &str,
    options: AnimeParseOptions,
) -> Result<ParsedAnime, AniDbError> {
    let doc = Document::parse(xml)
        .map_err(|err| AniDbError::XmlParse(format!("malformed AniDB XML: {err}")))?;
    let root = doc.root_element();

    if root.tag_name().name() == "error" {
        let code = root
            .attribute("code")
            .and_then(|c| c.trim().parse::<u32>().ok());
        let message = root
            .text()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("AniDB API returned an error")
            .to_owned();
        return Err(AniDbError::ApiError { code, message });
    }

    if root.tag_name().name() != "anime" {
        return Err(AniDbError::XmlParse(format!(
            "unexpected root XML element `<{}>` (expected `<anime>`)",
            root.tag_name().name()
        )));
    }

    let aid_str = root
        .attribute("id")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AniDbError::XmlParse("missing `id` attribute on `<anime>`".into()))?;
    let aid: u32 = aid_str.parse().map_err(|err| {
        AniDbError::XmlParse(format!("invalid `<anime id=\"{aid_str}\">`: {err}"))
    })?;
    if aid == 0 {
        return Err(AniDbError::XmlParse("`<anime id>` must be positive".into()));
    }

    let is_adult = is_truthy_attr(root.attribute("restricted"));

    let anime_format = child_text(root, "type")
        .map(map_anime_format)
        .unwrap_or(AnimeFormat::ANIME_FORMAT_UNSPECIFIED);

    let total_episodes = child_text(root, "episodecount")
        .and_then(|raw| raw.parse::<u32>().ok())
        .filter(|count| *count > 0);

    let (start_year, started_at) = child_text(root, "startdate")
        .map(parse_anidb_date)
        .unwrap_or((None, None));
    let (_end_year, ended_at) = child_text(root, "enddate")
        .map(parse_anidb_date)
        .unwrap_or((None, None));

    let release_status = derive_release_status(started_at.as_ref(), ended_at.as_ref());

    let titles = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "titles")
        .map(parse_titles_container)
        .unwrap_or_default();

    let synopses = child_text(root, "description")
        .map(clean_description)
        .filter(|s| !s.is_empty())
        .map(|value| {
            vec![LocalizedText {
                language: "en".to_owned(),
                value,
                ..Default::default()
            }]
        })
        .unwrap_or_default();

    let artwork = child_text(root, "picture")
        .map(|pic| {
            let base = image_base_url.trim_end_matches('/');
            let file = pic.trim_start_matches('/');
            vec![Artwork {
                kind: "poster".to_owned(),
                url: format!("{base}/{file}"),
                width: None,
                height: None,
                language: String::new(),
                source_plugin_id: source_plugin_id.to_owned(),
                ..Default::default()
            }]
        })
        .unwrap_or_default();

    let community_score = parse_community_score(root);
    let tags = parse_tags(root, options.include_spoiler_tags);
    let studios = parse_studios(root);
    let relations = parse_relations(root, source_plugin_id);
    let episodes = parse_episodes(root, source_plugin_id);

    let runtime_seconds = episodes
        .iter()
        .find(|ep| {
            ep.episode_ref
                .as_option()
                .is_some_and(|r| r.kind == EnumValue::from(EpisodeKind::EPISODE_KIND_REGULAR))
                && ep.runtime_seconds.is_some()
        })
        .and_then(|ep| ep.runtime_seconds);

    let metadata = MediaMetadata {
        domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
        external_ids: vec![ExternalId {
            provider: "anidb".to_owned(),
            domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            value: aid.to_string(),
            confidence: 1.0,
            source_plugin_id: source_plugin_id.to_owned(),
            ..Default::default()
        }],
        anime_format: EnumValue::from(anime_format),
        release_status: EnumValue::from(release_status),
        titles,
        synopses,
        release_year: start_year,
        started_at: started_at.map_or_else(MessageField::none, MessageField::some),
        ended_at: ended_at.map_or_else(MessageField::none, MessageField::some),
        total_episodes,
        runtime_seconds,
        genres: Vec::new(),
        tags,
        studios,
        community_score,
        artwork,
        relations,
        is_adult,
        ..Default::default()
    };

    Ok(ParsedAnime { metadata, episodes })
}

fn parse_community_score(root: Node<'_, '_>) -> Option<f32> {
    root.children()
        .find(|n| n.is_element() && n.tag_name().name() == "ratings")
        .and_then(|ratings| {
            child_text(ratings, "permanent")
                .or_else(|| child_text(ratings, "temporary"))
                .and_then(|s| s.parse::<f32>().ok())
                .and_then(normalize_rating)
        })
}

fn parse_tags(root: Node<'_, '_>, include_spoiler_tags: bool) -> Vec<String> {
    let Some(tags_node) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "tags")
    else {
        return Vec::new();
    };

    let mut seen = HashSet::new();
    let mut tags = Vec::new();
    for tag_node in tags_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "tag")
    {
        if !include_spoiler_tags
            && (is_truthy_attr(tag_node.attribute("localspoiler"))
                || is_truthy_attr(tag_node.attribute("globalspoiler")))
        {
            continue;
        }
        if let Some(name) = child_text(tag_node, "name")
            && seen.insert(name.to_ascii_lowercase())
        {
            tags.push(name.to_owned());
        }
    }
    tags
}

fn parse_studios(root: Node<'_, '_>) -> Vec<String> {
    let Some(creators_node) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "creators")
    else {
        return Vec::new();
    };

    let mut seen = HashSet::new();
    let mut studios = Vec::new();
    for creator in creators_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "name")
    {
        let role = creator
            .attribute("type")
            .map(str::trim)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if role != "animation work" && role != "work" {
            continue;
        }
        if let Some(name) = creator.text().map(str::trim).filter(|s| !s.is_empty())
            && seen.insert(name.to_ascii_lowercase())
        {
            studios.push(name.to_owned());
        }
    }
    studios
}

fn parse_relations(root: Node<'_, '_>, source_plugin_id: &str) -> Vec<MediaRelation> {
    let Some(rel_node) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "relatedanime")
    else {
        return Vec::new();
    };

    let mut relations = Vec::new();
    for anime in rel_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "anime")
    {
        let Some(target_id) = anime.attribute("id").and_then(normalize_numeric_id) else {
            continue;
        };
        let Some(rel_type) = anime.attribute("type").and_then(map_relation_type) else {
            continue;
        };
        relations.push(MediaRelation {
            relation_type: EnumValue::from(rel_type),
            target_external_id: MessageField::some(ExternalId {
                provider: "anidb".to_owned(),
                domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
                value: target_id,
                confidence: 1.0,
                source_plugin_id: source_plugin_id.to_owned(),
                ..Default::default()
            }),
            ..Default::default()
        });
    }
    relations
}

fn clean_description(raw: &str) -> String {
    raw.trim().replace("\r\n", "\n")
}
