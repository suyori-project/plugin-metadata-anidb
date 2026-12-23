//! Integration and conformance tests for `suyori-plugin-metadata-anidb`.

use std::collections::HashMap;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use flate2::Compression;
use flate2::write::GzEncoder;
use http::{Request, Response, StatusCode, Uri};
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::connectrpc::client::{ClientConfig, ServiceTransport};
use suyori_contracts::connectrpc::{ConnectRpcService, ErrorCode, Protocol};
use suyori_contracts::suyori::common::v1::{
    AnimeFormat, EpisodeKind, ExternalId, HealthState, MediaDomain, PageRequest, RelationType,
    ReleaseStatus,
};
use suyori_contracts::suyori::plugin::v1::{
    BatchGetMediaMetadataRequest, GetEpisodesMetadataRequest, GetMediaMetadataRequest,
    GetMetadataCapabilitiesRequest, GetRateLimitStatusRequest, HealthCheckRequest,
    MetadataPluginServiceClient, PluginServiceClient, SearchMediaMetadataRequest,
};
use suyori_plugin_metadata_anidb::{AniDbConfig, build_axum_router, build_router};
use suyori_plugin_sdk::bind_axum;
use suyori_plugin_sdk::conformance::{assert_plugin_conformance, assert_plugin_conformance_tcp};
use tokio::net::TcpListener;

const SAMPLE_ANIME_1001_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<anime id="1001" restricted="false">
  <type>TV Series</type>
  <episodecount>12</episodecount>
  <startdate>2023-04-07</startdate>
  <enddate>2023-06-23</enddate>
  <titles>
    <title xml:lang="x-jat" type="main">Hoshizora Monogatari</title>
    <title xml:lang="en" type="official">Starlight Chronicles</title>
    <title xml:lang="ja" type="official">星空物語</title>
    <title xml:lang="en" type="short">StarChron</title>
  </titles>
  <relatedanime>
    <anime id="900" type="Prequel">Hoshizora Zero</anime>
    <anime id="1002" type="Sequel">Hoshizora Monogatari: Second Season</anime>
    <anime id="1003" type="Side Story">Hoshizora Gaiden</anime>
    <anime id="1004" type="Spin-off">Hoshizora Chibi</anime>
    <anime id="1005" type="Parent Story">Hoshizora Anthology</anime>
    <anime id="1006" type="Summary">Hoshizora Recap</anime>
    <anime id="1007" type="Alternative Setting">Hoshizora Parallel</anime>
    <anime id="1008" type="Alternative Version">Hoshizora Director's Cut</anime>
  </relatedanime>
  <description>A journey across uncharted constellations.</description>
  <picture>1001.jpg</picture>
  <ratings>
    <permanent count="4200">8.65</permanent>
  </ratings>
  <tags>
    <tag id="1"><name>Sci-Fi</name></tag>
    <tag id="2" localspoiler="false" globalspoiler="false"><name>Adventure</name></tag>
    <tag id="3" localspoiler="true"><name>Local Plot Twist</name></tag>
    <tag id="4" globalspoiler="true"><name>Global Ending Reveal</name></tag>
  </tags>
  <creators>
    <name id="10" type="Animation Work">Studio Polaris</name>
    <name id="11" type="Direction">Director Name</name>
  </creators>
  <episodes>
    <episode id="50001">
      <epno type="1">1</epno>
      <length>24</length>
      <airdate>2023-04-07</airdate>
      <title xml:lang="en">Departure</title>
      <title xml:lang="x-jat">Tabidachi</title>
      <title xml:lang="ja">旅立ち</title>
      <summary>The crew launches into orbit.</summary>
    </episode>
    <episode id="50002">
      <epno type="1">12</epno>
      <length>25</length>
      <airdate>2023-06-23</airdate>
      <title xml:lang="en">Horizon</title>
    </episode>
    <episode id="50010">
      <epno type="2">S1</epno>
      <length>12</length>
      <airdate>2023-07-01</airdate>
      <title xml:lang="en">Bonus Epilogue</title>
    </episode>
    <episode id="50020">
      <epno type="3">C1</epno>
      <length>2</length>
      <title xml:lang="en">Opening 1</title>
    </episode>
    <episode id="50030">
      <epno type="4">T1</epno>
      <length>1</length>
      <title xml:lang="en">Teaser PV</title>
    </episode>
    <episode id="50040">
      <epno type="5">P2</epno>
      <length>3</length>
      <title xml:lang="en">Mini Parody 2</title>
    </episode>
    <episode id="50050">
      <epno type="6">O1</epno>
      <length>5</length>
      <title xml:lang="en">Staff Interview</title>
    </episode>
  </episodes>
</anime>
"#;

const SAMPLE_ANIME_1002_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<anime id="1002" restricted="false">
  <type>Movie</type>
  <episodecount>1</episodecount>
  <startdate>2024-09-15</startdate>
  <enddate>2024-09-15</enddate>
  <titles>
    <title xml:lang="x-jat" type="main">Hoshizora Monogatari: Movie</title>
    <title xml:lang="en" type="official">Starlight Chronicles: The Movie</title>
  </titles>
</anime>
"#;

const SAMPLE_TITLE_DUMP_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<animetitles>
  <anime aid="1001">
    <title type="main" xml:lang="x-jat">Hoshizora Monogatari</title>
    <title type="official" xml:lang="en">Starlight Chronicles</title>
    <title type="official" xml:lang="ja">星空物語</title>
  </anime>
  <anime aid="1002">
    <title type="main" xml:lang="x-jat">Hoshizora Monogatari: Movie</title>
    <title type="official" xml:lang="en">Starlight Chronicles: The Movie</title>
  </anime>
  <anime aid="2005">
    <title type="main" xml:lang="x-jat">Aoi Kaze</title>
    <title type="official" xml:lang="en">Blue Wind</title>
  </anime>
</animetitles>
"#;

struct MockAniDbServer {
    addr: SocketAddr,
    hits: Arc<AtomicUsize>,
    _task: tokio::task::JoinHandle<()>,
}

impl MockAniDbServer {
    async fn start(responses: HashMap<String, String>) -> Self {
        Self::start_with_options(responses, HashMap::new(), Duration::ZERO).await
    }

    async fn start_with_options(
        responses: HashMap<String, String>,
        status_overrides: HashMap<String, StatusCode>,
        delay: Duration,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback mock AniDB");
        let addr = listener.local_addr().expect("mock local_addr");
        let hits = Arc::new(AtomicUsize::new(0));
        let responses = Arc::new(responses);
        let status_overrides = Arc::new(status_overrides);
        let hits_clone = Arc::clone(&hits);

        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let responses = Arc::clone(&responses);
                let status_overrides = Arc::clone(&status_overrides);
                let hits = Arc::clone(&hits_clone);
                tokio::spawn(async move {
                    let service = service_fn(move |req: Request<Incoming>| {
                        let responses = Arc::clone(&responses);
                        let status_overrides = Arc::clone(&status_overrides);
                        let hits = Arc::clone(&hits);
                        async move {
                            hits.fetch_add(1, Ordering::SeqCst);
                            if !delay.is_zero() {
                                tokio::time::sleep(delay).await;
                            }
                            let query = req.uri().query().unwrap_or_default();
                            let params: HashMap<String, String> =
                                url::form_urlencoded::parse(query.as_bytes())
                                    .into_owned()
                                    .collect();

                            let valid_query = params.get("request").map(String::as_str)
                                == Some("anime")
                                && params.get("protover").map(String::as_str) == Some("1")
                                && params.contains_key("client")
                                && params.contains_key("clientver");

                            let (status, body) = if !valid_query {
                                (
                                    StatusCode::OK,
                                    "<error code=\"300\">Invalid query parameters</error>"
                                        .to_owned(),
                                )
                            } else if let Some(aid) = params.get("aid") {
                                let status =
                                    status_overrides.get(aid).copied().unwrap_or(StatusCode::OK);
                                let body = responses
                                    .get(aid)
                                    .cloned()
                                    .unwrap_or_else(|| "<error>Anime not found</error>".to_owned());
                                (status, body)
                            } else {
                                (StatusCode::OK, "<error>Missing aid</error>".to_owned())
                            };

                            Ok::<_, hyper::Error>(
                                Response::builder()
                                    .status(status)
                                    .header("content-type", "application/xml; charset=utf-8")
                                    .body(Full::new(Bytes::from(body)))
                                    .expect("valid HTTP response"),
                            )
                        }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });

        Self {
            addr,
            hits,
            _task: task,
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}/httpapi", self.addr)
    }
}

fn client_config() -> ClientConfig {
    let uri: Uri = "http://localhost".parse().expect("valid synthetic URI");
    ClientConfig::new(uri).with_protocol(Protocol::Connect)
}

fn anidb_ext_id(aid: &str) -> ExternalId {
    ExternalId {
        provider: "anidb".to_owned(),
        domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
        value: aid.to_owned(),
        confidence: 1.0,
        source_plugin_id: String::new(),
        ..Default::default()
    }
}

#[tokio::test]
async fn base_plugin_conformance_passes() {
    let router = build_router(AniDbConfig::default());
    assert_plugin_conformance(router)
        .await
        .expect("plugin-metadata-anidb must satisfy base conformance");
}

#[tokio::test]
async fn mock_anidb_metadata_episodes_relations_and_caching() {
    let mut responses = HashMap::new();
    responses.insert("1001".to_owned(), SAMPLE_ANIME_1001_XML.to_owned());
    responses.insert("1002".to_owned(), SAMPLE_ANIME_1002_XML.to_owned());
    responses.insert(
        "9999".to_owned(),
        "<error code=\"500\">Banned</error>".to_owned(),
    );
    let mock = MockAniDbServer::start(responses).await;

    let config = AniDbConfig {
        base_url: mock.base_url(),
        min_request_interval: Duration::ZERO,
        ..AniDbConfig::default()
    };

    let router = build_router(config);
    let transport = ServiceTransport::new(ConnectRpcService::new(router));
    let client = MetadataPluginServiceClient::new(transport, client_config());

    // 1. Capabilities
    let caps = client
        .get_metadata_capabilities(GetMetadataCapabilitiesRequest::default())
        .await
        .expect("GetMetadataCapabilities")
        .into_view()
        .to_owned_message()
        .capabilities
        .into_option()
        .expect("capabilities present");
    assert_eq!(
        caps.supported_domains,
        vec![EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME)]
    );
    assert_eq!(caps.supported_id_providers, vec!["anidb"]);
    assert_eq!(caps.native_id_provider, "anidb");
    assert!(caps.supports_episodes);
    assert!(caps.supports_relations);
    assert!(caps.supports_artwork);
    assert!(!caps.supports_search);

    // 2. GetMediaMetadata (preferred language ordering: en first)
    let meta = client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("1001")),
            preferred_languages: vec!["en".to_owned()],
            ..Default::default()
        })
        .await
        .expect("GetMediaMetadata")
        .into_view()
        .to_owned_message()
        .metadata
        .into_option()
        .expect("metadata present");

    assert_eq!(
        meta.domain,
        EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME)
    );
    assert_eq!(
        meta.anime_format,
        EnumValue::from(AnimeFormat::ANIME_FORMAT_TV)
    );
    assert_eq!(
        meta.release_status,
        EnumValue::from(ReleaseStatus::RELEASE_STATUS_FINISHED)
    );
    assert_eq!(meta.release_year, Some(2023));
    assert_eq!(meta.total_episodes, Some(12));
    assert_eq!(meta.runtime_seconds, Some(24 * 60));
    assert_eq!(meta.studios, vec!["Studio Polaris"]);
    assert_eq!(meta.tags, vec!["Sci-Fi", "Adventure"]);
    assert_eq!(meta.community_score, Some(86.5));
    assert!(!meta.is_adult);
    assert_eq!(meta.artwork.len(), 1);
    assert!(meta.artwork[0].url.ends_with("/1001.jpg"));

    // Localized titles: en promoted first, x-jat mapped to ja-Latn, ja preserved.
    assert_eq!(meta.titles[0].language, "en");
    assert_eq!(meta.titles[0].value, "Starlight Chronicles");
    assert!(
        meta.titles
            .iter()
            .any(|t| t.language == "ja-Latn" && t.value == "Hoshizora Monogatari")
    );
    assert!(
        meta.titles
            .iter()
            .any(|t| t.language == "ja" && t.value == "星空物語")
    );

    // Directed relations: all 8 relation types mapped cleanly.
    let rel_map: HashMap<String, EnumValue<RelationType>> = meta
        .relations
        .iter()
        .filter_map(|r| {
            r.target_external_id
                .as_option()
                .map(|id| (id.value.clone(), r.relation_type))
        })
        .collect();
    assert_eq!(
        rel_map.get("900"),
        Some(&EnumValue::from(RelationType::RELATION_TYPE_PREQUEL))
    );
    assert_eq!(
        rel_map.get("1002"),
        Some(&EnumValue::from(RelationType::RELATION_TYPE_SEQUEL))
    );
    assert_eq!(
        rel_map.get("1003"),
        Some(&EnumValue::from(RelationType::RELATION_TYPE_SIDE_STORY))
    );
    assert_eq!(
        rel_map.get("1004"),
        Some(&EnumValue::from(RelationType::RELATION_TYPE_SPIN_OFF))
    );
    assert_eq!(
        rel_map.get("1005"),
        Some(&EnumValue::from(RelationType::RELATION_TYPE_PARENT))
    );
    assert_eq!(
        rel_map.get("1006"),
        Some(&EnumValue::from(RelationType::RELATION_TYPE_SUMMARY))
    );
    assert_eq!(
        rel_map.get("1007"),
        Some(&EnumValue::from(RelationType::RELATION_TYPE_ALTERNATIVE))
    );
    assert_eq!(
        rel_map.get("1008"),
        Some(&EnumValue::from(RelationType::RELATION_TYPE_ALTERNATIVE))
    );

    // 3. GetEpisodesMetadata reuses cached XML (zero extra upstream HTTP requests!)
    assert_eq!(mock.hits.load(Ordering::SeqCst), 1);
    let episodes = client
        .get_episodes_metadata(GetEpisodesMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("1001")),
            preferred_languages: vec!["ja-Latn".to_owned()],
            ..Default::default()
        })
        .await
        .expect("GetEpisodesMetadata")
        .into_view()
        .to_owned_message()
        .episodes;
    assert_eq!(
        mock.hits.load(Ordering::SeqCst),
        1,
        "GetEpisodesMetadata must reuse cached AniDB XML"
    );
    assert_eq!(episodes.len(), 7);

    let summary: Vec<(EnumValue<EpisodeKind>, Option<u32>, Option<u32>)> = episodes
        .iter()
        .map(|ep| {
            let r = ep.episode_ref.as_option().expect("episode_ref");
            (r.kind, r.episode_number, r.absolute_number)
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                EnumValue::from(EpisodeKind::EPISODE_KIND_REGULAR),
                Some(1),
                Some(1)
            ),
            (
                EnumValue::from(EpisodeKind::EPISODE_KIND_REGULAR),
                Some(12),
                Some(12)
            ),
            (
                EnumValue::from(EpisodeKind::EPISODE_KIND_SPECIAL),
                Some(1),
                None
            ),
            (
                EnumValue::from(EpisodeKind::EPISODE_KIND_CREDIT),
                Some(1),
                None
            ),
            (
                EnumValue::from(EpisodeKind::EPISODE_KIND_TRAILER),
                Some(1),
                None
            ),
            (
                EnumValue::from(EpisodeKind::EPISODE_KIND_PARODY),
                Some(2),
                None
            ),
            (
                EnumValue::from(EpisodeKind::EPISODE_KIND_OTHER),
                Some(1),
                None
            ),
        ]
    );
    // Preferred language ja-Latn sorted first on episode 1.
    assert_eq!(episodes[0].titles[0].language, "ja-Latn");
    assert_eq!(episodes[0].titles[0].value, "Tabidachi");
    assert_eq!(episodes[0].runtime_seconds, Some(24 * 60));
    assert!(
        episodes[0]
            .episode_ref
            .as_option()
            .expect("ep0 ref")
            .external_ids
            .iter()
            .any(|e| e.provider == "anidb_episode"
                && e.value == "50001"
                && e.globally_unique_episode_id)
    );

    // 4. BatchGetMediaMetadata returns found items and skips NotFound gracefully.
    let batch = client
        .batch_get_media_metadata(BatchGetMediaMetadataRequest {
            external_ids: vec![
                anidb_ext_id("1001"),
                anidb_ext_id("40404"),
                anidb_ext_id("1002"),
            ],
            preferred_languages: vec![],
            ..Default::default()
        })
        .await
        .expect("BatchGetMediaMetadata")
        .into_view()
        .to_owned_message()
        .items;
    assert_eq!(batch.len(), 2);
    assert_eq!(
        batch[1].anime_format,
        EnumValue::from(AnimeFormat::ANIME_FORMAT_MOVIE)
    );

    // 5. Upstream `<error code="500">Banned</error>` maps to ResourceExhausted.
    let err = client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("9999")),
            ..Default::default()
        })
        .await
        .expect_err("banned error should fail");
    assert_eq!(err.code, ErrorCode::ResourceExhausted);

    // 6. Strict domain enforcement rejects non-Anime domains.
    let domain_err = client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(ExternalId {
                provider: "anidb".to_owned(),
                domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
                value: "1001".to_owned(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .expect_err("SHOW domain should be rejected");
    assert_eq!(domain_err.code, ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn rate_limit_status_reflects_polite_window() {
    let mut responses = HashMap::new();
    responses.insert("1002".to_owned(), SAMPLE_ANIME_1002_XML.to_owned());
    let mock = MockAniDbServer::start(responses).await;

    let config = AniDbConfig {
        base_url: mock.base_url(),
        min_request_interval: Duration::from_secs(2),
        ..AniDbConfig::default()
    };

    let router = build_router(config);
    let svc = ConnectRpcService::new(router);
    let plugin_client =
        PluginServiceClient::new(ServiceTransport::new(svc.clone()), client_config());
    let meta_client = MetadataPluginServiceClient::new(ServiceTransport::new(svc), client_config());

    let before = plugin_client
        .get_rate_limit_status(GetRateLimitStatusRequest::default())
        .await
        .expect("GetRateLimitStatus before")
        .into_view()
        .to_owned_message();
    assert_eq!(before.buckets.len(), 1);
    assert_eq!(before.buckets[0].bucket_name, "anidb_http_api");
    assert_eq!(before.buckets[0].limit, 1);
    assert_eq!(before.buckets[0].remaining, 1);

    meta_client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("1002")),
            ..Default::default()
        })
        .await
        .expect("fetch 1002");

    let after = plugin_client
        .get_rate_limit_status(GetRateLimitStatusRequest::default())
        .await
        .expect("GetRateLimitStatus after")
        .into_view()
        .to_owned_message();
    assert_eq!(after.buckets.len(), 1);
    assert_eq!(after.buckets[0].remaining, 0);
    assert!(after.buckets[0].reset_at.is_set());
}

#[tokio::test]
async fn search_media_metadata_uses_local_gzipped_title_dump() {
    let tmp_dir =
        std::env::temp_dir().join(format!("suyori-anidb-test-{}-{}", std::process::id(), 1));
    std::fs::create_dir_all(&tmp_dir).expect("mkdir");
    let gz_path = tmp_dir.join("anime-titles.xml.gz");
    {
        let file = std::fs::File::create(&gz_path).expect("create gz");
        let mut encoder = GzEncoder::new(file, Compression::default());
        encoder
            .write_all(SAMPLE_TITLE_DUMP_XML.as_bytes())
            .expect("write gz");
        encoder.finish().expect("finish gz");
    }

    let config = AniDbConfig {
        title_dump_file: Some(gz_path),
        ..AniDbConfig::default()
    };
    let router = build_router(config);
    let client = MetadataPluginServiceClient::new(
        ServiceTransport::new(ConnectRpcService::new(router)),
        client_config(),
    );

    let caps = client
        .get_metadata_capabilities(GetMetadataCapabilitiesRequest::default())
        .await
        .expect("caps")
        .into_view()
        .to_owned_message()
        .capabilities
        .into_option()
        .expect("capabilities");
    assert!(caps.supports_search);

    // Page 1 (size 1)
    let page1 = client
        .search_media_metadata(SearchMediaMetadataRequest {
            domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            query: "starlight".to_owned(),
            page: MessageField::some(PageRequest {
                page_size: 1,
                page_token: String::new(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .expect("search page 1")
        .into_view()
        .to_owned_message();
    assert_eq!(page1.items.len(), 1);
    assert_eq!(page1.items[0].external_ids[0].value, "1001");
    let page_meta = page1.page.into_option().expect("page response");
    assert_eq!(page_meta.total_size, Some(2));
    assert_eq!(page_meta.next_page_token, "1");

    // Page 2
    let page2 = client
        .search_media_metadata(SearchMediaMetadataRequest {
            domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            query: "starlight".to_owned(),
            page: MessageField::some(PageRequest {
                page_size: 1,
                page_token: page_meta.next_page_token,
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .expect("search page 2")
        .into_view()
        .to_owned_message();
    assert_eq!(page2.items.len(), 1);
    assert_eq!(page2.items[0].external_ids[0].value, "1002");
    assert!(
        page2
            .page
            .into_option()
            .expect("page2 meta")
            .next_page_token
            .is_empty()
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn anime_format_mappings_cover_all_anidb_types() {
    use suyori_plugin_metadata_anidb::xml::{map_anime_format, parse_episode_number};

    assert_eq!(map_anime_format("TV Series"), AnimeFormat::ANIME_FORMAT_TV);
    assert_eq!(map_anime_format("Movie"), AnimeFormat::ANIME_FORMAT_MOVIE);
    assert_eq!(map_anime_format("OVA"), AnimeFormat::ANIME_FORMAT_OVA);
    assert_eq!(map_anime_format("Web"), AnimeFormat::ANIME_FORMAT_ONA);
    assert_eq!(
        map_anime_format("TV Special"),
        AnimeFormat::ANIME_FORMAT_SPECIAL
    );
    assert_eq!(
        map_anime_format("Music Video"),
        AnimeFormat::ANIME_FORMAT_MUSIC
    );

    assert_eq!(parse_episode_number("1"), Some(1));
    assert_eq!(parse_episode_number("01"), Some(1));
    assert_eq!(parse_episode_number("S1"), Some(1));
    assert_eq!(parse_episode_number("C1"), Some(1));
    assert_eq!(parse_episode_number("T2"), Some(2));
    assert_eq!(parse_episode_number("P3"), Some(3));
    assert_eq!(parse_episode_number("O1"), Some(1));
    assert_eq!(parse_episode_number("1-2"), Some(1));
}

#[test]
fn config_debug_redacts_client_name() {
    let cfg = AniDbConfig {
        client_name: "supersecretclient".to_owned(),
        ..AniDbConfig::default()
    };
    let rendered = format!("{cfg:?}");
    assert!(!rendered.contains("supersecretclient"));
    assert!(rendered.contains("[REDACTED]"));
}

#[tokio::test]
async fn axum_router_serves_healthz_and_conformance() {
    let router = build_axum_router(AniDbConfig::default());
    let bound = bind_axum("127.0.0.1:0".parse().expect("addr"), router)
        .await
        .expect("bind axum");
    let addr = bound.local_addr();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let _ = bound
            .serve_until(async move {
                let _ = rx.await;
            })
            .await;
    });

    assert_plugin_conformance_tcp(addr)
        .await
        .expect("axum TCP conformance");

    let healthz = reqwest::get(format!("http://{addr}/healthz"))
        .await
        .expect("GET /healthz");
    assert_eq!(healthz.status(), StatusCode::OK);
    let body = healthz.text().await.expect("healthz body");
    assert!(body.contains("\"state\":\"healthy\""));

    let _ = tx.send(());
    let _ = server.await;
}

#[tokio::test]
async fn single_flight_coalesces_five_concurrent_requests_into_one_http_call() {
    let mut responses = HashMap::new();
    responses.insert("1001".to_owned(), SAMPLE_ANIME_1001_XML.to_owned());
    let mock =
        MockAniDbServer::start_with_options(responses, HashMap::new(), Duration::from_millis(80))
            .await;

    let config = AniDbConfig {
        base_url: mock.base_url(),
        min_request_interval: Duration::ZERO,
        ..AniDbConfig::default()
    };
    let svc = ConnectRpcService::new(build_router(config));

    let mut handles = Vec::with_capacity(5);
    for _ in 0..5 {
        let client =
            MetadataPluginServiceClient::new(ServiceTransport::new(svc.clone()), client_config());
        handles.push(tokio::spawn(async move {
            client
                .get_media_metadata(GetMediaMetadataRequest {
                    external_id: MessageField::some(anidb_ext_id("1001")),
                    ..Default::default()
                })
                .await
                .expect("concurrent GetMediaMetadata")
                .into_view()
                .to_owned_message()
                .metadata
                .into_option()
                .expect("metadata present")
        }));
    }

    for handle in handles {
        let meta = handle.await.expect("join concurrent caller");
        assert_eq!(meta.external_ids[0].value, "1001");
        assert_eq!(meta.tags, vec!["Sci-Fi", "Adventure"]);
    }

    assert_eq!(
        mock.hits.load(Ordering::SeqCst),
        1,
        "5 concurrent requests for the same aid must issue exactly one upstream HTTP call"
    );
}

#[tokio::test]
async fn disk_cache_persists_across_new_plugin_instances_without_hitting_http() {
    static DIR_COUNTER: AtomicUsize = AtomicUsize::new(100);
    let dir_id = DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
    let cache_dir = std::env::temp_dir().join(format!(
        "suyori-anidb-cache-{}-{dir_id}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&cache_dir);

    let mut responses = HashMap::new();
    responses.insert("1001".to_owned(), SAMPLE_ANIME_1001_XML.to_owned());
    let mock = MockAniDbServer::start(responses).await;

    // First plugin instance populates persistent disk cache.
    let cfg1 = AniDbConfig {
        base_url: mock.base_url(),
        min_request_interval: Duration::ZERO,
        cache_dir: Some(cache_dir.clone()),
        ..AniDbConfig::default()
    };
    let client1 = MetadataPluginServiceClient::new(
        ServiceTransport::new(ConnectRpcService::new(build_router(cfg1))),
        client_config(),
    );
    let meta1 = client1
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("1001")),
            ..Default::default()
        })
        .await
        .expect("first fetch")
        .into_view()
        .to_owned_message()
        .metadata
        .into_option()
        .expect("meta1");
    assert_eq!(meta1.external_ids[0].value, "1001");
    assert_eq!(mock.hits.load(Ordering::SeqCst), 1);
    assert!(cache_dir.join("anime-1001.xml").is_file());

    // Brand-new plugin instance reads from disk cache with zero upstream HTTP calls.
    let cfg2 = AniDbConfig {
        base_url: mock.base_url(),
        min_request_interval: Duration::ZERO,
        cache_dir: Some(cache_dir.clone()),
        ..AniDbConfig::default()
    };
    let client2 = MetadataPluginServiceClient::new(
        ServiceTransport::new(ConnectRpcService::new(build_router(cfg2))),
        client_config(),
    );
    let meta2 = client2
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("1001")),
            ..Default::default()
        })
        .await
        .expect("disk-cached fetch")
        .into_view()
        .to_owned_message()
        .metadata
        .into_option()
        .expect("meta2");
    assert_eq!(meta2.external_ids[0].value, "1001");
    assert_eq!(meta2.community_score, Some(86.5));
    assert_eq!(
        mock.hits.load(Ordering::SeqCst),
        1,
        "new plugin instance must reuse fresh disk cache without hitting HTTP"
    );

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[tokio::test]
async fn ban_error_trips_circuit_breaker_and_fails_fast_without_hitting_http() {
    let mut responses = HashMap::new();
    responses.insert("1001".to_owned(), SAMPLE_ANIME_1001_XML.to_owned());
    responses.insert("1002".to_owned(), SAMPLE_ANIME_1002_XML.to_owned());
    responses.insert(
        "9999".to_owned(),
        "<error code=\"500\">Banned</error>".to_owned(),
    );
    let mock = MockAniDbServer::start(responses).await;

    let config = AniDbConfig {
        base_url: mock.base_url(),
        min_request_interval: Duration::ZERO,
        ban_cooldown: Duration::from_secs(600),
        ..AniDbConfig::default()
    };
    let svc = ConnectRpcService::new(build_router(config));
    let plugin_client =
        PluginServiceClient::new(ServiceTransport::new(svc.clone()), client_config());
    let meta_client = MetadataPluginServiceClient::new(ServiceTransport::new(svc), client_config());

    // Pre-cache 1001 before ban.
    meta_client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("1001")),
            ..Default::default()
        })
        .await
        .expect("pre-cache 1001");
    assert_eq!(mock.hits.load(Ordering::SeqCst), 1);

    // Trigger `<error code="500">Banned</error>` -> trips circuit breaker.
    let err = meta_client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("9999")),
            ..Default::default()
        })
        .await
        .expect_err("500 ban must fail");
    assert_eq!(err.code, ErrorCode::ResourceExhausted);
    assert_eq!(mock.hits.load(Ordering::SeqCst), 2);

    // Subsequent uncached aid must fail fast WITHOUT hitting upstream HTTP!
    let blocked = meta_client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("1002")),
            ..Default::default()
        })
        .await
        .expect_err("ban circuit breaker must block uncached upstream fetches");
    assert_eq!(blocked.code, ErrorCode::ResourceExhausted);
    assert_eq!(
        mock.hits.load(Ordering::SeqCst),
        2,
        "ban circuit breaker must not hit upstream HTTP during cooldown"
    );

    // HealthCheck reports DEGRADED with ban_active=true.
    let health = plugin_client
        .health_check(HealthCheckRequest::default())
        .await
        .expect("HealthCheck during ban")
        .into_view()
        .to_owned_message();
    assert_eq!(
        health.state,
        EnumValue::from(HealthState::HEALTH_STATE_DEGRADED)
    );
    assert_eq!(
        health.details.get("ban_active").map(String::as_str),
        Some("true")
    );

    // GetRateLimitStatus reports remaining=0 during ban cooldown.
    let limits = plugin_client
        .get_rate_limit_status(GetRateLimitStatusRequest::default())
        .await
        .expect("GetRateLimitStatus during ban")
        .into_view()
        .to_owned_message();
    assert_eq!(limits.buckets.len(), 1);
    assert_eq!(limits.buckets[0].remaining, 0);

    // Already-cached anime 1001 is still served from cache without touching upstream.
    let cached = meta_client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("1001")),
            ..Default::default()
        })
        .await
        .expect("cached 1001 should still serve during ban");
    assert_eq!(
        cached
            .into_view()
            .to_owned_message()
            .metadata
            .into_option()
            .expect("cached meta")
            .external_ids[0]
            .value,
        "1001"
    );
    assert_eq!(mock.hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn http_503_also_trips_ban_circuit_breaker() {
    let mut statuses = HashMap::new();
    statuses.insert("5030".to_owned(), StatusCode::SERVICE_UNAVAILABLE);
    let mut responses = HashMap::new();
    responses.insert("1002".to_owned(), SAMPLE_ANIME_1002_XML.to_owned());
    let mock = MockAniDbServer::start_with_options(responses, statuses, Duration::ZERO).await;

    let config = AniDbConfig {
        base_url: mock.base_url(),
        min_request_interval: Duration::ZERO,
        ban_cooldown: Duration::from_secs(300),
        ..AniDbConfig::default()
    };
    let meta_client = MetadataPluginServiceClient::new(
        ServiceTransport::new(ConnectRpcService::new(build_router(config))),
        client_config(),
    );

    let first = meta_client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("5030")),
            ..Default::default()
        })
        .await
        .expect_err("503 fails");
    assert_eq!(first.code, ErrorCode::Unavailable);
    assert_eq!(mock.hits.load(Ordering::SeqCst), 1);

    let second = meta_client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("1002")),
            ..Default::default()
        })
        .await
        .expect_err("subsequent call blocked by cooldown");
    assert_eq!(second.code, ErrorCode::ResourceExhausted);
    assert_eq!(mock.hits.load(Ordering::SeqCst), 1);
}

#[test]
fn spoiler_filtering_and_rating_normalization() {
    use suyori_plugin_metadata_anidb::xml::{
        AnimeParseOptions, normalize_rating, parse_anime_xml, parse_anime_xml_with_options,
    };

    let default_parsed = parse_anime_xml(
        SAMPLE_ANIME_1001_XML,
        "https://cdn.anidb.net/images/main",
        "metadata_anidb",
    )
    .expect("parse default");
    assert_eq!(default_parsed.metadata.tags, vec!["Sci-Fi", "Adventure"]);
    assert_eq!(default_parsed.metadata.community_score, Some(86.5));

    let with_spoilers = parse_anime_xml_with_options(
        SAMPLE_ANIME_1001_XML,
        "https://cdn.anidb.net/images/main",
        "metadata_anidb",
        AnimeParseOptions {
            include_spoiler_tags: true,
        },
    )
    .expect("parse with spoilers");
    assert_eq!(
        with_spoilers.metadata.tags,
        vec![
            "Sci-Fi",
            "Adventure",
            "Local Plot Twist",
            "Global Ending Reveal"
        ]
    );

    assert_eq!(normalize_rating(8.65), Some(86.5));
    assert_eq!(normalize_rating(10.0), Some(100.0));
    assert_eq!(normalize_rating(0.0), None);
    assert_eq!(normalize_rating(-1.0), None);
    assert_eq!(normalize_rating(f32::NAN), None);
}

#[tokio::test]
async fn memory_cache_enforces_max_entries_bound() {
    let mut responses = HashMap::new();
    responses.insert("1001".to_owned(), SAMPLE_ANIME_1001_XML.to_owned());
    responses.insert("1002".to_owned(), SAMPLE_ANIME_1002_XML.to_owned());
    responses.insert(
        "1003".to_owned(),
        SAMPLE_ANIME_1002_XML.replace("id=\"1002\"", "id=\"1003\""),
    );
    let mock = MockAniDbServer::start(responses).await;

    let config = AniDbConfig {
        base_url: mock.base_url(),
        min_request_interval: Duration::ZERO,
        max_cache_entries: 2,
        ..AniDbConfig::default()
    };
    let svc = ConnectRpcService::new(build_router(config));
    let plugin_client =
        PluginServiceClient::new(ServiceTransport::new(svc.clone()), client_config());
    let meta_client = MetadataPluginServiceClient::new(ServiceTransport::new(svc), client_config());

    for aid in ["1001", "1002", "1003"] {
        meta_client
            .get_media_metadata(GetMediaMetadataRequest {
                external_id: MessageField::some(anidb_ext_id(aid)),
                ..Default::default()
            })
            .await
            .expect("fetch aid");
    }

    let health = plugin_client
        .health_check(HealthCheckRequest::default())
        .await
        .expect("HealthCheck")
        .into_view()
        .to_owned_message();
    assert_eq!(
        health.details.get("cached_entries").map(String::as_str),
        Some("2")
    );
}

#[test]
fn episode_and_anime_external_ids_strip_leading_zeros_and_mark_global_scope() {
    use suyori_plugin_metadata_anidb::xml::{normalize_numeric_id, parse_anime_xml};

    assert_eq!(normalize_numeric_id("0050001").as_deref(), Some("50001"));
    assert_eq!(normalize_numeric_id("000"), None);
    assert_eq!(normalize_numeric_id("abc"), None);

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<anime id="01001" restricted="false">
  <type>TV Series</type>
  <relatedanime>
    <anime id="00900" type="Prequel">Zero</anime>
  </relatedanime>
  <episodes>
    <episode id="0050001">
      <epno type="1">01</epno>
      <title xml:lang="en">First</title>
    </episode>
  </episodes>
</anime>"#;

    let parsed = parse_anime_xml(xml, "https://cdn.anidb.net/images/main", "metadata_anidb")
        .expect("parse leading-zero xml");
    assert_eq!(parsed.metadata.external_ids[0].value, "1001");
    assert_eq!(
        parsed.metadata.relations[0]
            .target_external_id
            .as_option()
            .expect("target")
            .value,
        "900"
    );
    let ep_ext = &parsed.episodes[0]
        .episode_ref
        .as_option()
        .expect("ep ref")
        .external_ids[0];
    assert_eq!(ep_ext.provider, "anidb_episode");
    assert_eq!(ep_ext.value, "50001");
    assert!(ep_ext.globally_unique_episode_id);
}

#[tokio::test]
async fn negative_cache_deduplicates_missing_anime_lookups() {
    let mock = MockAniDbServer::start(HashMap::new()).await;
    let config = AniDbConfig {
        base_url: mock.base_url(),
        min_request_interval: Duration::ZERO,
        negative_cache_ttl: Duration::from_secs(60),
        ..AniDbConfig::default()
    };
    let client = MetadataPluginServiceClient::new(
        ServiceTransport::new(ConnectRpcService::new(build_router(config))),
        client_config(),
    );

    for _ in 0..2 {
        let err = client
            .get_media_metadata(GetMediaMetadataRequest {
                external_id: MessageField::some(anidb_ext_id("404404")),
                ..Default::default()
            })
            .await
            .expect_err("missing aid returns NotFound");
        assert_eq!(err.code, ErrorCode::NotFound);
    }
    assert_eq!(
        mock.hits.load(Ordering::SeqCst),
        1,
        "negative cache must prevent repeated upstream calls for missing aid"
    );
}

#[tokio::test]
async fn stale_memory_cache_serves_during_upstream_outage_and_batch_degrades_gracefully() {
    let mut responses = HashMap::new();
    responses.insert("1001".to_owned(), SAMPLE_ANIME_1001_XML.to_owned());
    let statuses = HashMap::from([("5030".to_owned(), StatusCode::SERVICE_UNAVAILABLE)]);
    let mock = MockAniDbServer::start_with_options(responses, statuses, Duration::ZERO).await;

    let config = AniDbConfig {
        base_url: mock.base_url(),
        min_request_interval: Duration::ZERO,
        cache_ttl: Duration::from_millis(25),
        ban_cooldown: Duration::from_secs(60),
        ..AniDbConfig::default()
    };
    let svc = ConnectRpcService::new(build_router(config));
    let meta_client =
        MetadataPluginServiceClient::new(ServiceTransport::new(svc.clone()), client_config());
    let plugin_client = PluginServiceClient::new(ServiceTransport::new(svc), client_config());

    // Populate cache for 1001, then let TTL expire.
    meta_client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("1001")),
            ..Default::default()
        })
        .await
        .expect("populate cache");
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Trigger 503 outage on uncached aid -> trips cooldown.
    let err = meta_client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("5030")),
            ..Default::default()
        })
        .await
        .expect_err("503 fails");
    assert_eq!(err.code, ErrorCode::Unavailable);

    // Batch requesting stale 1001 + uncached 1002 returns stale 1001 instead of aborting!
    let batch = meta_client
        .batch_get_media_metadata(BatchGetMediaMetadataRequest {
            external_ids: vec![anidb_ext_id("1001"), anidb_ext_id("1002")],
            ..Default::default()
        })
        .await
        .expect("batch serves stale entry during outage")
        .into_view()
        .to_owned_message()
        .items;
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].external_ids[0].value, "1001");

    let health = plugin_client
        .health_check(HealthCheckRequest::default())
        .await
        .expect("health")
        .into_view()
        .to_owned_message();
    assert_eq!(
        health
            .details
            .get("stale_fallback_hits")
            .map(String::as_str),
        Some("1")
    );
}

#[tokio::test]
async fn client_registration_error_surfaces_unhealthy_and_failed_precondition() {
    let mut responses = HashMap::new();
    responses.insert(
        "1001".to_owned(),
        "<error code=\"303\">Invalid client</error>".to_owned(),
    );
    let mock = MockAniDbServer::start(responses).await;

    let config = AniDbConfig {
        base_url: mock.base_url(),
        min_request_interval: Duration::ZERO,
        ..AniDbConfig::default()
    };
    let svc = ConnectRpcService::new(build_router(config));
    let meta_client =
        MetadataPluginServiceClient::new(ServiceTransport::new(svc.clone()), client_config());
    let plugin_client = PluginServiceClient::new(ServiceTransport::new(svc), client_config());

    let err = meta_client
        .get_media_metadata(GetMediaMetadataRequest {
            external_id: MessageField::some(anidb_ext_id("1001")),
            ..Default::default()
        })
        .await
        .expect_err("303 invalid client must fail");
    assert_eq!(err.code, ErrorCode::FailedPrecondition);

    let health = plugin_client
        .health_check(HealthCheckRequest::default())
        .await
        .expect("health")
        .into_view()
        .to_owned_message();
    assert_eq!(
        health.state,
        EnumValue::from(HealthState::HEALTH_STATE_UNHEALTHY)
    );
    assert!(health.details.contains_key("client_registration_error"));
}
