//! Parsers for AniDB `<titles>` containers and local `anime-titles.xml(.gz)` dumps.

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

use flate2::read::GzDecoder;
use roxmltree::{Document, Node};
use suyori_contracts::suyori::common::v1::LocalizedText;

use crate::AniDbError;
use crate::config::{IndexedTitle, TitleIndexEntry};
use crate::xml::{normalize_lang, xml_lang};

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

pub(crate) fn title_type_priority(title_type: &str) -> u8 {
    match title_type.trim().to_ascii_lowercase().as_str() {
        "main" => 0,
        "official" => 1,
        "syn" => 2,
        "short" => 3,
        _ => 4,
    }
}

pub(crate) fn parse_titles_container(titles_node: Node<'_, '_>) -> Vec<LocalizedText> {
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
