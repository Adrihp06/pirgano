use super::*;
use crate::providers::RawHit;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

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
    format!("<a class=\"iusc\" m=\"{}\" href=\"#\"></a>", escape_attr(&payload))
}

fn page(items: &[String]) -> String {
    format!("<div>{}</div>", items.join(""))
}

fn jpeg_bytes(width: u32, height: u32) -> Vec<u8> {
    let w = (width as u16).to_be_bytes();
    let h = (height as u16).to_be_bytes();
    vec![
        0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, h[0], h[1], w[0], w[1], 0x01, 0x01, 0x11,
        0x00, 0xFF, 0xD9,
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

fn make_engine(
    cache: CacheStore,
    clock: Arc<dyn Clock>,
    downloader: Arc<dyn ImageDownloader>,
    server: &TestServer,
) -> BingImages {
    BingImages::for_test(
        cache,
        clock,
        downloader,
        server.url("/images/async"),
    )
}

#[test]
fn parses_entities_dedupes_and_filters_hosts() {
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
    let parsed = parse_page(&html);
    assert!(parsed.has_results);
    assert_eq!(parsed.candidates.len(), 1, "{:?}", parsed.candidates);
    let candidate = &parsed.candidates[0];
    assert_eq!(candidate.image_url, "https://images.example.org/one.jpg?a=1&b=2");
    assert_eq!(
        candidate.page_url,
        "https://www.example.org/place?x=1&y=2"
    );
    assert_eq!(candidate.title, "Kyoto <temple> & \"garden\"");
    assert_eq!(candidate.alt.as_deref(), Some("A temple photo"));
    assert!(parsed.urls.contains(&"https://images.example.org/one.jpg?a=1&b=2".to_owned()));
    assert!(!parse_page("<html><body>No results</body></html>").has_results);
    let bad_json = r##"<a m="{not json}" href="#">"##;
    let parsed_bad = parse_page(bad_json);
    assert!(parsed_bad.has_results);
    assert!(parsed_bad.candidates.is_empty());
    assert_eq!(html_unescape("&#34;&#x22;&amp;&lt;&gt;&#39;"), "\"\"&<>'");
}

#[tokio::test]
async fn request_params_headers_and_hit_fields() {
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
        log.lock().unwrap().push((
            request.path.clone(),
            request.header("user-agent").unwrap_or("").to_owned(),
            request.header("accept-language").unwrap_or("").to_owned(),
        ));
        HttpResponse::new(200, body.clone()).header("Content-Type", "text/html")
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(10_000);
    let downloader = MapDownloader::new(HashMap::from([(
        image.to_owned(),
        jpeg_bytes(1600, 900),
    )]));
    let engine = make_engine(cache, clock, downloader.clone(), &server);
    let outcome = engine.search("Kyoto temples").await;
    assert_eq!(outcome.status, "ok", "{:?}", outcome.error);
    assert_eq!(outcome.hits.len(), 1);
    let hit = &outcome.hits[0];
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
    assert_eq!(downloader.calls(), 1);

    let (path, ua, lang) = seen.lock().unwrap()[0].clone();
    assert!(path.starts_with("/images/async?"), "{path}");
    assert!(path.contains("q=Kyoto"), "{path}");
    assert!(path.contains("first=0"), "{path}");
    assert!(path.contains("count=35"), "{path}");
    assert!(path.contains("mmasync=1"), "{path}");
    assert!(path.contains("mkt=en-US"), "{path}");
    assert!(path.contains("setlang=en"), "{path}");
    assert!(ua.contains("Chrome/141"), "{ua}");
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
    assert_eq!(engine.search("   ").await.status, "skipped");
    let long = "x".repeat(MAX_QUERY_CHARS + 1);
    let outcome = engine.search(&long).await;
    assert_eq!(outcome.status, "skipped");
    assert!(outcome.error.unwrap().contains("200"));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn each_block_type_suspends_at_once() {
    for kind in ["403", "429", "503", "redirect", "oversized", "empty"] {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let kind_for_server = kind.to_owned();
        let server = TestServer::start(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            match kind_for_server.as_str() {
                "403" => HttpResponse::new(403, "no"),
                "429" => HttpResponse::new(429, "slow down"),
                "503" => HttpResponse::new(503, "unavailable"),
                "redirect" => HttpResponse::new(302, "")
                    .header("Location", "https://www.bing.com/captcha"),
                "oversized" => HttpResponse::new(200, vec![b'x'; MAX_PAGE_BYTES + 1]),
                _ => HttpResponse::new(200, "<html><body>Something went wrong</body></html>"),
            }
        });
        let cache = CacheStore::open_in_memory().unwrap();
        let (clock, now) = clock_at(50_000);
        let engine = make_engine(cache.clone(), clock, empty_downloader(), &server);
        let outcome = engine.search("Kyoto temples").await;
        assert_eq!(outcome.status, "blocked", "{kind}: {:?}", outcome.error);
        assert!(outcome.hits.is_empty());
        let error = outcome.error.unwrap_or_default();
        assert!(error.contains("suspended for 300s"), "{kind}: {error}");
        assert_eq!(calls.load(Ordering::Relaxed), 1, "{kind}");

        now.fetch_add(1, Ordering::Relaxed);
        let skipped = engine.search("Kyoto temples").await;
        assert_eq!(skipped.status, "suspended", "{kind}");
        assert!(
            skipped.error.unwrap_or_default().contains("299s"),
            "{kind}: remaining seconds reported"
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1, "{kind}");
    }
}

#[tokio::test]
async fn page_with_only_refused_items_is_not_a_block() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let body = page(&[
        item("https://10.0.0.8/a.jpg", "https://www.example.org/p", "A", "A"),
        item(
            "https://th.bing.com/th/id/a",
            "https://www.example.org/p",
            "B",
            "B",
        ),
    ]);
    let server = TestServer::start(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
        HttpResponse::new(200, body.clone())
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(1_000);
    let engine = make_engine(cache, clock, empty_downloader(), &server);
    let outcome = engine.search("Kyoto temples").await;
    assert_eq!(outcome.status, "ok", "{:?}", outcome.error);
    assert!(outcome.hits.is_empty());
    let second = engine.search("Kyoto temples").await;
    assert_eq!(second.status, "ok");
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
    let server = TestServer::start(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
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
    let first = engine.search("Kyoto temples").await;
    assert_eq!(first.status, "blocked");
    assert!(first.error.unwrap().contains("suspended for 300s"));
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    now.fetch_add(301, Ordering::Relaxed);
    let engine2 = make_engine(cache.clone(), clock.clone(), downloader.clone(), &server);
    let second = engine2.search("Kyoto temples").await;
    assert_eq!(second.status, "blocked");
    assert!(second.error.unwrap().contains("suspended for 1800s"));
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    now.fetch_add(1_801, Ordering::Relaxed);
    let engine3 = make_engine(cache.clone(), clock.clone(), downloader.clone(), &server);
    let third = engine3.search("Kyoto temples").await;
    assert_eq!(third.status, "blocked");
    assert!(third.error.unwrap().contains("suspended for 7200s"));
    assert_eq!(calls.load(Ordering::Relaxed), 3);

    now.fetch_add(7_201, Ordering::Relaxed);
    good.store(true, Ordering::Relaxed);
    let engine4 = make_engine(cache.clone(), clock.clone(), downloader.clone(), &server);
    let ok = engine4.search("Kyoto temples").await;
    assert_eq!(ok.status, "ok", "{:?}", ok.error);
    assert_eq!(ok.hits.len(), 3);
    assert_eq!(calls.load(Ordering::Relaxed), 4);

    good.store(false, Ordering::Relaxed);
    let after_reset = engine4.search("Kyoto temples").await;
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
    let server = TestServer::start(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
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
    let first = engine.search("Kyoto temples").await;
    assert_eq!(first.status, "poisoned");
    assert!(first.hits.is_empty());
    let first_error = first.error.unwrap();
    assert!(first_error.contains("1/3"), "{first_error}");
    assert!(!first_error.contains("suspended"), "{first_error}");
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    let second = engine.search("Kyoto temples").await;
    assert_eq!(second.status, "poisoned");
    let second_error = second.error.unwrap();
    assert!(second_error.contains("2/3"), "{second_error}");
    assert!(!second_error.contains("suspended"), "{second_error}");
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    let engine2 = make_engine(cache.clone(), clock.clone(), downloader.clone(), &server);
    let third = engine2.search("Kyoto temples").await;
    assert_eq!(third.status, "poisoned");
    let third_error = third.error.unwrap();
    assert!(third_error.contains("suspended for 300s"), "{third_error}");
    assert_eq!(calls.load(Ordering::Relaxed), 3);

    let skipped = engine2.search("Kyoto temples").await;
    assert_eq!(skipped.status, "suspended");
    assert_eq!(calls.load(Ordering::Relaxed), 3);

    now.fetch_add(301, Ordering::Relaxed);
    decoy.store(false, Ordering::Relaxed);
    let ok = engine2.search("Kyoto temples").await;
    assert_eq!(ok.status, "ok", "{:?}", ok.error);
    assert_eq!(ok.hits.len(), 3);
    assert_eq!(calls.load(Ordering::Relaxed), 4);

    decoy.store(true, Ordering::Relaxed);
    let after_good = engine2.search("Kyoto temples").await;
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
    let outcome = engine.search("Menya K Nara").await;
    assert_eq!(outcome.status, "ok", "{:?}", outcome.error);
    assert_eq!(outcome.hits.len(), 3);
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
    let first = engine.search("Menya K").await;
    assert_eq!(first.status, "ok", "{:?}", first.error);
    assert_eq!(first.hits.len(), 3);
    let second = engine.search("Menya K Nara").await;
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
    shared_urls.extend(
        (0..3).map(|index| format!("https://images.example.org/roque{index}.jpg")),
    );
    let overlap_body = page(&[
        item(
            &shared_urls[0],
            "https://www.example.org/roque/0",
            "Roque Nublo Gran Canaria",
            "Roque Nublo rock",
        ),
        item(
            &shared_urls[1],
            "https://www.example.org/roque/1",
            "Roque Nublo Gran Canaria",
            "Roque Nublo rock",
        ),
        item(
            &shared_urls[2],
            "https://www.example.org/roque/2",
            "Roque Nublo Gran Canaria",
            "Roque Nublo rock",
        ),
        item(
            &shared_urls[3],
            "https://www.example.org/roque/3",
            "Roque Nublo Gran Canaria",
            "Roque Nublo rock",
        ),
        item(
            &shared_urls[4],
            "https://www.example.org/roque/4",
            "Roque Nublo Gran Canaria",
            "Roque Nublo rock",
        ),
        item(
            &shared_urls[5],
            "https://www.example.org/roque/5",
            "Roque Nublo Gran Canaria",
            "Roque Nublo rock",
        ),
        item(
            &shared_urls[6],
            "https://www.example.org/roque/6",
            "Roque Nublo Gran Canaria",
            "Roque Nublo rock",
        ),
        item(
            &shared_urls[7],
            "https://www.example.org/roque/7",
            "Roque Nublo Gran Canaria",
            "Roque Nublo rock",
        ),
    ]);
    let bodies = Arc::new(Mutex::new(vec![previous_body, overlap_body]));
    let server = TestServer::start(move |_| {
        let mut bodies = bodies.lock().unwrap();
        HttpResponse::new(200, bodies.remove(0))
    });
    let cache = CacheStore::open_in_memory().unwrap();
    let (clock, _) = clock_at(4_000_000);
    let downloader = MapDownloader::new(images_for(&previous_urls));
    let engine = make_engine(cache, clock, downloader, &server);
    let first = engine.search("Kyoto temples").await;
    assert_eq!(first.status, "ok", "{:?}", first.error);
    let second = engine.search("Roque Nublo Gran Canaria").await;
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
async fn weak_fingerprint_overlap_is_not_flagged() {
    let previous_urls: Vec<String> = (0..10)
        .map(|index| format!("https://images.example.org/kyoto{index}.jpg"))
        .collect();
    let previous_body = page(&related_items("kyoto temple", 10, &previous_urls));
    // Three shared URLs out of ten is below half of the smaller set.
    let mut current_urls = previous_urls[..3].to_vec();
    current_urls.extend(
        (0..7).map(|index| format!("https://images.example.org/roque{index}.jpg")),
    );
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
    let first = engine.search("Kyoto temples").await;
    assert_eq!(first.status, "ok", "{:?}", first.error);
    let second = engine.search("Roque Nublo Gran Canaria").await;
    assert_eq!(second.status, "ok", "{:?}", second.error);
    assert_eq!(second.hits.len(), 8);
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
        ("https://images.example.org/many.jpg", jpeg_bytes(4000, 3001)),
        ("https://images.example.org/text.jpg", b"not an image".to_vec()),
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
    let outcome = engine.search("Kyoto temples").await;
    assert_eq!(outcome.status, "ok", "{:?}", outcome.error);
    assert_eq!(outcome.hits.len(), 3, "{:?}", outcome.hits);
    assert_eq!(outcome.hits[0].mime_type.as_deref(), Some("image/jpeg"));
    assert_eq!(outcome.hits[1].mime_type.as_deref(), Some("image/png"));
    assert_eq!(outcome.hits[2].mime_type.as_deref(), Some("image/webp"));
    assert_eq!(outcome.hits[0].width, Some(1600));
    assert_eq!(outcome.hits[1].height, Some(600));
    assert_eq!(outcome.hits[2].width, Some(1200));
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
    let parsed = parse_page(&body);
    assert_eq!(parsed.candidates.len(), 1);
    assert_eq!(
        parsed.candidates[0].image_url,
        "https://images.example.org/ok.jpg"
    );

    let mut cfg = pirgano_core::PirganoConfig::default();
    cfg.fetch.allow_private_ips = false;
    let fetcher = Fetcher::new(
        Arc::new(cfg),
        CacheStore::open_in_memory().unwrap(),
    )
    .unwrap();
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
