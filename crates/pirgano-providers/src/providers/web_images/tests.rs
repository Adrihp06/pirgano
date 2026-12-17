use super::*;
use crate::providers::RawHit;
use reqwest::Client;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::time::Instant as TokioInstant;

#[allow(dead_code)]
#[path = "../../../../pirgano/tests/common/server.rs"]
mod test_server;

use test_server::{HttpResponse, TestServer};

struct FakeClock(Arc<AtomicI64>);

impl Clock for FakeClock {
    fn now_secs(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}

fn clock_at(secs: i64) -> (Arc<dyn Clock>, Arc<AtomicI64>) {
    let now = Arc::new(AtomicI64::new(secs));
    (Arc::new(FakeClock(now.clone())), now)
}

struct MapDownloader {
    images: Mutex<HashMap<String, Vec<u8>>>,
    calls: AtomicUsize,
}

impl MapDownloader {
    fn new(images: HashMap<String, Vec<u8>>) -> Arc<Self> {
        Arc::new(Self {
            images: Mutex::new(images),
            calls: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

#[async_trait]
impl ImageDownloader for MapDownloader {
    async fn download(&self, url: &Url) -> Result<Vec<u8>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.images
            .lock()
            .unwrap()
            .get(url.as_str())
            .cloned()
            .ok_or_else(|| PirganoError::Http("missing test image".into()))
    }
}

fn empty_downloader() -> Arc<dyn ImageDownloader> {
    MapDownloader::new(HashMap::new())
}

fn escape_attr(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn item(image_url: &str, page_url: &str, title: &str, desc: &str) -> String {
    let payload = json!({
        "murl": image_url,
        "purl": page_url,
        "t": title,
        "desc": desc,
        "turl": "https://tse1.mm.bing.net/th?id=ignored"
    })
    .to_string();
    format!(
        "<a class=\"iusc\" m=\"{}\" href=\"#\"></a>",
        escape_attr(&payload)
    )
}

fn page(items: &[String]) -> String {
    format!("<div>{}</div>", items.join(""))
}

fn jpeg_bytes(width: u32, height: u32) -> Vec<u8> {
    let w = (width as u16).to_be_bytes();
    let h = (height as u16).to_be_bytes();
    vec![
        0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, h[0], h[1], w[0], w[1], 0x01, 0x01, 0x11, 0x00,
        0xFF, 0xD9,
    ]
}

fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&[8, 2, 0, 0, 0]);
    out
}

fn webp_bytes(width: u32, height: u32) -> Vec<u8> {
    let w = (width - 1).to_le_bytes();
    let h = (height - 1).to_le_bytes();
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(b"VP8X");
    out.extend_from_slice(&[10, 0, 0, 0]);
    out.push(0);
    out.extend_from_slice(&[0, 0, 0]);
    out.extend_from_slice(&[w[0], w[1], w[2]]);
    out.extend_from_slice(&[h[0], h[1], h[2]]);
    out
}

fn related_items(topic: &str, count: usize, urls: &[String]) -> Vec<String> {
    let slug = topic.replace(' ', "-");
    urls.iter()
        .take(count)
        .enumerate()
        .map(|(index, url)| {
            item(
                url,
                &format!("https://www.example.org/{slug}/{index}"),
                &format!("{topic} photo {index}"),
                &format!("{topic} garden and landmark"),
            )
        })
        .collect()
}

fn images_for(urls: &[String]) -> HashMap<String, Vec<u8>> {
    urls.iter()
        .map(|url| (url.clone(), jpeg_bytes(1600, 900)))
        .collect()
}

fn yandex_item(pos: i64, image: &str, page: &str, title: &str, alt: &str) -> Value {
    json!({
        "pos": pos,
        "origUrl": image,
        "origWidth": 1600,
        "origHeight": 900,
        "alt": alt,
        "snippet": {"url": page, "title": title},
        "thumb": {"url": "https://avatars.mds.yandex.net/thumb.jpg"}
    })
}

fn yandex_page(entities: Vec<(String, Value)>) -> String {
    let map: serde_json::Map<String, Value> = entities.into_iter().collect();
    let state = json!({
        "initialState": {
            "serpList": {
                "items": [
                    {"other": true},
                    {"entities": map}
                ]
            }
        }
    })
    .to_string();
    let escaped = escape_attr(&state);
    format!("<html><body><div data-state=\"{escaped}\"></div></body></html>")
}

fn make_engine(
    cache: CacheStore,
    clock: Arc<dyn Clock>,
    downloader: Arc<dyn ImageDownloader>,
    server: &TestServer,
) -> WebImages {
    let bing = server.url("/bing");
    let yandex = server.url("/yandex");
    let ddg = server.url("/ddg");
    let ddg_json = server.url("/ddg/i.js");
    WebImages::for_test(cache, clock, downloader, (&bing, &yandex, &ddg, &ddg_json))
}

fn make_engine_timeout(
    cache: CacheStore,
    clock: Arc<dyn Clock>,
    downloader: Arc<dyn ImageDownloader>,
    server: &TestServer,
    timeout: Duration,
) -> WebImages {
    let bing = server.url("/bing");
    let yandex = server.url("/yandex");
    let ddg = server.url("/ddg");
    let ddg_json = server.url("/ddg/i.js");
    WebImages::for_test_with_timeout(
        cache,
        clock,
        downloader,
        (&bing, &yandex, &ddg, &ddg_json),
        timeout,
    )
}

struct Outcome {
    hits: Vec<ImageHit>,
    status: String,
    error: Option<String>,
    stats: Vec<ProviderStat>,
}

fn outcome(pool: PoolOutcome) -> Outcome {
    let status = pool
        .stats
        .first()
        .map(|stat| stat.status.clone())
        .unwrap_or_default();
    let error = pool.stats.first().and_then(|stat| stat.error.clone());
    Outcome {
        hits: pool.hits,
        status,
        error,
        stats: pool.stats,
    }
}

async fn bing_search(
    engine: &WebImages,
    query: &str,
    verify: bool,
    subject: Option<&str>,
) -> Outcome {
    outcome(
        engine
            .search_engine(EngineKind::Bing, query, verify, subject)
            .await,
    )
}

async fn ddg_search(
    engine: &WebImages,
    query: &str,
    verify: bool,
    subject: Option<&str>,
) -> Outcome {
    outcome(
        engine
            .search_engine(EngineKind::DuckDuckGo, query, verify, subject)
            .await,
    )
}

async fn yandex_search(
    engine: &WebImages,
    query: &str,
    verify: bool,
    subject: Option<&str>,
) -> Outcome {
    outcome(
        engine
            .search_engine(EngineKind::Yandex, query, verify, subject)
            .await,
    )
}

async fn pool_search(
    engine: &WebImages,
    engines: &[&str],
    rotate: bool,
    query: &str,
    verify: bool,
    subject: Option<&str>,
) -> Outcome {
    let names: Vec<String> = engines.iter().map(|name| name.to_string()).collect();
    outcome(
        engine
            .search_pool(&names, rotate, query, verify, subject)
            .await,
    )
}

#[tokio::test]
async fn bing_parses_entities_filters_hosts_and_extracts_fields() {
    let raw_attr = format!(
        r##"<a m="{}" href="#">"##,
        escape_attr(
            &json!({
                "murl": "https://images.example.org/one.jpg?a=1&b=2",
                "purl": "https://www.example.org/place?x=1&y=2",
                "t": "Kyoto <temple> & \"garden\"",
                "desc": "A temple\nphoto"
            })
            .to_string()
        )
    );
    let duplicate = item(
        "https://images.example.org/one.jpg?a=1&b=2",
        "https://www.example.org/place",
        "Duplicate",
        "Duplicate",
    );
    let mut items = vec![raw_attr, duplicate];
    for bad in [
        "https://th.bing.com/th/id/a",
        "https://scontent.cdninstagram.com/a.jpg",
        "https://i.pinimg.com/a.jpg",
        "https://lh3.googleusercontent.com/a",
        "https://c8.alamy.com/a.jpg",
        "https://ts1.mm.bing.net/th?id=a",
        "https://avatars.mds.yandex.net/a.jpg",
        "https://yastatic.net/a.jpg",
        "https://yandex.com/a.jpg",
        "https://10.0.0.8/a.jpg",
        "https://localhost/a.jpg",
        "http://plain.example.org/a.jpg",
        "https://user:secret@example.org/a.jpg",
        "https://example.org:8443/a.jpg",
        "https://example/a.jpg",
    ] {
        items.push(item(bad, "https://www.example.org/page", "Bad", "Bad"));
    }
    items.push(item(
        "https://images.example.org/two.png",
        "http://www.example.org/not-https",
        "Bad page",
        "Bad page",
    ));
    let html = page(&items);
    let server = TestServer::start(move |_| HttpResponse::new(200, html.clone()));
    let endpoint = server.url("/bing");
    let raw = bing::fetch(
        &Client::new(),
        &endpoint,
        "Kyoto temples",
        TokioInstant::now() + Duration::from_secs(5),
        Duration::from_secs(2),
        "en-US",
    )
    .await
    .unwrap();
    assert_eq!(raw.len(), 18);
    assert_eq!(raw[0].title, "Kyoto <temple> & \"garden\"");
    assert_eq!(raw[0].alt.as_deref(), Some("A temple\nphoto"));
    let (candidates, urls) = validate_items(raw);
    assert_eq!(candidates.len(), 1, "{:?}", candidates);
    let candidate = &candidates[0];
    assert_eq!(
        candidate.image_url,
        "https://images.example.org/one.jpg?a=1&b=2"
    );
    assert_eq!(candidate.page_url, "https://www.example.org/place?x=1&y=2");
    assert_eq!(candidate.title, "Kyoto <temple> & \"garden\"");
    assert_eq!(candidate.alt.as_deref(), Some("A temple photo"));
    assert!(urls.contains(&"https://images.example.org/one.jpg?a=1&b=2".to_owned()));
    assert!(urls.contains(&"https://avatars.mds.yandex.net/a.jpg".to_owned()));
    assert!(bing::item_attributes("<html><body>No results</body></html>").is_empty());
    let bad_json = r##"<a m="{not json}" href="#">"##;
    assert_eq!(bing::item_attributes(bad_json).len(), 1);
    assert_eq!(
        bing::html_unescape("&#34;&#x22;&amp;&lt;&gt;&#39;"),
        "\"\"&<>'"
    );
}

#[tokio::test]
async fn bing_request_params_headers_and_hit_fields() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let image = "https://images.example.org/a.jpg";
    let body = page(&[item(
        image,
        "https://www.example.org/place",
        "Kyoto temple photo",
        "A Kyoto temple garden",
    )]);
    let server = TestServer::start(move |request| {
        if request.path.starts_with("/bing?") {
            log.lock().unwrap().push((
                request.path.clone(),
                request.header("user-agent").unwrap_or("").to_owned(),
                request.header("accept-language").unwrap_or("").to_owned(),
            ));
        }
        HttpResponse::new(200, body.clone()).header("Content-Type", "text/html")
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(10_000);
    let downloader = MapDownloader::new(HashMap::from([(image.to_owned(), jpeg_bytes(1600, 900))]));
    let engine = make_engine(cache, clock, downloader.clone(), &server);
    let result = bing_search(&engine, "Kyoto temples", true, None).await;
    assert_eq!(result.status, "ok", "{:?}", result.error);
    assert_eq!(result.hits.len(), 1);
    let hit = &result.hits[0];
    assert_eq!(hit.source, "bing");
    assert_eq!(hit.url, image);
    assert_eq!(hit.title, "Kyoto temple photo");
    assert_eq!(hit.alt.as_deref(), Some("A Kyoto temple garden"));
    assert_eq!(hit.width, Some(1600));
    assert_eq!(hit.height, Some(900));
    assert_eq!(hit.mime_type.as_deref(), Some("image/jpeg"));
    assert_eq!(hit.byte_size, Some(jpeg_bytes(1600, 900).len() as u64));
    assert_eq!(hit.aspect_ratio, Some(1.78));
    assert_eq!(hit.orientation, ImageOrientation::Landscape);
    assert_eq!(
        hit.source_page_url.as_deref(),
        Some("https://www.example.org/place")
    );
    assert!(hit.thumbnail_url.is_none());
    assert_eq!(hit.license.code, "unknown");
    assert!(!hit.license.commercial_ok);
    assert!(hit.license.attribution_required);
    assert!(hit.license.url.is_none());
    assert!(hit.license.creator.is_none());
    assert!(
        hit.license
            .attribution_text
            .as_deref()
            .unwrap()
            .contains("www.example.org")
    );
    assert_eq!(hit.name_match, None);
    assert_eq!(downloader.calls(), 1);

    let (path, ua, lang) = seen.lock().unwrap()[0].clone();
    assert!(path.starts_with("/bing?"), "{path}");
    assert!(path.contains("q=Kyoto"), "{path}");
    assert!(path.contains("first=0"), "{path}");
    assert!(path.contains("count=35"), "{path}");
    assert!(path.contains("mmasync=1"), "{path}");
    assert!(path.contains("mkt=en-US"), "{path}");
    assert!(path.contains("setlang=en"), "{path}");
    assert!(ua.contains("Chrome/"), "{ua}");
    assert_eq!(lang, "en-US,en;q=0.9");
}

#[tokio::test]
async fn oversized_query_skips_without_a_request() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let server = TestServer::start(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
        HttpResponse::new(200, "")
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(100);
    let engine = make_engine(cache, clock, empty_downloader(), &server);
    assert_eq!(
        bing_search(&engine, "   ", true, None).await.status,
        "skipped"
    );
    let long = "x".repeat(MAX_QUERY_CHARS + 1);
    let result = bing_search(&engine, &long, true, None).await;
    assert_eq!(result.status, "skipped");
    assert!(result.error.unwrap().contains("200"));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn each_bing_block_type_suspends_at_once() {
    for kind in ["403", "429", "503", "redirect", "oversized"] {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let kind_for_server = kind.to_owned();
        let server = TestServer::start(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            match kind_for_server.as_str() {
                "403" => HttpResponse::new(403, "no"),
                "429" => HttpResponse::new(429, "slow down"),
                "503" => HttpResponse::new(503, "unavailable"),
                "redirect" => {
                    HttpResponse::new(302, "").header("Location", "https://www.bing.com/captcha")
                }
                "oversized" => HttpResponse::new(200, vec![b'x'; MAX_PAGE_BYTES + 1]),
                _ => HttpResponse::new(200, "<html><body>Something went wrong</body></html>"),
            }
        });
        let cache = CacheStore::open_in_memory().unwrap();
        let (clock, now) = clock_at(50_000);
        let engine = make_engine(cache.clone(), clock, empty_downloader(), &server);
        let result = bing_search(&engine, "Kyoto temples", true, None).await;
        assert_eq!(result.status, "blocked", "{kind}: {:?}", result.error);
        assert!(result.hits.is_empty());
        let error = result.error.unwrap_or_default();
        assert!(error.contains("suspended for 300s"), "{kind}: {error}");
        assert_eq!(calls.load(Ordering::Relaxed), 1, "{kind}");

        now.fetch_add(1, Ordering::Relaxed);
        let skipped = bing_search(&engine, "Kyoto temples", true, None).await;
        assert_eq!(skipped.status, "suspended", "{kind}");
        assert!(
            skipped.error.unwrap_or_default().contains("299s"),
            "{kind}: remaining seconds reported"
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1, "{kind}");
    }
}

#[tokio::test]
async fn empty_bing_page_is_a_strike_until_three_in_a_row() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let server = TestServer::start(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
        HttpResponse::new(200, "<html><body>Something went wrong</body></html>")
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(50_100);
    let engine = make_engine(cache, clock, empty_downloader(), &server);
    let first = bing_search(&engine, "Kinkaku-ji Kyoto", true, None).await;
    assert_eq!(first.status, "blocked");
    let first_error = first.error.unwrap();
    assert!(first_error.contains("1/3"), "{first_error}");
    assert!(!first_error.contains("suspended"), "{first_error}");
    let second = bing_search(&engine, "Kinkaku-ji Kyoto", true, None).await;
    assert_eq!(second.status, "blocked");
    let second_error = second.error.unwrap();
    assert!(second_error.contains("2/3"), "{second_error}");
    assert!(!second_error.contains("suspended"), "{second_error}");
    let third = bing_search(&engine, "Kinkaku-ji Kyoto", true, None).await;
    assert_eq!(third.status, "blocked");
    let third_error = third.error.unwrap();
    assert!(third_error.contains("suspended for 300s"), "{third_error}");
    assert!(third_error.contains("3/3"), "{third_error}");
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    let fourth = bing_search(&engine, "Kinkaku-ji Kyoto", true, None).await;
    assert_eq!(fourth.status, "suspended");
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn bing_market_parameters_and_provider_stats() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let image = "https://images.example.org/a.jpg";
    let body = page(&[item(
        image,
        "https://www.example.org/place",
        "Roque Nublo Gran Canaria",
        "Roque Nublo",
    )]);
    let server = TestServer::start(move |request| {
        log.lock().unwrap().push((
            request.path.clone(),
            request.header("accept-language").unwrap_or("").to_owned(),
        ));
        HttpResponse::new(200, body.clone())
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(70_000);
    let downloader = MapDownloader::new(HashMap::from([(image.to_owned(), jpeg_bytes(1600, 900))]));
    let engine = make_engine(cache, clock, downloader, &server).with_market("es-ES");
    let result = bing_search(&engine, "Roque Nublo Gran Canaria", true, None).await;
    assert_eq!(result.status, "ok", "{:?}", result.error);
    assert_eq!(result.stats[0].error, None, "a good answer has no error");
    let seen = seen.lock().unwrap();
    let parsed = Url::parse(&format!("http://x{}", seen[0].0)).unwrap();
    let params: HashMap<_, _> = parsed.query_pairs().into_owned().collect();
    assert_eq!(params.get("mkt").map(String::as_str), Some("es-ES"));
    assert_eq!(params.get("setlang").map(String::as_str), Some("es"));
    assert_eq!(seen[0].1, "es-ES,es;q=0.9,en;q=0.7");
}

#[tokio::test]
async fn page_with_only_refused_items_is_not_a_block() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let body = page(&[
        item(
            "https://10.0.0.8/a.jpg",
            "https://www.example.org/p",
            "A",
            "A",
        ),
        item(
            "https://th.bing.com/th/id/a",
            "https://www.example.org/p",
            "B",
            "B",
        ),
    ]);
    let server = TestServer::start(move |request| {
        if request.path.starts_with("/bing?") {
            count.fetch_add(1, Ordering::Relaxed);
        }
        HttpResponse::new(200, body.clone())
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(1_000);
    let engine = make_engine(cache, clock, empty_downloader(), &server);
    let result = bing_search(&engine, "Kyoto temples", true, None).await;
    assert_eq!(result.status, "filtered", "{:?}", result.error);
    assert!(result.hits.is_empty());
    let second = bing_search(&engine, "Kyoto temples", true, None).await;
    assert_eq!(second.status, "filtered");
    assert!(second.error.unwrap().contains("market en-US"));
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn suspension_escalates_persists_and_resets_after_a_good_answer() {
    let good = Arc::new(AtomicBool::new(false));
    let good_flag = good.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let images: Vec<String> = (0..3)
        .map(|index| format!("https://images.example.org/real{index}.jpg"))
        .collect();
    let real_body = page(&related_items("Kyoto temple", 3, &images));
    let server = TestServer::start(move |request| {
        if request.path.starts_with("/bing?") {
            count.fetch_add(1, Ordering::Relaxed);
        }
        if good_flag.load(Ordering::Relaxed) {
            HttpResponse::new(200, real_body.clone())
        } else {
            HttpResponse::new(429, "slow down")
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, now) = clock_at(1_000_000);
    let downloader = MapDownloader::new(images_for(&images));

    let engine = make_engine(cache.clone(), clock.clone(), downloader.clone(), &server);
    let first = bing_search(&engine, "Kyoto temples", true, None).await;
    assert_eq!(first.status, "blocked");
    assert!(first.error.unwrap().contains("suspended for 300s"));
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    now.fetch_add(301, Ordering::Relaxed);
    let engine2 = make_engine(cache.clone(), clock.clone(), downloader.clone(), &server);
    let second = bing_search(&engine2, "Kyoto temples", true, None).await;
    assert_eq!(second.status, "blocked");
    assert!(second.error.unwrap().contains("suspended for 1800s"));
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    now.fetch_add(1_801, Ordering::Relaxed);
    let engine3 = make_engine(cache.clone(), clock.clone(), downloader.clone(), &server);
    let third = bing_search(&engine3, "Kyoto temples", true, None).await;
    assert_eq!(third.status, "blocked");
    assert!(third.error.unwrap().contains("suspended for 7200s"));
    assert_eq!(calls.load(Ordering::Relaxed), 3);

    now.fetch_add(7_201, Ordering::Relaxed);
    good.store(true, Ordering::Relaxed);
    let engine4 = make_engine(cache.clone(), clock.clone(), downloader.clone(), &server);
    let ok = bing_search(&engine4, "Kyoto temples", true, None).await;
    assert_eq!(ok.status, "ok", "{:?}", ok.error);
    assert_eq!(ok.hits.len(), 3);
    assert_eq!(calls.load(Ordering::Relaxed), 4);

    good.store(false, Ordering::Relaxed);
    let after_reset = bing_search(&engine4, "Kyoto temples", true, None).await;
    assert_eq!(after_reset.status, "blocked");
    assert!(after_reset.error.unwrap().contains("suspended for 300s"));
    assert_eq!(calls.load(Ordering::Relaxed), 5);
}

#[tokio::test]
async fn relevance_mismatch_needs_three_in_a_row_and_persists() {
    let decoy = Arc::new(AtomicBool::new(true));
    let decoy_flag = decoy.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let decoy_body = page(&[
        item(
            "https://images.example.org/logo1.png",
            "https://founder.example.org/a",
            "OpenAI logo",
            "Company logo",
        ),
        item(
            "https://images.example.org/logo2.png",
            "https://winbuzzer.example.org/b",
            "OpenAI logo mark",
            "News logo",
        ),
        item(
            "https://images.example.org/logo3.png",
            "https://logosworld.example.org/c",
            "OpenAI wordmark",
            "Vector logo",
        ),
    ]);
    let images: Vec<String> = (0..3)
        .map(|index| format!("https://images.example.org/temple{index}.jpg"))
        .collect();
    let real_body = page(&related_items("Kyoto temple", 3, &images));
    let server = TestServer::start(move |request| {
        if request.path.starts_with("/bing?") {
            count.fetch_add(1, Ordering::Relaxed);
        }
        if decoy_flag.load(Ordering::Relaxed) {
            HttpResponse::new(200, decoy_body.clone())
        } else {
            HttpResponse::new(200, real_body.clone())
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, now) = clock_at(2_000_000);
    let downloader = MapDownloader::new(images_for(&images));

    let engine = make_engine(cache.clone(), clock.clone(), downloader.clone(), &server);
    let first = bing_search(&engine, "Kyoto temples", true, None).await;
    assert_eq!(first.status, "poisoned");
    assert!(first.hits.is_empty());
    let first_error = first.error.unwrap();
    assert!(first_error.contains("1/3"), "{first_error}");
    assert!(!first_error.contains("suspended"), "{first_error}");
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    let second = bing_search(&engine, "Kyoto temples", true, None).await;
    assert_eq!(second.status, "poisoned");
    let second_error = second.error.unwrap();
    assert!(second_error.contains("2/3"), "{second_error}");
    assert!(!second_error.contains("suspended"), "{second_error}");
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    let engine2 = make_engine(cache.clone(), clock.clone(), downloader.clone(), &server);
    let third = bing_search(&engine2, "Kyoto temples", true, None).await;
    assert_eq!(third.status, "poisoned");
    let third_error = third.error.unwrap();
    assert!(third_error.contains("suspended for 300s"), "{third_error}");
    assert_eq!(calls.load(Ordering::Relaxed), 3);

    let skipped = bing_search(&engine2, "Kyoto temples", true, None).await;
    assert_eq!(skipped.status, "suspended");
    assert_eq!(calls.load(Ordering::Relaxed), 3);

    now.fetch_add(301, Ordering::Relaxed);
    decoy.store(false, Ordering::Relaxed);
    let ok = bing_search(&engine2, "Kyoto temples", true, None).await;
    assert_eq!(ok.status, "ok", "{:?}", ok.error);
    assert_eq!(ok.hits.len(), 3);
    assert_eq!(calls.load(Ordering::Relaxed), 4);

    decoy.store(true, Ordering::Relaxed);
    let after_good = bing_search(&engine2, "Kyoto temples", true, None).await;
    assert_eq!(after_good.status, "poisoned");
    let after_error = after_good.error.unwrap();
    assert!(after_error.contains("1/3"), "{after_error}");
    assert!(!after_error.contains("suspended"), "{after_error}");
}

#[tokio::test]
async fn romanised_query_with_japanese_titles_is_kept() {
    let urls: Vec<String> = (0..3)
        .map(|index| format!("https://images.example.jp/shop{index}.jpg"))
        .collect();
    let items: Vec<String> = urls
        .iter()
        .enumerate()
        .map(|(index, url)| {
            item(
                url,
                &format!("https://shop.example.jp/nara/{index}"),
                &format!("麺屋 K 奈良店 {index}"),
                "奈良 ラーメン 麺屋 K",
            )
        })
        .collect();
    let body = page(&items);
    let server = TestServer::start(move |_| HttpResponse::new(200, body.clone()));
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(3_000_000);
    let downloader = MapDownloader::new(images_for(&urls));
    let engine = make_engine(cache, clock, downloader.clone(), &server);
    let result = bing_search(&engine, "Menya K Nara", true, None).await;
    assert_eq!(result.status, "ok", "{:?}", result.error);
    assert_eq!(result.hits.len(), 3);
    assert_eq!(downloader.calls(), 3);
}

#[tokio::test]
async fn near_identical_queries_sharing_results_are_kept() {
    let urls: Vec<String> = (0..3)
        .map(|index| format!("https://images.example.jp/near{index}.jpg"))
        .collect();
    let items: Vec<String> = urls
        .iter()
        .enumerate()
        .map(|(index, url)| {
            item(
                url,
                &format!("https://shop.example.jp/near/{index}"),
                &format!("麺屋 K 奈良 {index}"),
                "奈良 ラーメン",
            )
        })
        .collect();
    let body = page(&items);
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let server = TestServer::start(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
        HttpResponse::new(200, body.clone())
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(3_100_000);
    let downloader = MapDownloader::new(images_for(&urls));
    let engine = make_engine(cache, clock, downloader, &server);
    let first = bing_search(&engine, "Menya K", true, None).await;
    assert_eq!(first.status, "ok", "{:?}", first.error);
    assert_eq!(first.hits.len(), 3);
    let second = bing_search(&engine, "Menya K Nara", true, None).await;
    assert_eq!(second.status, "ok", "{:?}", second.error);
    assert_eq!(second.hits.len(), 3);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn fingerprint_decoy_needs_a_clear_query_and_substantial_overlap() {
    let previous_urls: Vec<String> = (0..10)
        .map(|index| format!("https://images.example.org/kyoto{index}.jpg"))
        .collect();
    let previous_body = page(&related_items("kyoto temple", 10, &previous_urls));
    let mut shared_urls = previous_urls[..5].to_vec();
    shared_urls.extend((0..3).map(|index| format!("https://images.example.org/roque{index}.jpg")));
    let overlap_items: Vec<String> = shared_urls
        .iter()
        .enumerate()
        .map(|(index, url)| {
            item(
                url,
                &format!("https://www.example.org/gallery/{index}"),
                "Company logo",
                "Logo wallpaper",
            )
        })
        .collect();
    let overlap_body = page(&overlap_items);
    let bodies = Arc::new(Mutex::new(vec![previous_body, overlap_body]));
    let server = TestServer::start(move |_| {
        let mut bodies = bodies.lock().unwrap();
        HttpResponse::new(200, bodies.remove(0))
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(4_000_000);
    let downloader = MapDownloader::new(images_for(&previous_urls));
    let engine = make_engine(cache, clock, downloader, &server);
    let first = bing_search(&engine, "Kyoto temples", true, None).await;
    assert_eq!(first.status, "ok", "{:?}", first.error);
    let second = bing_search(&engine, "Roque Nublo Gran Canaria", true, None).await;
    assert_eq!(second.status, "poisoned");
    assert!(second.hits.is_empty());
    let error = second.error.unwrap();
    assert!(
        error.contains("image URLs shared with a different query"),
        "{error}"
    );
    assert!(error.contains("suspended for 300s"), "{error}");
}

#[tokio::test]
async fn same_place_under_another_name_is_not_a_decoy() {
    let urls: Vec<String> = (0..10)
        .map(|index| format!("https://images.example.org/temple{index}.jpg"))
        .collect();
    let body = page(&related_items(
        "金閣寺 Kinkaku-ji Golden Pavilion",
        10,
        &urls,
    ));
    let server = TestServer::start(move |_| HttpResponse::new(200, body.clone()));
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(4_050_000);
    let engine = make_engine(cache, clock, empty_downloader(), &server);
    for query in ["Kinkaku-ji", "Golden Pavilion", "金閣寺"] {
        let result = bing_search(&engine, query, false, None).await;
        assert_eq!(result.status, "ok", "{query}: {:?}", result.error);
    }
}

#[tokio::test]
async fn name_filter_sees_results_past_the_first_eight() {
    let mut entities: Vec<(String, Value)> = (0..12)
        .map(|index| {
            (
                format!("e{index}"),
                yandex_item(
                    index,
                    &format!("https://images.example.org/menton{index}.jpg"),
                    "https://www.example.org/menton",
                    "Menton Nara",
                    "Menton",
                ),
            )
        })
        .collect();
    entities.push((
        "last".into(),
        yandex_item(
            12,
            "https://images.example.org/right.jpg",
            "https://www.example.org/right",
            "Mentoan Nara",
            "Mentoan",
        ),
    ));
    let body = yandex_page(entities);
    let server = TestServer::start(move |_| HttpResponse::new(200, body.clone()));
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(4_060_000);
    let engine = make_engine(cache, clock, empty_downloader(), &server);
    let result = yandex_search(&engine, "Mentoan Nara", false, Some("Mentoan")).await;
    assert_eq!(result.status, "ok", "{:?}", result.error);
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].url, "https://images.example.org/right.jpg");
}

#[tokio::test]
async fn images_that_fail_the_download_check_give_way_to_the_next_engine() {
    let bing = page(&[item(
        "https://images.example.org/gone.jpg",
        "https://www.example.org/a",
        "Roque Nublo",
        "Roque Nublo",
    )]);
    let good = "https://images.example.org/good.jpg";
    let yandex = yandex_page(vec![(
        "a".into(),
        yandex_item(0, good, "https://www.example.org/b", "Roque Nublo", "Roque"),
    )]);
    let server = TestServer::start(move |request| {
        if request.path.starts_with("/bing?") {
            HttpResponse::new(200, bing.clone())
        } else {
            HttpResponse::new(200, yandex.clone())
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(4_070_000);
    let downloader = MapDownloader::new(HashMap::from([(good.to_owned(), jpeg_bytes(1200, 800))]));
    let engine = make_engine(cache, clock, downloader, &server);
    let pool = engine
        .search_pool(
            &["bing".to_owned(), "yandex".to_owned()],
            false,
            "Roque Nublo",
            true,
            None,
        )
        .await;
    assert_eq!(pool.stats[0].status, "filtered");
    assert_eq!(pool.stats[1].status, "ok");
    assert_eq!(pool.hits[0].url, good);
}

#[tokio::test]
async fn yandex_page_without_results_is_a_strike() {
    let server = TestServer::start(|_| {
        HttpResponse::new(200, "<div data-state=\"{&quot;entities&quot;:{}}\"></div>")
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(4_080_000);
    let engine = make_engine(cache, clock, empty_downloader(), &server);
    let result = yandex_search(&engine, "Roque Nublo", true, None).await;
    assert_eq!(result.status, "blocked");
    let error = result.error.unwrap();
    assert!(error.contains("1/3 in a row"), "{error}");
    assert!(!error.contains("suspended"), "{error}");
}

#[test]
fn refused_hosts_match_from_a_label_boundary() {
    for host in [
        "th.bing.com",
        "tse1.mm.bing.net",
        "www.google.es",
        "x.fbcdn.net",
    ] {
        assert!(is_refused_host(host), "{host}");
    }
    for host in ["www.climbing.com", "plumbing.com", "example.org"] {
        assert!(!is_refused_host(host), "{host}");
    }
}

#[tokio::test]
async fn weak_fingerprint_overlap_is_not_flagged() {
    let previous_urls: Vec<String> = (0..10)
        .map(|index| format!("https://images.example.org/kyoto{index}.jpg"))
        .collect();
    let previous_body = page(&related_items("kyoto temple", 10, &previous_urls));
    let mut current_urls = previous_urls[..3].to_vec();
    current_urls.extend((0..7).map(|index| format!("https://images.example.org/roque{index}.jpg")));
    let current_body = page(&related_items("roque nublo", 10, &current_urls));
    let bodies = Arc::new(Mutex::new(vec![previous_body, current_body]));
    let server = TestServer::start(move |_| {
        let mut bodies = bodies.lock().unwrap();
        HttpResponse::new(200, bodies.remove(0))
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(4_100_000);
    let downloader = MapDownloader::new(images_for(&current_urls));
    let engine = make_engine(cache, clock, downloader, &server);
    let first = bing_search(&engine, "Kyoto temples", true, None).await;
    assert_eq!(first.status, "ok", "{:?}", first.error);
    let second = bing_search(&engine, "Roque Nublo Gran Canaria", true, None).await;
    assert_eq!(second.status, "ok", "{:?}", second.error);
    assert_eq!(second.hits.len(), 8);
}

#[tokio::test]
async fn ddg_fetches_token_then_json_with_params_and_referer() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let image = "https://images.example.jp/ddg.jpg";
    let server = TestServer::start(move |request| {
        log.lock().unwrap().push((
            request.path.clone(),
            request.header("referer").unwrap_or("").to_owned(),
        ));
        if request.path.starts_with("/ddg?") {
            HttpResponse::new(200, "<html><script>vqd=\"4-12345\"</script></html>")
        } else if request.path.starts_with("/ddg/i.js?") {
            HttpResponse::new(
                200,
                json!({"results":[{
                    "image": image,
                    "url": "https://www.example.org/shop",
                    "title": "Menya K Nara",
                    "width": 1600,
                    "height": 900,
                    "thumbnail": "https://external-content.duckduckgo.com/thumb.jpg"
                }]})
                .to_string(),
            )
        } else {
            HttpResponse::new(404, "")
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(6_000_000);
    let downloader = MapDownloader::new(HashMap::from([(image.to_owned(), png_bytes(1600, 900))]));
    let engine = make_engine(cache, clock, downloader, &server);
    let result = ddg_search(&engine, "Menya K Nara", true, None).await;
    assert_eq!(result.status, "ok", "{:?}", result.error);
    assert_eq!(result.hits.len(), 1);
    let hit = &result.hits[0];
    assert_eq!(hit.source, "duckduckgo");
    assert_eq!(hit.url, image);
    assert_eq!(hit.title, "Menya K Nara");
    assert_eq!(
        hit.source_page_url.as_deref(),
        Some("https://www.example.org/shop")
    );
    assert_eq!(hit.width, Some(1600));
    assert_eq!(hit.height, Some(900));
    assert_eq!(hit.mime_type.as_deref(), Some("image/png"));
    assert!(hit.thumbnail_url.is_none());

    let seen = seen.lock().unwrap();
    let html_path = Url::parse(&format!("http://x{}", seen[0].0)).unwrap();
    let html_params: HashMap<_, _> = html_path.query_pairs().into_owned().collect();
    assert_eq!(
        html_params.get("q").map(String::as_str),
        Some("Menya K Nara")
    );
    assert_eq!(html_params.get("iax").map(String::as_str), Some("images"));
    assert_eq!(html_params.get("ia").map(String::as_str), Some("images"));
    let json_path = Url::parse(&format!("http://x{}", seen[1].0)).unwrap();
    let json_params: HashMap<_, _> = json_path.query_pairs().into_owned().collect();
    assert_eq!(json_params.get("l").map(String::as_str), Some("us-en"));
    assert_eq!(json_params.get("o").map(String::as_str), Some("json"));
    assert_eq!(
        json_params.get("q").map(String::as_str),
        Some("Menya K Nara")
    );
    assert_eq!(json_params.get("vqd").map(String::as_str), Some("4-12345"));
    assert_eq!(json_params.get("f").map(String::as_str), Some(",,,"));
    assert_eq!(json_params.get("p").map(String::as_str), Some("1"));
    assert_eq!(seen[1].1, "https://duckduckgo.com/");
}

#[tokio::test]
async fn ddg_block_forms_are_detected() {
    for kind in [
        "token202",
        "token403",
        "token429",
        "token503",
        "token_redirect",
        "no_token",
        "json202_challenge",
        "json_challenge",
        "json_redirect",
    ] {
        let kind = kind.to_owned();
        let kind_for_server = kind.clone();
        let server = TestServer::start(move |request| match kind_for_server.as_str() {
            "token202" => HttpResponse::new(202, "challenge"),
            "token403" => HttpResponse::new(403, "no"),
            "token429" => HttpResponse::new(429, "slow"),
            "token503" => HttpResponse::new(503, "unavailable"),
            "token_redirect" => {
                HttpResponse::new(302, "").header("Location", "https://duckduckgo.com/captcha")
            }
            "no_token" => HttpResponse::new(200, "<html><body>no token here</body></html>"),
            "json202_challenge" => {
                if request.path.starts_with("/ddg?") {
                    HttpResponse::new(200, "vqd=\"4-12345\"")
                } else {
                    HttpResponse::new(202, r#"{"challenge":{"type":"header"}}"#)
                }
            }
            "json_challenge" => {
                if request.path.starts_with("/ddg?") {
                    HttpResponse::new(200, "vqd=\"4-12345\"")
                } else {
                    HttpResponse::new(200, r#"{"challenge":{"type":"header"}}"#)
                }
            }
            "json_redirect" => {
                if request.path.starts_with("/ddg?") {
                    HttpResponse::new(200, "vqd=\"4-12345\"")
                } else {
                    HttpResponse::new(302, "").header("Location", "https://duckduckgo.com/captcha")
                }
            }
            _ => HttpResponse::new(500, ""),
        });
        let cache = CacheStore::open_in_memory().unwrap();
        let (clock, _) = clock_at(6_100_000);
        let engine = make_engine(cache, clock, empty_downloader(), &server);
        let result = ddg_search(&engine, "Kyoto temples", true, None).await;
        assert_eq!(result.status, "blocked", "{kind}: {:?}", result.error);
        let error = result.error.unwrap_or_default();
        assert!(error.contains("suspended for 300s"), "{kind}: {error}");
        if kind.contains("challenge") {
            assert!(error.contains("challenge"), "{kind}: {error}");
        }
        if kind == "no_token" {
            assert!(error.contains("vqd"), "{kind}: {error}");
        }
    }
}

#[tokio::test]
async fn ddg_genuine_empty_results_is_an_answer_without_fallback() {
    let bing_calls = Arc::new(AtomicUsize::new(0));
    let count = bing_calls.clone();
    let real_body = page(&[item(
        "https://images.example.org/bing.jpg",
        "https://www.example.org/bing",
        "Roque Nublo Gran Canaria",
        "Roque Nublo",
    )]);
    let server = TestServer::start(move |request| {
        if request.path.starts_with("/ddg?") {
            HttpResponse::new(200, "vqd=\"4-12345\"")
        } else if request.path.starts_with("/ddg/i.js?") {
            HttpResponse::new(200, r#"{"results":[]}"#)
        } else if request.path.starts_with("/bing?") {
            count.fetch_add(1, Ordering::Relaxed);
            HttpResponse::new(200, real_body.clone())
        } else {
            HttpResponse::new(404, "")
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(6_200_000);
    let engine = make_engine(cache, clock, empty_downloader(), &server);
    let result = pool_search(
        &engine,
        &["duckduckgo", "bing"],
        false,
        "Roque Nublo",
        true,
        None,
    )
    .await;
    assert_eq!(result.status, "ok", "{:?}", result.error);
    assert!(result.hits.is_empty());
    assert_eq!(result.stats.len(), 1);
    assert_eq!(result.stats[0].provider, "duckduckgo");
    assert_eq!(result.stats[0].hits, 0);
    assert_eq!(bing_calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn verify_false_skips_downloads_but_keeps_validation() {
    let device_calls = Arc::new(AtomicUsize::new(0));
    let bing_count = device_calls.clone();
    let ddg_image = "https://images.example.jp/ddg.jpg";
    let server = TestServer::start(move |request| {
        if request.path.starts_with("/ddg?") {
            HttpResponse::new(200, "vqd=\"4-12345\"")
        } else if request.path.starts_with("/ddg/i.js?") {
            HttpResponse::new(
                200,
                json!({"results":[{
                    "image": ddg_image,
                    "url": "https://www.example.org/shop",
                    "title": "麺 闘 庵 奈良",
                    "width": 1600,
                    "height": 900
                }]})
                .to_string(),
            )
        } else if request.path.starts_with("/bing?") {
            bing_count.fetch_add(1, Ordering::Relaxed);
            HttpResponse::new(
                200,
                page(&[
                    item(
                        "https://images.example.org/logo1.png",
                        "https://founder.example.org/a",
                        "OpenAI logo",
                        "Company logo",
                    ),
                    item(
                        "https://images.example.org/logo2.png",
                        "https://winbuzzer.example.org/b",
                        "OpenAI logo mark",
                        "News logo",
                    ),
                    item(
                        "https://images.example.org/logo3.png",
                        "https://logosworld.example.org/c",
                        "OpenAI wordmark",
                        "Vector logo",
                    ),
                ]),
            )
        } else {
            HttpResponse::new(404, "")
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(6_300_000);
    let downloader = MapDownloader::new(HashMap::new());
    let engine = make_engine(cache, clock, downloader.clone(), &server);
    let ddg = ddg_search(&engine, "麺闘庵 奈良", false, None).await;
    assert_eq!(ddg.status, "ok", "{:?}", ddg.error);
    assert_eq!(ddg.hits.len(), 1);
    assert_eq!(ddg.hits[0].width, Some(1600));
    assert_eq!(ddg.hits[0].height, Some(900));
    assert_eq!(ddg.hits[0].mime_type, None);
    assert_eq!(ddg.hits[0].byte_size, None);
    assert_eq!(ddg.hits[0].license.code, "unknown");
    assert_eq!(downloader.calls(), 0);

    let bing = bing_search(&engine, "Kyoto temples", false, None).await;
    assert_eq!(bing.status, "poisoned", "decoy detection still runs");
    assert!(bing.hits.is_empty());
    assert_eq!(downloader.calls(), 0);
    assert_eq!(device_calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn yandex_orders_by_pos_and_zandex_fields_are_filled() {
    let images = [
        "https://images.example.org/late.jpg",
        "https://images.example.org/early.jpg",
        "https://images.example.org/mid.jpg",
    ];
    let body = yandex_page(vec![
        (
            "object-order-not-rank".into(),
            yandex_item(
                20,
                images[0],
                "https://www.example.org/late",
                "Roque Nublo Gran Canaria late",
                "Roque Nublo",
            ),
        ),
        (
            "another".into(),
            yandex_item(
                1,
                images[1],
                "https://www.example.org/early",
                "Roque Nublo Gran Canaria early",
                "Roque Nublo",
            ),
        ),
        (
            "third".into(),
            yandex_item(
                10,
                images[2],
                "https://www.example.org/mid",
                "Roque Nublo Gran Canaria mid",
                "Roque Nublo",
            ),
        ),
    ]);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let server = TestServer::start(move |request| {
        log.lock().unwrap().push(request.path.clone());
        HttpResponse::new(200, body.clone())
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(7_000_000);
    let urls: Vec<String> = images.iter().map(|url| url.to_string()).collect();
    let downloader = MapDownloader::new(images_for(&urls));
    let engine = make_engine(cache, clock, downloader, &server);
    let result = yandex_search(&engine, "Roque Nublo Gran Canaria", true, None).await;
    assert_eq!(result.status, "ok", "{:?}", result.error);
    let order: Vec<&str> = result.hits.iter().map(|hit| hit.url.as_str()).collect();
    assert_eq!(
        order,
        [
            "https://images.example.org/early.jpg",
            "https://images.example.org/mid.jpg",
            "https://images.example.org/late.jpg"
        ]
    );
    assert!(result.hits.iter().all(|hit| hit.source == "yandex"));
    assert!(result.hits.iter().all(|hit| hit.thumbnail_url.is_none()));
    assert_eq!(result.hits[0].width, Some(1600));
    assert_eq!(result.hits[0].mime_type.as_deref(), Some("image/jpeg"));
    assert_eq!(result.hits[0].name_match, Some(true));
    let path = Url::parse(&format!("http://x{}", seen.lock().unwrap()[0])).unwrap();
    assert_eq!(
        path.query_pairs()
            .find(|(k, _)| k == "text")
            .map(|(_, v)| v.into_owned()),
        Some("Roque Nublo Gran Canaria".to_owned())
    );
}

#[tokio::test]
async fn yandex_captcha_and_unparsable_state_are_blocked() {
    for kind in ["captcha1", "captcha2", "no_state", "429"] {
        let kind = kind.to_owned();
        let kind_for_server = kind.clone();
        let server = TestServer::start(move |_| match kind_for_server.as_str() {
            "captcha1" => HttpResponse::new(200, "<html>showcaptcha</html>"),
            "captcha2" => HttpResponse::new(200, "<html>smartcaptcha</html>"),
            "no_state" => HttpResponse::new(200, "<html><body>nothing</body></html>"),
            "429" => HttpResponse::new(429, "slow"),
            _ => HttpResponse::new(500, ""),
        });
        let cache = CacheStore::open_in_memory().unwrap();
        let (clock, _) = clock_at(7_100_000);
        let engine = make_engine(cache, clock, empty_downloader(), &server);
        let result = yandex_search(&engine, "Roque Nublo", true, None).await;
        assert_eq!(result.status, "blocked", "{kind}: {:?}", result.error);
        let error = result.error.unwrap_or_default();
        assert!(error.contains("suspended for 300s"), "{kind}: {error}");
        if kind.starts_with("captcha") {
            assert!(error.contains("captcha"), "{kind}: {error}");
        }
    }
}

#[tokio::test]
async fn yandex_subject_drops_non_matching_hits_and_reports_count() {
    let body = yandex_page(vec![
        (
            "a".into(),
            yandex_item(
                0,
                "https://images.example.org/menton.jpg",
                "https://www.example.org/menton",
                "Menton France",
                "Menton",
            ),
        ),
        (
            "b".into(),
            yandex_item(
                1,
                "https://images.example.org/mentoan.jpg",
                "https://www.example.org/mentoan",
                "Mentoan Nara ramen",
                "Mentoan",
            ),
        ),
    ]);
    let server = TestServer::start(move |_| HttpResponse::new(200, body.clone()));
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(7_200_000);
    let urls = vec!["https://images.example.org/mentoan.jpg".to_owned()];
    let downloader = MapDownloader::new(images_for(&urls));
    let engine = make_engine(cache, clock, downloader, &server);
    let result = yandex_search(&engine, "Mentoan Nara", true, Some("Mentoan")).await;
    assert_eq!(result.status, "ok", "{:?}", result.error);
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].url, "https://images.example.org/mentoan.jpg");
    assert_eq!(result.hits[0].name_match, Some(true));
    assert_eq!(result.error, None);
}

#[tokio::test]
async fn yandex_filtered_empty_falls_back_and_bing_keeps_non_matching() {
    let yandex_body = yandex_page(vec![(
        "menton".into(),
        yandex_item(
            0,
            "https://images.example.org/menton.jpg",
            "https://www.example.org/menton",
            "Menton France",
            "Menton",
        ),
    )]);
    let bing_body = page(&[item(
        "https://images.example.org/ramen.jpg",
        "https://www.example.org/ramen",
        "麺 闘 庵 奈良",
        "奈良 ラーメン",
    )]);
    let server = TestServer::start(move |request| {
        if request.path.starts_with("/yandex?") {
            HttpResponse::new(200, yandex_body.clone())
        } else if request.path.starts_with("/bing?") {
            HttpResponse::new(200, bing_body.clone())
        } else {
            HttpResponse::new(404, "")
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(7_300_000);
    let downloader = MapDownloader::new(HashMap::from([(
        "https://images.example.org/ramen.jpg".to_owned(),
        jpeg_bytes(1600, 900),
    )]));
    let engine = make_engine(cache, clock, downloader, &server);
    let result = pool_search(
        &engine,
        &["yandex", "bing"],
        false,
        "Mentoan Nara",
        true,
        Some("Mentoan"),
    )
    .await;
    assert_eq!(result.stats.len(), 2, "{:?}", result.stats);
    assert_eq!(result.stats[0].provider, "yandex");
    assert_eq!(result.stats[0].status, "filtered");
    assert!(
        result.stats[0]
            .error
            .as_deref()
            .unwrap()
            .contains("dropped 1")
    );
    assert_eq!(result.stats[1].provider, "bing");
    assert_eq!(result.stats[1].status, "ok");
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].source, "bing");
    assert_eq!(result.hits[0].name_match, Some(false));
}

#[tokio::test]
async fn bing_and_ddg_set_name_match_and_rank_matching_first() {
    let images = [
        "https://images.example.org/first.jpg",
        "https://images.example.org/second.jpg",
        "https://images.example.org/third.jpg",
    ];
    let body = page(&[
        item(
            images[0],
            "https://www.example.org/first",
            "Gran Canaria Roque photo",
            "Gran Canaria Roque landscape",
        ),
        item(
            images[1],
            "https://www.example.org/second",
            "Roque Nublo Gran Canaria",
            "Roque Nublo landmark",
        ),
        item(
            images[2],
            "https://www.example.org/third",
            "Gran Canaria mountain view",
            "Gran Canaria Roque view",
        ),
    ]);
    let server = TestServer::start(move |request| {
        if request.path.starts_with("/bing?") {
            HttpResponse::new(200, body.clone())
        } else if request.path.starts_with("/ddg?") {
            HttpResponse::new(200, "vqd=\"4-12345\"")
        } else {
            let results: Vec<Value> = images
                .iter()
                .enumerate()
                .map(|(index, image)| {
                    json!({
                        "image": image,
                        "url": format!("https://www.example.org/ddg/{index}"),
                        "title": if index == 2 {
                            "Roque Nublo Gran Canaria"
                        } else {
                            "Gran Canaria Roque photo"
                        },
                        "width": 1600,
                        "height": 900
                    })
                })
                .collect();
            HttpResponse::new(200, json!({"results": results}).to_string())
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(7_400_000);
    let urls: Vec<String> = images.iter().map(|url| url.to_string()).collect();
    let downloader = MapDownloader::new(images_for(&urls));
    let engine = make_engine(cache, clock, downloader, &server);

    let bing = bing_search(
        &engine,
        "Roque Nublo Gran Canaria",
        true,
        Some("Roque Nublo"),
    )
    .await;
    assert_eq!(bing.status, "ok", "{:?}", bing.error);
    assert_eq!(bing.hits.len(), 3, "Bing never drops for name match");
    assert_eq!(bing.hits[0].url, images[1]);
    assert_eq!(bing.hits[0].name_match, Some(true));
    assert_eq!(bing.hits[1].name_match, Some(false));
    assert_eq!(bing.hits[2].name_match, Some(false));

    let ddg = ddg_search(
        &engine,
        "Roque Nublo Gran Canaria",
        true,
        Some("Roque Nublo"),
    )
    .await;
    assert_eq!(ddg.status, "ok", "{:?}", ddg.error);
    assert_eq!(ddg.hits.len(), 3);
    assert_eq!(ddg.hits[0].url, images[2]);
    assert_eq!(ddg.hits[0].name_match, Some(true));
    assert_eq!(ddg.hits[1].name_match, Some(false));
    assert_eq!(ddg.hits[2].name_match, Some(false));
}

#[tokio::test]
async fn pool_tries_engines_in_order_and_stops_at_an_answer() {
    let bing_body = page(&[item(
        "https://images.example.org/bing.jpg",
        "https://www.example.org/bing",
        "Roque Nublo Gran Canaria",
        "Roque Nublo",
    )]);
    let counts = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
    let log = counts.clone();
    let server = TestServer::start(move |request| {
        let path = request.path.split('?').next().unwrap_or("").to_owned();
        *log.lock().unwrap().entry(path).or_default() += 1;
        if request.path.starts_with("/bing?") {
            HttpResponse::new(200, bing_body.clone())
        } else if request.path.starts_with("/yandex?") {
            HttpResponse::new(
                200,
                yandex_page(vec![(
                    "a".into(),
                    yandex_item(
                        0,
                        "https://images.example.org/yandex.jpg",
                        "https://www.example.org/yandex",
                        "Roque Nublo",
                        "Roque Nublo",
                    ),
                )]),
            )
        } else if request.path.starts_with("/ddg?") {
            HttpResponse::new(200, "vqd=\"4-12345\"")
        } else {
            HttpResponse::new(
                200,
                json!({"results":[{
                    "image":"https://images.example.org/ddg.jpg",
                    "url":"https://www.example.org/ddg",
                    "title":"Roque Nublo",
                    "width":1600,"height":900
                }]})
                .to_string(),
            )
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(8_000_000);
    let downloader = MapDownloader::new(HashMap::from([(
        "https://images.example.org/bing.jpg".to_owned(),
        jpeg_bytes(1600, 900),
    )]));
    let engine = make_engine(cache, clock, downloader, &server);
    let result = pool_search(
        &engine,
        &["bing", "yandex", "duckduckgo"],
        false,
        "Roque Nublo",
        true,
        None,
    )
    .await;
    assert_eq!(result.status, "ok", "{:?}", result.error);
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].source, "bing");
    assert_eq!(result.stats.len(), 1);
    assert_eq!(result.stats[0].provider, "bing");
    let counts = counts.lock().unwrap();
    assert_eq!(counts.get("/bing").copied(), Some(1));
    assert_eq!(counts.get("/yandex").copied(), None);
    assert_eq!(counts.get("/ddg").copied(), None);
}

#[tokio::test]
async fn pool_falls_back_on_each_failure_kind() {
    for kind in ["blocked", "poisoned", "suspended", "error", "timeout"] {
        let bing_calls = Arc::new(AtomicUsize::new(0));
        let count = bing_calls.clone();
        let kind_for_server = kind.to_owned();
        let yandex_body = yandex_page(vec![(
            "a".into(),
            yandex_item(
                0,
                "https://images.example.org/yandex.jpg",
                "https://www.example.org/yandex",
                "Roque Nublo Gran Canaria",
                "Roque Nublo",
            ),
        )]);
        let server = TestServer::start(move |request| {
            if request.path.starts_with("/bing?") {
                count.fetch_add(1, Ordering::Relaxed);
                match kind_for_server.as_str() {
                    "blocked" => HttpResponse::new(403, "no"),
                    "poisoned" => HttpResponse::new(
                        200,
                        page(&[
                            item(
                                "https://images.example.org/logo1.png",
                                "https://founder.example.org/a",
                                "OpenAI logo",
                                "Company logo",
                            ),
                            item(
                                "https://images.example.org/logo2.png",
                                "https://buzzer.example.org/b",
                                "OpenAI logo mark",
                                "News logo",
                            ),
                            item(
                                "https://images.example.org/logo3.png",
                                "https://logos.example.org/c",
                                "OpenAI wordmark",
                                "Vector logo",
                            ),
                        ]),
                    ),
                    "error" => HttpResponse::new(500, "oops"),
                    "timeout" => {
                        std::thread::sleep(Duration::from_millis(200));
                        HttpResponse::new(200, "")
                    }
                    _ => HttpResponse::new(200, ""),
                }
            } else {
                HttpResponse::new(200, yandex_body.clone())
            }
        });
        let cache = CacheStore::open_in_memory().unwrap();
        let (clock, now) = clock_at(8_100_000);
        if kind == "suspended" {
            let until = now.load(Ordering::Relaxed) + 300;
            cache
                .put_kv(
                    "web_images:bing:state",
                    &json!({"blocks_in_a_row": 1, "poison_streak": 0, "suspended_until": until})
                        .to_string(),
                    3600,
                )
                .await;
        }
        let downloader = MapDownloader::new(HashMap::from([(
            "https://images.example.org/yandex.jpg".to_owned(),
            jpeg_bytes(1600, 900),
        )]));
        let engine =
            make_engine_timeout(cache, clock, downloader, &server, Duration::from_millis(40));
        let result = pool_search(
            &engine,
            &["bing", "yandex"],
            false,
            "Roque Nublo",
            true,
            None,
        )
        .await;
        assert_eq!(result.stats.len(), 2, "{kind}: {:?}", result.stats);
        assert_eq!(result.stats[0].provider, "bing");
        assert_eq!(
            result.stats[0].status, kind,
            "{kind}: {:?}",
            result.stats[0]
        );
        assert_eq!(result.stats[1].provider, "yandex");
        assert_eq!(result.stats[1].status, "ok");
        assert_eq!(result.hits.len(), 1, "{kind}");
        assert_eq!(result.hits[0].source, "yandex");
        if kind == "suspended" {
            assert_eq!(
                bing_calls.load(Ordering::Relaxed),
                0,
                "suspended skips the request"
            );
        } else {
            assert_eq!(bing_calls.load(Ordering::Relaxed), 1, "{kind}");
        }
    }
}

#[tokio::test]
async fn pool_both_engines_blocked_reports_each_and_no_hits() {
    let server = TestServer::start(move |request| {
        if request.path.starts_with("/yandex?") {
            HttpResponse::new(200, "<html>showcaptcha</html>")
        } else {
            HttpResponse::new(403, "no")
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(8_200_000);
    let engine = make_engine(cache, clock, empty_downloader(), &server);
    let result = pool_search(
        &engine,
        &["bing", "yandex"],
        false,
        "Roque Nublo",
        true,
        None,
    )
    .await;
    assert!(result.hits.is_empty());
    assert_eq!(result.stats.len(), 2);
    assert_eq!(result.stats[0].provider, "bing");
    assert_eq!(result.stats[0].status, "blocked");
    assert_eq!(result.stats[1].provider, "yandex");
    assert_eq!(result.stats[1].status, "blocked");
    assert!(result.stats.iter().all(|stat| {
        stat.error
            .as_deref()
            .unwrap()
            .contains("suspended for 300s")
    }));
}

#[tokio::test]
async fn rotation_persists_across_engine_instances() {
    let counts = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
    let log = counts.clone();
    let bing_body = page(&[item(
        "https://images.example.org/bing.jpg",
        "https://www.example.org/bing",
        "Roque Nublo Gran Canaria",
        "Roque Nublo",
    )]);
    let yandex_body = yandex_page(vec![(
        "a".into(),
        yandex_item(
            0,
            "https://images.example.org/yandex.jpg",
            "https://www.example.org/yandex",
            "Roque Nublo Gran Canaria",
            "Roque Nublo",
        ),
    )]);
    let server = TestServer::start(move |request| {
        let path = request.path.split('?').next().unwrap_or("").to_owned();
        *log.lock().unwrap().entry(path).or_default() += 1;
        if request.path.starts_with("/bing?") {
            HttpResponse::new(200, bing_body.clone())
        } else {
            HttpResponse::new(200, yandex_body.clone())
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(8_300_000);
    let downloader = MapDownloader::new(HashMap::from([
        (
            "https://images.example.org/bing.jpg".to_owned(),
            jpeg_bytes(1600, 900),
        ),
        (
            "https://images.example.org/yandex.jpg".to_owned(),
            jpeg_bytes(1600, 900),
        ),
    ]));
    for expected in ["bing", "yandex", "bing"] {
        let engine = make_engine(cache.clone(), clock.clone(), downloader.clone(), &server);
        let result = pool_search(
            &engine,
            &["bing", "yandex"],
            true,
            "Roque Nublo",
            true,
            None,
        )
        .await;
        assert_eq!(result.status, "ok", "{:?}", result.error);
        assert_eq!(result.hits.len(), 1);
        assert_eq!(result.hits[0].source, expected);
    }
    let counts = counts.lock().unwrap();
    assert_eq!(counts.get("/bing").copied(), Some(2));
    assert_eq!(counts.get("/yandex").copied(), Some(1));
}

#[tokio::test]
async fn single_engine_sources_do_not_fall_back() {
    let bing_calls = Arc::new(AtomicUsize::new(0));
    let count = bing_calls.clone();
    let server = TestServer::start(move |request| {
        if request.path.starts_with("/bing?") {
            count.fetch_add(1, Ordering::Relaxed);
            HttpResponse::new(
                200,
                page(&[item(
                    "https://images.example.org/bing.jpg",
                    "https://www.example.org/bing",
                    "Roque Nublo Gran Canaria",
                    "Roque Nublo",
                )]),
            )
        } else {
            HttpResponse::new(202, "challenge")
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(8_400_000);
    let engine = make_engine(cache, clock, empty_downloader(), &server);
    let ddg = ddg_search(&engine, "Roque Nublo", true, None).await;
    assert_eq!(ddg.status, "blocked");
    assert!(ddg.hits.is_empty());
    assert_eq!(ddg.stats.len(), 1);
    assert_eq!(ddg.stats[0].provider, "duckduckgo");
    assert_eq!(bing_calls.load(Ordering::Relaxed), 0);

    let server = TestServer::start(move |_| HttpResponse::new(429, "slow"));
    let engine = make_engine(
        CacheStore::open_in_memory().unwrap(),
        clock_at(8_400_001).0,
        empty_downloader(),
        &server,
    );
    let bing = bing_search(&engine, "Roque Nublo", true, None).await;
    assert_eq!(bing.status, "blocked");
    assert!(bing.hits.is_empty());
    assert_eq!(bing.stats.len(), 1);
    assert_eq!(bing.stats[0].provider, "bing");
}

#[tokio::test]
async fn per_engine_suspension_is_shared_and_independent() {
    let bing_calls = Arc::new(AtomicUsize::new(0));
    let count = bing_calls.clone();
    let server = TestServer::start(move |request| {
        if request.path.starts_with("/bing?") {
            count.fetch_add(1, Ordering::Relaxed);
            HttpResponse::new(403, "no")
        } else {
            HttpResponse::new(
                200,
                yandex_page(vec![(
                    "a".into(),
                    yandex_item(
                        0,
                        "https://images.example.org/yandex.jpg",
                        "https://www.example.org/yandex",
                        "Roque Nublo Gran Canaria",
                        "Roque Nublo",
                    ),
                )]),
            )
        }
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, now) = clock_at(9_000_000);
    let downloader = MapDownloader::new(HashMap::from([(
        "https://images.example.org/yandex.jpg".to_owned(),
        jpeg_bytes(1600, 900),
    )]));
    let engine = make_engine(cache.clone(), clock.clone(), downloader.clone(), &server);
    let first = pool_search(
        &engine,
        &["bing", "yandex"],
        false,
        "Roque Nublo",
        true,
        None,
    )
    .await;
    assert_eq!(first.hits[0].source, "yandex");
    assert_eq!(first.stats.len(), 2);
    assert_eq!(first.stats[0].status, "blocked");
    assert_eq!(bing_calls.load(Ordering::Relaxed), 1);

    let engine2 = make_engine(cache.clone(), clock.clone(), downloader, &server);
    let second = pool_search(
        &engine2,
        &["bing", "yandex"],
        false,
        "Roque Nublo",
        true,
        None,
    )
    .await;
    assert_eq!(second.hits[0].source, "yandex");
    assert_eq!(second.stats.len(), 2);
    assert_eq!(second.stats[0].provider, "bing");
    assert_eq!(second.stats[0].status, "suspended");
    assert_eq!(
        bing_calls.load(Ordering::Relaxed),
        1,
        "suspended skips request"
    );
    now.fetch_add(301, Ordering::Relaxed);
}

#[test]
fn image_formats_and_shape_limits() {
    let jpeg = image_info(&jpeg_bytes(1600, 900)).unwrap();
    assert_eq!(
        jpeg,
        ImageInfo {
            mime: "image/jpeg",
            width: 1600,
            height: 900
        }
    );
    let png = image_info(&png_bytes(800, 600)).unwrap();
    assert_eq!(
        png,
        ImageInfo {
            mime: "image/png",
            width: 800,
            height: 600
        }
    );
    let webp = image_info(&webp_bytes(1200, 800)).unwrap();
    assert_eq!(
        webp,
        ImageInfo {
            mime: "image/webp",
            width: 1200,
            height: 800
        }
    );
    assert!(image_info(b"GIF89a").is_none());
    assert!(image_info(b"\xff\xd8\xff\xd9").is_none());
    assert!(image_info(b"\x89PNG\r\n\x1a\nshort").is_none());
    assert!(image_info(b"RIFF....WEBPVP8Xshort").is_none());

    assert!(acceptable_shape(300, 200));
    assert!(!acceptable_shape(299, 200));
    assert!(!acceptable_shape(300, 199));
    assert!(acceptable_shape(4000, 3000));
    assert!(!acceptable_shape(4000, 3001));
    assert!(acceptable_shape(900, 300));
    assert!(!acceptable_shape(901, 300));
    assert!(acceptable_shape(300, 660));
    assert!(!acceptable_shape(300, 661));
}

#[tokio::test]
async fn verification_fills_formats_and_drops_bad_shapes_and_non_images() {
    let candidates = [
        ("https://images.example.org/a.jpg", jpeg_bytes(1600, 900)),
        ("https://images.example.org/b.png", png_bytes(800, 600)),
        ("https://images.example.org/c.webp", webp_bytes(1200, 800)),
        ("https://images.example.org/small.jpg", jpeg_bytes(200, 200)),
        ("https://images.example.org/wide.jpg", jpeg_bytes(901, 300)),
        ("https://images.example.org/tall.jpg", jpeg_bytes(300, 661)),
        (
            "https://images.example.org/many.jpg",
            jpeg_bytes(4000, 3001),
        ),
        (
            "https://images.example.org/text.jpg",
            b"not an image".to_vec(),
        ),
    ];
    let items: Vec<String> = candidates
        .iter()
        .enumerate()
        .map(|(index, (url, _))| {
            item(
                url,
                &format!("https://www.example.org/place/{index}"),
                "Kyoto temple photo",
                "Kyoto temple",
            )
        })
        .collect();
    let body = page(&items);
    let server = TestServer::start(move |_| HttpResponse::new(200, body.clone()));
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(5_000_000);
    let images: HashMap<String, Vec<u8>> = candidates
        .into_iter()
        .map(|(url, bytes)| (url.to_owned(), bytes))
        .collect();
    let downloader = MapDownloader::new(images);
    let engine = make_engine(cache, clock, downloader, &server);
    let result = bing_search(&engine, "Kyoto temples", true, None).await;
    assert_eq!(result.status, "ok", "{:?}", result.error);
    assert_eq!(result.hits.len(), 3, "{:?}", result.hits);
    assert_eq!(result.hits[0].mime_type.as_deref(), Some("image/jpeg"));
    assert_eq!(result.hits[1].mime_type.as_deref(), Some("image/png"));
    assert_eq!(result.hits[2].mime_type.as_deref(), Some("image/webp"));
    assert_eq!(result.hits[0].width, Some(1600));
    assert_eq!(result.hits[1].height, Some(600));
    assert_eq!(result.hits[2].width, Some(1200));
}

#[tokio::test]
async fn ssrf_refusal_of_private_image_host() {
    let body = page(&[
        item(
            "https://10.0.0.8/a.jpg",
            "https://www.example.org/private",
            "Kyoto temple",
            "Kyoto temple",
        ),
        item(
            "https://127.0.0.1/b.jpg",
            "https://www.example.org/loopback",
            "Kyoto temple",
            "Kyoto temple",
        ),
        item(
            "https://[::1]/c.jpg",
            "https://www.example.org/v6",
            "Kyoto temple",
            "Kyoto temple",
        ),
        item(
            "https://images.example.org/ok.jpg",
            "https://www.example.org/ok",
            "Kyoto temple",
            "Kyoto temple",
        ),
    ]);
    let server = TestServer::start(move |_| HttpResponse::new(200, body.clone()));
    let endpoint = server.url("/bing");
    let raw = bing::fetch(
        &Client::new(),
        &endpoint,
        "Kyoto temple",
        TokioInstant::now() + Duration::from_secs(5),
        Duration::from_secs(2),
        "en-US",
    )
    .await
    .unwrap();
    let (candidates, _) = validate_items(raw);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].image_url, "https://images.example.org/ok.jpg");

    let mut cfg = pirgano_core::PirganoConfig::default();
    cfg.fetch.allow_private_ips = false;
    let fetcher = Fetcher::new(Arc::new(cfg), CacheStore::open_in_memory().unwrap()).unwrap();
    for raw in [
        "https://10.0.0.8/a.jpg",
        "https://127.0.0.1/b.jpg",
        "http://example.org/a.jpg",
    ] {
        let url = Url::parse(raw).unwrap();
        let error = fetcher
            .fetch_guarded_media(&url, MAX_IMAGE_BYTES)
            .await
            .unwrap_err();
        assert!(
            matches!(error, PirganoError::SsrfBlocked(_)),
            "{raw}: {error}"
        );
    }
}

#[test]
fn relevance_mismatch_script_guard_comes_from_poisoning() {
    let raw_hits: Vec<RawHit> = vec![
        RawHit::simple(
            "https://images.example.jp/shop1.jpg".into(),
            "麺屋 K 奈良店".into(),
            "奈良 ラーメン".into(),
            None,
        ),
        RawHit::simple(
            "https://images.example.jp/shop2.jpg".into(),
            "麺屋 K 近鉄奈良".into(),
            "奈良 ラーメン".into(),
            None,
        ),
        RawHit::simple(
            "https://images.example.jp/shop3.jpg".into(),
            "麺屋 K 三条".into(),
            "奈良 ラーメン".into(),
            None,
        ),
    ];
    assert!(!looks_poisoned("Menya K Nara", &raw_hits));
}
