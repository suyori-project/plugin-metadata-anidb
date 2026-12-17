//! Pure-Rust XML parsers for AniDB anime responses and local `anime-titles.xml` dumps.

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use roxmltree::{Document, Node};
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::buffa_types::google::protobuf::Timestamp;
use suyori_contracts::suyori::common::v1::{
    AnimeFormat, Artwork, EpisodeKind, EpisodeRef, ExternalId, LocalizedText, MediaDomain,
    RelationType, ReleaseStatus,
};
use suyori_contracts::suyori::plugin::v1::{EpisodeMetadata, MediaMetadata, MediaRelation};
use time::{Date, Month};

use crate::AniDbError;
use crate::config::{IndexedTitle, TitleIndexEntry};

const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";

/// Parsed AniDB anime record containing both top-level metadata and episode metadata.
#[derive(Debug, Clone)]
pub struct ParsedAnime {
    /// Canonical-ready `MediaMetadata` mapped from the AniDB `<anime>` document.
    pub metadata: MediaMetadata,
    /// Episode list preserving AniDB episode types and parsed numeric numbers.
    pub episodes: Vec<EpisodeMetadata>,
}

/// Parse an AniDB HTTP XML API `<anime>` document into Suyori v1 Protobuf messages.
pub fn parse_anime_xml(
    xml: &str,
    image_base_url: &str,
    source_plugin_id: &str,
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
    let _aid: u32 = aid_str.parse().map_err(|err| {
        AniDbError::XmlParse(format!("invalid `<anime id=\"{aid_str}\">`: {err}"))
    })?;

    let is_adult = root
        .attribute("restricted")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));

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

    let community_score = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "ratings")
        .and_then(|ratings| {
            child_text(ratings, "permanent")
                .or_else(|| child_text(ratings, "temporary"))
                .and_then(|s| s.parse::<f32>().ok())
        });

    let tags = parse_tags(root);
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
            value: aid_str.to_owned(),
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

/// Parse an AniDB `anime-titles.xml` dump into search index entries.
pub fn parse_title_dump_xml(xml: &str) -> Result<Vec<TitleIndexEntry>, AniDbError> {
    let doc = Document::parse(xml)
        .map_err(|err| AniDbError::XmlParse(format!("malformed anime-titles XML: {err}")))?;
    let root = doc.root_element();
    if root.tag_name().name() != "animetitles" {
        return Err(AniDbError::XmlParse(format!(
            "unexpected root XML element `<{}>` (expected `<animetitles>`)",
            root.tag_name().name()
        )));
    }

    let mut entries = Vec::new();
    for anime in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "anime")
    {
        let Some(aid) = anime
            .attribute("aid")
            .and_then(|s| s.trim().parse::<u32>().ok())
        else {
            continue;
        };

        let mut raw_titles: Vec<(u8, IndexedTitle)> = Vec::new();
        for title_node in anime
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "title")
        {
            let Some(value) = title_node.text().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let lang = normalize_lang(xml_lang(title_node).unwrap_or("und"));
            let title_type = title_node
                .attribute("type")
                .map(str::trim)
                .unwrap_or("syn")
                .to_owned();
            let prio = title_type_priority(&title_type);
            raw_titles.push((
                prio,
                IndexedTitle {
                    language: lang,
                    title_type,
                    value: value.to_owned(),
                },
            ));
        }

        if raw_titles.is_empty() {
            continue;
        }
        raw_titles.sort_by_key(|(prio, _)| *prio);
        entries.push(TitleIndexEntry {
            aid,
            titles: raw_titles.into_iter().map(|(_, t)| t).collect(),
        });
    }

    entries.sort_by_key(|entry| entry.aid);
    Ok(entries)
}

/// Load an AniDB `anime-titles.xml` or `.xml.gz` title dump from disk.
pub fn load_title_dump_file(path: &Path) -> Result<Vec<TitleIndexEntry>, AniDbError> {
    let raw_bytes = std::fs::read(path).map_err(|err| {
        AniDbError::TitleDump(format!(
            "failed to read title dump `{}`: {err}",
            path.display()
        ))
    })?;

    let is_gzip = raw_bytes.starts_with(&[0x1f, 0x8b]);
    let xml = if is_gzip {
        let mut decoder = GzDecoder::new(raw_bytes.as_slice());
        let mut decoded = String::new();
        decoder.read_to_string(&mut decoded).map_err(|err| {
            AniDbError::TitleDump(format!(
                "failed to decompress gzip title dump `{}`: {err}",
                path.display()
            ))
        })?;
        decoded
    } else {
        String::from_utf8(raw_bytes).map_err(|err| {
            AniDbError::TitleDump(format!(
                "title dump `{}` is not valid UTF-8: {err}",
                path.display()
            ))
        })?
    };

    parse_title_dump_xml(&xml)
}

/// Map AniDB `<type>` values onto Suyori [`AnimeFormat`].
pub fn map_anime_format(raw: &str) -> AnimeFormat {
    match raw.trim().to_ascii_lowercase().as_str() {
        "tv series" => AnimeFormat::ANIME_FORMAT_TV,
        "movie" => AnimeFormat::ANIME_FORMAT_MOVIE,
        "ova" => AnimeFormat::ANIME_FORMAT_OVA,
        "web" => AnimeFormat::ANIME_FORMAT_ONA,
        "tv special" => AnimeFormat::ANIME_FORMAT_SPECIAL,
        "music video" => AnimeFormat::ANIME_FORMAT_MUSIC,
        _ => AnimeFormat::ANIME_FORMAT_UNSPECIFIED,
    }
}

/// Map AniDB `<relatedanime>` relation types onto Suyori [`RelationType`].
pub fn map_relation_type(raw: &str) -> Option<RelationType> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "prequel" => Some(RelationType::RELATION_TYPE_PREQUEL),
        "sequel" => Some(RelationType::RELATION_TYPE_SEQUEL),
        "side story" => Some(RelationType::RELATION_TYPE_SIDE_STORY),
        "spin-off" | "spinoff" => Some(RelationType::RELATION_TYPE_SPIN_OFF),
        "parent story" | "full story" => Some(RelationType::RELATION_TYPE_PARENT),
        "summary" => Some(RelationType::RELATION_TYPE_SUMMARY),
        "alternative setting" | "alternative version" => {
            Some(RelationType::RELATION_TYPE_ALTERNATIVE)
        }
        _ => None,
    }
}

/// Map AniDB `<epno type="...">` values onto Suyori [`EpisodeKind`].
pub fn map_episode_kind(epno_type: &str) -> EpisodeKind {
    match epno_type.trim() {
        "1" => EpisodeKind::EPISODE_KIND_REGULAR,
        "2" => EpisodeKind::EPISODE_KIND_SPECIAL,
        "3" => EpisodeKind::EPISODE_KIND_CREDIT,
        "4" => EpisodeKind::EPISODE_KIND_TRAILER,
        "5" => EpisodeKind::EPISODE_KIND_PARODY,
        "6" => EpisodeKind::EPISODE_KIND_OTHER,
        _ => EpisodeKind::EPISODE_KIND_UNSPECIFIED,
    }
}

/// Parse an AniDB `<epno>` string (`1`, `01`, `S1`, `C1`, `T2`, `P1`, `O1`, `1-2`) into a numeric episode number.
pub fn parse_episode_number(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    let without_prefix = trimmed.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let digits: String = without_prefix
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u32>().ok()
}

/// Normalize AniDB `xml:lang` values (`x-jat` -> `ja-Latn`, `en` -> `en`, `ja` -> `ja`).
pub fn normalize_lang(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("x-jat") {
        "ja-Latn".to_owned()
    } else if trimmed.eq_ignore_ascii_case("en") {
        "en".to_owned()
    } else if trimmed.eq_ignore_ascii_case("ja") {
        "ja".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Reorder localized texts to put requested `preferred_languages` first without dropping titles.
pub fn sort_by_preferred_languages(titles: &mut [LocalizedText], preferred_languages: &[String]) {
    if preferred_languages.is_empty() {
        return;
    }
    titles.sort_by_key(|title| {
        preferred_languages
            .iter()
            .position(|pref| pref.eq_ignore_ascii_case(&title.language))
            .unwrap_or(usize::MAX)
    });
}

fn child_text<'a>(node: Node<'a, 'a>, tag: &str) -> Option<&'a str> {
    node.children()
        .find(|n| n.is_element() && n.tag_name().name() == tag)
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn xml_lang<'a>(node: Node<'a, 'a>) -> Option<&'a str> {
    node.attribute((XML_NAMESPACE, "lang"))
        .or_else(|| node.attribute("lang"))
}

fn title_type_priority(title_type: &str) -> u8 {
    match title_type.trim().to_ascii_lowercase().as_str() {
        "main" => 0,
        "official" => 1,
        "syn" => 2,
        "short" => 3,
        _ => 4,
    }
}

fn parse_titles_container(titles_node: Node<'_, '_>) -> Vec<LocalizedText> {
    let mut collected: Vec<(u8, LocalizedText)> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    for title_node in titles_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "title")
    {
        let Some(value) = title_node.text().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let lang = normalize_lang(xml_lang(title_node).unwrap_or("und"));
        let prio = title_node
            .attribute("type")
            .map(title_type_priority)
            .unwrap_or(4);
        if seen.insert((lang.clone(), value.to_owned())) {
            collected.push((
                prio,
                LocalizedText {
                    language: lang,
                    value: value.to_owned(),
                    ..Default::default()
                },
            ));
        }
    }

    collected.sort_by_key(|(prio, _)| *prio);
    collected.into_iter().map(|(_, t)| t).collect()
}

fn parse_tags(root: Node<'_, '_>) -> Vec<String> {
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
        let Some(target_id) = anime
            .attribute("id")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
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
                value: target_id.to_owned(),
                confidence: 1.0,
                source_plugin_id: source_plugin_id.to_owned(),
                ..Default::default()
            }),
            ..Default::default()
        });
    }
    relations
}

fn parse_episodes(root: Node<'_, '_>, source_plugin_id: &str) -> Vec<EpisodeMetadata> {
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
        if let Some(eid) = ep_node
            .attribute("id")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            external_ids.push(ExternalId {
                provider: "anidb_episode".to_owned(),
                domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
                value: eid.to_owned(),
                confidence: 1.0,
                source_plugin_id: source_plugin_id.to_owned(),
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
            episode_number,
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
        let ep_num = ep_ref.map(|r| r.episode_number).unwrap_or(0);
        (kind_rank, ep_num)
    });

    episodes
}

fn parse_anidb_date(raw: &str) -> (Option<u32>, Option<Timestamp>) {
    let parts: Vec<&str> = raw.trim().split('-').collect();
    let Some(year) = parts.first().and_then(|s| s.parse::<i32>().ok()) else {
        return (None, None);
    };
    let year_u32 = u32::try_from(year).ok();

    let month_num: u8 = parts.get(1).and_then(|s| s.parse::<u8>().ok()).unwrap_or(1);
    let day_num: u8 = parts.get(2).and_then(|s| s.parse::<u8>().ok()).unwrap_or(1);

    let Ok(month) = Month::try_from(month_num) else {
        return (year_u32, None);
    };
    let Ok(date) = Date::from_calendar_date(year, month, day_num) else {
        return (year_u32, None);
    };
    let ts = Timestamp {
        seconds: date.midnight().assume_utc().unix_timestamp(),
        nanos: 0,
        ..Default::default()
    };
    (year_u32, Some(ts))
}

fn derive_release_status(
    started_at: Option<&Timestamp>,
    ended_at: Option<&Timestamp>,
) -> ReleaseStatus {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0);

    match (started_at, ended_at) {
        (_, Some(end)) if end.seconds <= now_secs => ReleaseStatus::RELEASE_STATUS_FINISHED,
        (Some(start), _) if start.seconds > now_secs => {
            ReleaseStatus::RELEASE_STATUS_NOT_YET_RELEASED
        }
        (Some(_), _) => ReleaseStatus::RELEASE_STATUS_RELEASING,
        (None, None) => ReleaseStatus::RELEASE_STATUS_UNSPECIFIED,
        (None, Some(_)) => ReleaseStatus::RELEASE_STATUS_NOT_YET_RELEASED,
    }
}

fn clean_description(raw: &str) -> String {
    raw.trim().replace("\r\n", "\n")
}
