//! Parser for AniDB `<episodes>` elements inside an `<anime>` document.

use std::collections::HashSet;

use roxmltree::Node;
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::suyori::common::v1::{
    EpisodeKind, EpisodeRef, ExternalId, LocalizedText, MediaDomain,
};
use suyori_contracts::suyori::plugin::v1::EpisodeMetadata;

use crate::xml::{
    child_text, map_episode_kind, normalize_lang, normalize_numeric_id, parse_anidb_date,
    parse_episode_number, xml_lang,
};

pub(crate) fn parse_episodes(root: Node<'_, '_>, source_plugin_id: &str) -> Vec<EpisodeMetadata> {
    let Some(episodes_node) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "episodes")
    else {
        return Vec::new();
    };

    let mut episodes = Vec::new();
    for ep_node in episodes_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "episode")
    {
        let Some(epno_node) = ep_node
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "epno")
        else {
            continue;
        };

        let kind = epno_node
            .attribute("type")
            .map(map_episode_kind)
            .unwrap_or(EpisodeKind::EPISODE_KIND_UNSPECIFIED);

        let Some(episode_number) = epno_node.text().and_then(parse_episode_number) else {
            continue;
        };

        let mut external_ids = Vec::new();
        if let Some(eid) = ep_node.attribute("id").and_then(normalize_numeric_id) {
            external_ids.push(ExternalId {
                provider: "anidb_episode".to_owned(),
                domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
                value: eid,
                confidence: 1.0,
                source_plugin_id: source_plugin_id.to_owned(),
                globally_unique_episode_id: true,
                ..Default::default()
            });
        }

        let mut titles = Vec::new();
        let mut seen_titles = HashSet::new();
        for title_node in ep_node
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "title")
        {
            let Some(value) = title_node.text().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let language = normalize_lang(xml_lang(title_node).unwrap_or("und"));
            if seen_titles.insert((language.clone(), value.to_owned())) {
                titles.push(LocalizedText {
                    language,
                    value: value.to_owned(),
                    ..Default::default()
                });
            }
        }

        let synopses = child_text(ep_node, "summary")
            .map(|value| {
                vec![LocalizedText {
                    language: "en".to_owned(),
                    value: value.to_owned(),
                    ..Default::default()
                }]
            })
            .unwrap_or_default();

        let aired_at = child_text(ep_node, "airdate")
            .and_then(|raw| parse_anidb_date(raw).1)
            .map_or_else(MessageField::none, MessageField::some);

        let runtime_seconds = child_text(ep_node, "length")
            .and_then(|raw| raw.parse::<u32>().ok())
            .filter(|mins| *mins > 0)
            .and_then(|mins| mins.checked_mul(60));

        let episode_ref = EpisodeRef {
            canonical_episode_id: String::new(),
            canonical_media_id: String::new(),
            kind: EnumValue::from(kind),
            season_number: None,
            episode_number: Some(episode_number),
            absolute_number: (kind == EpisodeKind::EPISODE_KIND_REGULAR).then_some(episode_number),
            external_ids,
            ..Default::default()
        };

        episodes.push(EpisodeMetadata {
            episode_ref: MessageField::some(episode_ref),
            titles,
            synopses,
            aired_at,
            runtime_seconds,
            artwork: Vec::new(),
            ..Default::default()
        });
    }

    episodes.sort_by_key(|ep| {
        let ep_ref = ep.episode_ref.as_option();
        let kind_rank = match ep_ref.map(|r| r.kind) {
            Some(v) if v == EnumValue::from(EpisodeKind::EPISODE_KIND_REGULAR) => 1u8,
            Some(v) if v == EnumValue::from(EpisodeKind::EPISODE_KIND_SPECIAL) => 2u8,
            Some(v) if v == EnumValue::from(EpisodeKind::EPISODE_KIND_CREDIT) => 3u8,
            Some(v) if v == EnumValue::from(EpisodeKind::EPISODE_KIND_TRAILER) => 4u8,
            Some(v) if v == EnumValue::from(EpisodeKind::EPISODE_KIND_PARODY) => 5u8,
            Some(v) if v == EnumValue::from(EpisodeKind::EPISODE_KIND_OTHER) => 6u8,
            _ => 7u8,
        };
        let ep_num = ep_ref.and_then(|r| r.episode_number).unwrap_or(0);
        (kind_rank, ep_num)
    });

    episodes
}
