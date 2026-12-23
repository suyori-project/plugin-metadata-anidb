//! Pure-Rust XML parsers for AniDB anime responses and local `anime-titles.xml` dumps.

pub mod anime;
mod episodes;
pub mod titles;

use std::time::{SystemTime, UNIX_EPOCH};

use roxmltree::Node;
use suyori_contracts::buffa_types::google::protobuf::Timestamp;
use suyori_contracts::suyori::common::v1::{
    AnimeFormat, EpisodeKind, LocalizedText, RelationType, ReleaseStatus,
};
use time::{Date, Month};

pub use anime::{AnimeParseOptions, ParsedAnime, parse_anime_xml, parse_anime_xml_with_options};
pub use titles::{load_title_dump_file, parse_title_dump_xml};

const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";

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

/// Parse an AniDB `<epno>` string (`1`, `01`, `S1`, `C1`, `T2`, `P1`, `O1`, `1-2`) into a numeric
/// episode number.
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

/// Normalize a numeric AniDB identifier by trimming whitespace and stripping leading zeros.
/// Returns `None` for empty, zero-only, or non-digit values.
pub fn normalize_numeric_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let stripped = trimmed.trim_start_matches('0');
    (!stripped.is_empty()).then(|| stripped.to_owned())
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

/// Normalize an AniDB rating (`1.0..=10.0`) onto Suyori's canonical `0.0..=100.0`
/// `MediaMetadata.community_score` scale.
///
/// Non-finite or non-positive values are ignored (`None`). Values in `(0.0, 10.0]` are scaled by
/// `10.0`; any already-100-scaled input is clamped to `[0.0, 100.0]`.
pub fn normalize_rating(raw: f32) -> Option<f32> {
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    let scaled = if raw <= 10.0 { raw * 10.0 } else { raw };
    Some(scaled.clamp(0.0, 100.0))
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

pub(crate) fn child_text<'a>(node: Node<'a, 'a>, tag: &str) -> Option<&'a str> {
    node.children()
        .find(|n| n.is_element() && n.tag_name().name() == tag)
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(crate) fn xml_lang<'a>(node: Node<'a, 'a>) -> Option<&'a str> {
    node.attribute((XML_NAMESPACE, "lang"))
        .or_else(|| node.attribute("lang"))
}

pub(crate) fn is_truthy_attr(value: Option<&str>) -> bool {
    value
        .map(str::trim)
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
}

pub(crate) fn parse_anidb_date(raw: &str) -> (Option<u32>, Option<Timestamp>) {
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

pub(crate) fn derive_release_status(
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
