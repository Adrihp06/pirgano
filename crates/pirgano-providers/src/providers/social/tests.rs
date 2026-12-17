use super::*;
use crate::router::route_providers;
use pirgano_core::Freshness;

#[test]
fn explicit_only_including_all() {
    let names = [
        "youtube",
        "instagram",
        "reddit",
        "tiktok",
        "social_local",
        "people",
        "pages",
        "discussions",
        "wikipedia",
        "custom",
    ];
    let route = |cat, providers: &[String], exclude: &[String]| {
        route_providers(
            &["rust".into()],
            cat,
            Freshness::Any,
            providers,
            exclude,
            &names,
            &[],
        )
    };
    assert_eq!(
        route(
            SearchCategory::Auto,
            &["social".into(), "tiktok".into()],
            &["REDDIT".into()]
        ),
        ["youtube", "tiktok", "instagram"]
    );
    assert_eq!(
        route(SearchCategory::Auto, &["social_local".into()], &[]),
        ["social_local"]
    );
    for provider in ["people", "pages", "discussions"] {
        assert_eq!(
            route(SearchCategory::Auto, &[provider.into()], &[]),
            [provider]
        );
    }
    for category in [
        SearchCategory::Auto,
        SearchCategory::General,
        SearchCategory::All,
    ] {
        assert_eq!(route(category, &[], &[]), ["wikipedia", "custom"]);
    }
    assert_eq!(
        route(
            SearchCategory::Auto,
            &["YouTube".into(), "reddit".into()],
            &["REDDIT".into()]
        ),
        ["youtube"]
    );
}

#[test]
fn fixed_origins_and_safe_params() {
    for s in [Youtube, Reddit, Instagram, Tiktok] {
        for q in [
            "https://127.0.0.1/",
            "https://www.youtube.com.evil/watch?v=abc",
            "http://www.tiktok.com/@a/video/1",
            "https://www.instagram.com:8000/p/a",
            "https://abc@www.instagram.com/p/a",
        ] {
            assert!(s.target(q).is_none());
        }
    }
    let url = Youtube.target("a + b&sp=123").unwrap();
    assert_eq!(url.query_pairs().count(), 1);
    assert_eq!(url.query_pairs().next().unwrap().1, "a + b&sp=123");
    assert!(Instagram.target("@../bad").is_none());
    assert!(Tiktok.target("@..").is_none());
    assert_eq!(
        Instagram.target("senderismo Tenerife").unwrap().path(),
        "/popular/senderismo-tenerife/"
    );
    assert_eq!(Reddit.target("r/rust").unwrap().path(), "/r/rust/");
}

#[test]
fn instagram_public_metadata_needs_matching_page() {
    let html = r#"<link rel="canonical" href="https://www.instagram.com/nasa/"><meta property="og:title" content="NASA (&#64;nasa)"><meta property="og:description" content="Public &amp; open">"#;
    let hits = pages::parse(Instagram, &Instagram.target("@nasa").unwrap(), html, 5);
    assert_eq!(hits[0].title, "NASA (@nasa)");
    assert_eq!(
        hits[0].social.as_ref().unwrap().author.as_deref(),
        Some("@nasa")
    );
    assert_eq!(hits[0].snippet, "Public & open");
    assert!(pages::parse(Instagram, &Instagram.target("@other").unwrap(), html, 5).is_empty());
}

#[test]
fn tiktok_ignores_shell_and_wrong_account_and_reads_public_metrics() {
    let html = r#"<script id="__UNIVERSAL_DATA_FOR_REHYDRATION__" type="application/json">{"__DEFAULT_SCOPE__":{"webapp.user-detail":{"userInfo":{"user":{"uniqueId":"nasa","nickname":"NASA","signature":"Space"},"stats":{"videoCount":8}}},"webapp.video-detail":{"itemInfo":{"itemStruct":{"author":{"uniqueId":"nasa"},"id":"1234","desc":"Earth","createTime":"1700000000","stats":{"playCount":901}}}}}}</script>"#;
    let profile = pages::parse(Tiktok, &Tiktok.target("@nasa").unwrap(), html, 1);
    assert!(profile[0].snippet.contains("8 videos"));
    assert!(!profile[0].snippet.contains("followers"));
    assert!(pages::parse(Tiktok, &Tiktok.target("@other").unwrap(), html, 1).is_empty());
    let url = Tiktok
        .target("https://www.tiktok.com/@nasa/video/1234?foo=1")
        .unwrap();
    assert_eq!(pages::extract(Tiktok, &url, html, 1).1.unwrap().views, 901);
    assert!(
        pages::extract(Tiktok, &url, &html.replace("1234", "1235"), 1)
            .1
            .is_none()
    );
    let hits = pages::parse(Tiktok, &url, html, 1);
    assert_eq!(hits[0].snippet, "901 views");
    assert_eq!(hits[0].published_at.unwrap().timestamp(), 1700000000);
    for s in [Tiktok, Youtube, Instagram, Reddit] {
        assert!(pages::parse(s, &s.target("rust").unwrap(), "<title>Login</title>", 10).is_empty());
    }
}

#[test]
fn subreddit_and_thread_filter_unrelated_links() {
    let html = r#"<shreddit-post permalink="/r/rust/comments/abc/name/" post-title="Rust"></shreddit-post><a data-testid="post-title" href="https://evil.example/comments/title">Spam</a><shreddit-comment author="user" permalink="/r/rust/comments/abc/name/123/"><p slot="comment">Hi</p></shreddit-comment>"#;
    let hits = pages::parse(Reddit, &Reddit.target("r/rust").unwrap(), html, 5);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "Rust");
    let thread = Reddit.target(&hits[0].url).unwrap();
    let comments = pages::parse(Reddit, &thread, html, 5);
    assert_eq!(comments[1].snippet, "Hi");
    assert_eq!(pages::parse(Reddit, &thread, html, 1).len(), 1);
}

#[test]
fn fallback_filters_every_ranked_list_and_keeps_provenance() {
    let source = Social {
        site: Reddit,
        client: Client::new(),
        index_scope: String::new(),
        index: index::Index::new(&CacheStore::open_in_memory().unwrap()),
        gate: Gate::new(CacheStore::open_in_memory().unwrap(), "pirgano/0.1"),
        indexes: Vec::new(),
    };
    let q = ProviderQuery {
        query: "r/rust".into(),
        lang: "en".into(),
        lang_explicit: false,
        freshness: Freshness::Any,
        category: SearchCategory::General,
        near: None,
        limit: 10,
        deadline: None,
    };
    let raw = |u: &str| RawHit::simple(u.into(), "post".into(), String::new(), None);
    let valid = "https://www.reddit.com/r/rust/comments/123/abc/";
    let answer = ProviderAnswer {
        hits: vec![raw("https://reddit.com.evil/r/rust/comments/123/")],
        served_by: vec!["bing", "duckduckgo"],
        ranked_lists: vec![
            (
                "bing",
                vec![
                    raw("https://www.reddit.com/r/rusty/comments/abc/"),
                    raw("https://reddit.com.evil/r/rust/comments/123/"),
                ],
            ),
            (
                "duckduckgo",
                vec![raw("https://reddit.com/r/rust/"), raw(valid)],
            ),
        ],
    };
    let filtered = source.filter_index(answer, "web_engines", &q);
    assert_eq!(filtered.served_by, ["duckduckgo"]);
    assert_eq!(filtered.hits.len(), 1);
    assert_eq!(filtered.ranked_lists.len(), 1);
    assert_eq!(filtered.ranked_lists[0].1[0].url, valid);
}

#[test]
fn selected_channel_grid_only() {
    let item = serde_json::json!({"richItemRenderer":{"content":{"lockupViewModel":{"contentId":"0jjHnvAa_9-","contentType":"LOCKUP_CONTENT_TYPE_VIDEO","metadata":{"lockupMetadataViewModel":{"title":{"content":"Space"}}}}}}});
    let data = serde_json::json!({"metadata":{"channelMetadataRenderer":{"title":"NASA"}},"contents":{"twoColumnBrowseResultsRenderer":{"tabs":[{"tabRenderer":{"selected":true,"content":{"richGridRenderer":{"contents":[item]}}}}]}}});
    let html = format!("var ytInitialData = {data};");
    let hits = pages::parse(Youtube, &Youtube.target("@NASA").unwrap(), &html, 5);
    assert_eq!(hits[0].title, "Space");
    assert_eq!(
        hits[0].social.as_ref().unwrap().author.as_deref(),
        Some("NASA")
    );
}

#[test]
fn web_profile_works_with_no_indexes() {
    let mut cfg = pirgano_core::PirganoConfig::default();
    let web = &mut cfg.providers.web_engines;
    web.enabled = true;
    web.duckduckgo.enabled = false;
    web.bing.enabled = false;
    web.mwmbl.enabled = false;
    web.seznam.enabled = false;
    web.rightdao.enabled = false;
    let engine = crate::SearchEngine::web_only(
        Arc::new(cfg),
        pirgano_fetch::CacheStore::open_in_memory().unwrap(),
    )
    .unwrap();
    let local = vec![
        "social_local".to_owned(),
        "unknown".to_owned(),
        "youtube".to_owned(),
    ];
    assert!(engine.social_local_only(&local, &["youtube".into()]));
    assert!(engine.social_local_only(&local[..2], &[]));
    assert!(!engine.social_local_only(&local, &[]));
    assert_eq!(
        engine.available_providers(),
        [
            "youtube",
            "tiktok",
            "instagram",
            "reddit",
            "social_local",
            "people",
            "pages",
            "discussions"
        ]
    );
}

#[test]
fn indexed_search_only_keeps_content_urls() {
    let query = ProviderQuery {
        query: "rust".into(),
        lang: "en".into(),
        lang_explicit: false,
        freshness: Freshness::Any,
        category: SearchCategory::General,
        near: None,
        limit: 10,
        deadline: None,
    };
    for (site, valid, normalized, invalid) in [
        (
            Youtube,
            "/shorts/0jjHnvAa_9-?si=123",
            "/watch?v=0jjHnvAa_9-",
            vec![
                "/watch?v=bad",
                "/results?search_query=x",
                "/playlist?list=foo",
                "/@NASA",
            ],
        ),
        (
            Tiktok,
            "/@nasa/video/1234?track=1",
            "/@nasa/video/1234",
            vec!["/@nasa", "/tag/rust", "/@user/video/foo"],
        ),
        (
            Instagram,
            "/nasa/reel/ABC123/?utm_source=test",
            "/reel/ABC123/",
            vec!["/nasa/", "/popular/rust/", "/explore/", "/p/"],
        ),
    ] {
        let social = Social {
            site,
            client: Client::new(),
            index_scope: String::new(),
            index: index::Index::new(&CacheStore::open_in_memory().unwrap()),
            gate: Gate::new(CacheStore::open_in_memory().unwrap(), "pirgano/0.1"),
            indexes: vec![],
        };
        let base = format!("https://www.{}.com", site.name());
        let answer = ProviderAnswer {
            hits: invalid
                .into_iter()
                .chain([valid])
                .map(|path| {
                    RawHit::simple(
                        format!("{base}{path}"),
                        "title".into(),
                        "snippet".into(),
                        None,
                    )
                })
                .collect(),
            ..Default::default()
        };
        let filtered = social.filter_index(answer, "bing", &query);
        assert_eq!(filtered.hits.len(), 1);
        assert_eq!(filtered.hits[0].url, format!("{base}{normalized}"));
    }
}

// Use a local fixture server only at the internal transport boundary. Production
// targets are always rebuilt from the four fixed HTTPS origins.
async fn fixture(responses: Vec<String>) -> (Url, tokio::task::JoinHandle<Vec<String>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!(
        "http://{}/watch?v=0123456789A",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let task = tokio::spawn(async move {
        let mut lines = vec![];
        for response in responses {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            lines.push(
                String::from_utf8_lossy(&buf[..n])
                    .lines()
                    .next()
                    .unwrap()
                    .to_string(),
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        }
        lines
    });
    (url, task)
}

fn http_ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn test_provider(cache: CacheStore) -> Social {
    Social {
        site: Youtube,
        client: Client::builder().no_proxy().build().unwrap(),
        gate: Gate::new(cache.clone(), "pirgano/0.1"),
        indexes: vec![],
        index_scope: String::new(),
        index: index::Index::new(&cache),
    }
}
async fn read_direct(s: &Social, url: &Url) -> Result<Vec<RawHit>> {
    s.direct(url, 5, None).await
}

#[tokio::test]
async fn disallowed_query_does_not_request_content() {
    let (url, requests) = fixture(vec![http_ok("User-agent: *\nDisallow: /watch?\n")]).await;
    let s = test_provider(CacheStore::open_in_memory().unwrap());
    for _ in 0..2 {
        assert!(matches!(
            read_direct(&s, &url).await,
            Err(PirganoError::RobotsDisallowed(_))
        ));
    }
    assert_eq!(requests.await.unwrap(), ["GET /robots.txt HTTP/1.1"]);
}

#[tokio::test]
async fn two_clients_share_policy_and_one_page_then_reuse_on_restart() {
    let dir = std::env::temp_dir().join(format!(
        "pirgano-social-test-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap()
    ));
    let (url,requests)=fixture(vec![http_ok("User-agent: *\nAllow: /"),http_ok(r#"<meta itemprop="videoId" content="0123456789A"><meta property="og:title" content="Title"><meta property="og:description" content="Description">"#)]).await;
    {
        let a = test_provider(CacheStore::open(&dir).unwrap());
        let b = test_provider(CacheStore::open(&dir).unwrap());
        let (first, second) = tokio::join!(read_direct(&a, &url), read_direct(&b, &url));
        assert_eq!(first.unwrap()[0].title, "Title");
        assert_eq!(second.unwrap()[0].title, "Title");
    }
    assert_eq!(
        requests.await.unwrap(),
        [
            "GET /robots.txt HTTP/1.1",
            "GET /watch?v=0123456789A HTTP/1.1"
        ]
    );
    let restarted = test_provider(CacheStore::open(&dir).unwrap());
    assert_eq!(
        restarted.index.find("title", 5).await.unwrap()[0].url,
        url.as_str()
    );
    assert_eq!(
        read_direct(&restarted, &url).await.unwrap()[0].title,
        "Title"
    );
    drop(restarted);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn retry_after_on_robots_survives_restart_and_leaves_other_sites_free() {
    let dir = std::env::temp_dir().join(format!(
        "pirgano-retry-test-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap()
    ));
    let (url,requests)=fixture(vec!["HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7200\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".into()]).await;
    {
        let a = test_provider(CacheStore::open(&dir).unwrap());
        assert!(
            read_direct(&a, &url)
                .await
                .unwrap_err()
                .to_string()
                .contains("429")
        );
    }
    assert_eq!(requests.await.unwrap(), ["GET /robots.txt HTTP/1.1"]);
    let b = test_provider(CacheStore::open(&dir).unwrap());
    let msg = read_direct(&b, &url).await.unwrap_err().to_string();
    assert!(
        msg.contains("paced: cooldown") && (msg.contains("7200") || msg.contains("7199")),
        "{msg}"
    );
    let other = Gate::new(b.gate.cache.clone(), "pirgano");
    other.enter(Tiktok).await.unwrap().before().await.unwrap();
    drop((other, b));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn robots_unavailable_does_not_grant_permission_or_cache_an_error() {
    let (url, requests) = fixture(vec![
        "HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".into(),
    ])
    .await;
    let s = test_provider(CacheStore::open_in_memory().unwrap());
    assert!(
        read_direct(&s, &url)
            .await
            .unwrap_err()
            .to_string()
            .contains("robots.txt unavailable: HTTP 503")
    );
    let key = format!("social:robots:pirgano:{}", url.join("/robots.txt").unwrap());
    assert!(s.gate.cache.get_kv(&key).await.is_none());
    assert!(
        read_direct(&s, &url)
            .await
            .unwrap_err()
            .to_string()
            .contains("paced:")
    );
    assert_eq!(requests.await.unwrap(), ["GET /robots.txt HTTP/1.1"]);
}

#[tokio::test]
async fn denied_direct_query_can_share_opted_in_index_hits_only() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Index(AtomicUsize);
    #[async_trait]
    impl SearchProvider for Index {
        fn name(&self) -> &'static str {
            "bing"
        }
        async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            if q.query.contains("site:tiktok.com") {
                assert!(q.query.contains("site:youtube.com/watch OR"));
            }
            Ok(vec![
                RawHit::simple(
                    "https://www.tiktok.com/@nasa/video/1234".into(),
                    "NASA".into(),
                    "Space".into(),
                    None,
                ),
                RawHit::simple(
                    "https://www.youtube.com/watch?v=0123456789A".into(),
                    "Example".into(),
                    "Indexed text".into(),
                    None,
                ),
            ])
        }
    }
    let mut social = test_provider(CacheStore::open_in_memory().unwrap());
    social
        .gate
        .cache
        .put_kv(
            "social:robots:pirgano:https://www.youtube.com/robots.txt",
            "User-agent: *\nDisallow: /",
            3600,
        )
        .await;
    let index = Arc::new(Index(AtomicUsize::new(0)));
    social.indexes.push(index.clone());
    let mut q = ProviderQuery {
        query: "example".into(),
        lang: "en".into(),
        lang_explicit: false,
        freshness: Freshness::Any,
        category: SearchCategory::General,
        near: None,
        limit: 10,
        deadline: None,
    };
    for _ in 0..2 {
        let answer = social.search_report(&q).await.unwrap();
        assert_eq!(answer.hits.len(), 1);
        assert_eq!(answer.served_by, ["bing"]);
        let meta = answer.hits[0].social.as_ref().unwrap();
        assert!(matches!(meta.access, pirgano_core::SocialAccess::Indexed));
        assert_eq!(meta.origin, "bing");
        assert!(meta.stale && meta.verified_at.is_none());
        assert_eq!(answer.ranked_lists[0].0, "bing");
    }
    let saved = social.index.find("example", 2).await.unwrap();
    assert_eq!(saved.len(), 1);
    assert!(saved[0].snippet.contains("Local · bing"));
    let mut tiktok = test_provider(social.gate.cache.clone());
    tiktok.site = Tiktok;
    tiktok.indexes.push(index.clone());
    let group = Batch::new(&["youtube".into(), "tiktok".into()], &[]);
    let (a, b) = tokio::join!(social.discover(&q, &group), tiktok.discover(&q, &group));
    assert_eq!(a.hits[0].title, "Example");
    assert_eq!(b.hits[0].title, "NASA");
    assert_eq!(a.hits.len() + b.hits.len(), 2);
    let disabled = Batch::new(&["youtube".into()], &["BING".into()]);
    assert!(social.discover(&q, &disabled).await.hits.is_empty());
    q.query = "@example".into();
    assert!(matches!(
        social.search_report(&q).await,
        Err(PirganoError::RobotsDisallowed(_))
    ));
    assert_eq!(index.0.load(Ordering::Relaxed), 2);
}

#[test]
fn youtube_counts_belong_to_the_requested_video() {
    let html = r#"<script>var ytInitialPlayerResponse = {"videoDetails":{"videoId":"0123456789A","channelId":"UC_test","viewCount":"2600"}};</script>"#;
    let url = Youtube
        .target("https://www.youtube.com/shorts/0123456789A")
        .unwrap();
    let page = r#"<meta itemprop="videoId" content="0123456789A"><meta itemprop="datePublished" content="2005-04-23T20:31:52-07:00"><meta property="og:title" content="Zoo"><meta property="og:description" content="Test">"#;
    let hit = pages::parse(Youtube, &url, page, 1).remove(0);
    assert_eq!(
        hit.published_at.unwrap().to_rfc3339(),
        "2005-04-24T03:31:52+00:00"
    );
    let stats = pages::extract(Youtube, &url, &format!("{page}{html}"), 1)
        .1
        .unwrap();
    assert_eq!((stats.author.as_str(), stats.views), ("UC_test", 2600));
    assert!(
        pages::parse(
            Youtube,
            &url,
            &format!("{page}{html}").replace("6789A", "6789B"),
            1
        )
        .is_empty()
    );
}

#[test]
fn social_queries_bypass_the_whole_search_cache() {
    for name in [
        "social",
        "social_local",
        "YouTube",
        "Instagram",
        "TIKTOK",
        "reddit",
    ] {
        assert!(crate::router::requests_social(&[
            "plain".into(),
            name.into()
        ]));
    }
    assert!(!crate::router::requests_social(&["web_engines".into()]));
}

#[test]
fn shared_links_stay_on_fixed_hosts_and_collapse_before_the_limit() {
    let canonical = "https://www.youtube.com/watch?v=0123456789A";
    let variants = [
        "https://youtu.be/0123456789A?t=7",
        "https://m.youtube.com/watch?v=0123456789A&list=ignored",
        "https://youtube.com/live/0123456789A",
        "https://www.youtube.com/embed/0123456789A",
        "https://www.youtube.com/shorts/0123456789A",
    ];
    for raw in variants {
        assert_eq!(Youtube.target(raw).unwrap().as_str(), canonical);
    }
    for raw in [
        "https://youtu.be.evil.example/0123456789A",
        "https://user@youtu.be/0123456789A",
        "https://youtu.be:9000/0123456789A",
        "https://youtu.be/watch?v=0123456789A",
        "https://youtu.be/0123456789A/redirect",
        "https://youtube.com/watch?v=0123456789A&v=0123456789B",
    ] {
        assert!(Youtube.target(raw).is_none(), "{raw}");
    }
    let source = test_provider(CacheStore::open_in_memory().unwrap());
    let q = ProviderQuery {
        query: "NASA".into(),
        lang: "en".into(),
        lang_explicit: false,
        freshness: Freshness::Any,
        category: SearchCategory::General,
        near: None,
        limit: 2,
        deadline: None,
    };
    let answer = ProviderAnswer {
        hits: variants
            .into_iter()
            .chain(["https://youtu.be/0123456789B"])
            .map(|url| RawHit::simple(url.into(), "Space".into(), String::new(), None))
            .collect(),
        ..Default::default()
    };
    let filtered = source.filter_index(answer, "bing", &q);
    assert_eq!(filtered.hits.len(), 2);
    assert!(filtered.hits[1].url.ends_with("6789B"));
    assert_eq!(filtered.ranked_lists[0].1.len(), 2);
}

#[test]
fn player_data_can_supply_missing_youtube_metadata_but_must_agree() {
    let url = Youtube.target("https://youtu.be/0123456789A").unwrap();
    let html = r#"<script>var ytInitialPlayerResponse = {"playabilityStatus":{"status":"OK"},"videoDetails":{"videoId":"0123456789A","channelId":"UC_test","title":"Orbit","shortDescription":"Space","viewCount":"2600"}};</script>"#;
    let (hits, stats) = pages::extract(Youtube, &url, html, 1);
    assert_eq!(hits[0].title, "Orbit");
    assert_eq!(hits[0].snippet, "Space");
    assert_eq!(stats.unwrap().views, 2600);
    for other in [
        html.replace("OK", "LOGIN_REQUIRED"),
        html.replace("6789A", "6789B"),
        format!(r#"<link rel="canonical" href="https://youtube.com/watch?v=0123456789B">{html}"#),
        format!(r#"<meta itemprop="videoId" content="0123456789B">{html}"#),
    ] {
        let (hits, stats) = pages::extract(Youtube, &url, &other, 1);
        assert!(hits.is_empty() && stats.is_none());
    }
}

#[test]
fn instagram_checks_case_sensitive_shortcodes_and_conflicting_links() {
    let url = Instagram
        .target("https://instagram.com/reel/Abc_5/")
        .unwrap();
    let html = r#"<meta property="og:url" content="https://instagram.com/nasa/reel/Abc_5/"><meta property="og:title" content="Space"><meta property="og:description" content="Caption"><meta property="article:published_time" content="2025-01-03T00:00:00Z">"#;
    assert!(
        pages::parse(Instagram, &url, html, 1)[0]
            .published_at
            .is_some()
    );
    for other in [
        html.replace("Abc", "abc"),
        html.replace("instagram.com", "instagram.com.evil.example"),
        format!(r#"<link rel="canonical" href="/accounts/login/">{html}"#),
    ] {
        assert!(pages::parse(Instagram, &url, &other, 1).is_empty());
    }
}

#[test]
fn reddit_keeps_only_the_requested_community_and_each_comments_own_text() {
    let html = r#"<shreddit-post permalink="/r/other/comments/abc/name/" post-title="Other"></shreddit-post>
      <shreddit-post permalink="/r/rust/comments/abc/name/?share=1" post-title="Rust"></shreddit-post>
      <shreddit-comment author="parent" permalink="/r/rust/comments/abc/name/foo/">
        <shreddit-comment author="child" permalink="/r/rust/comments/abc/name/bar/"><div slot="comment"><p>One</p><p>Two</p></div></shreddit-comment>
      </shreddit-comment>"#;
    let hits = pages::parse(Reddit, &Reddit.target("r/rust").unwrap(), html, 5);
    assert_eq!(hits.len(), 1);
    assert_eq!(
        hits[0].url,
        "https://www.reddit.com/r/rust/comments/abc/name/"
    );
    let thread = Reddit
        .target("https://old.reddit.com/r/rust/comments/abc/name")
        .unwrap();
    let results = pages::parse(Reddit, &thread, html, 5);
    assert_eq!(results.len(), 2);
    assert_eq!(results[1].title, "Comment by u/child");
    assert_eq!(
        results[1].social.as_ref().unwrap().author.as_deref(),
        Some("u/child")
    );
    assert_eq!(results[1].snippet, "One Two");
}

#[test]
fn tiktok_numeric_strings_and_invalid_counts() {
    let url = Tiktok
        .target("https://m.tiktok.com/@NASA/video/1234")
        .unwrap();
    let html = r#"<script id="__UNIVERSAL_DATA_FOR_REHYDRATION__">{"__DEFAULT_SCOPE__":{"webapp.video-detail":{"itemInfo":{"itemStruct":{"author":{"uniqueId":"nasa"},"id":"1234","desc":"Orbit","stats":{"playCount":"901","diggCount":"33","shareCount":"-1"}}}}}}</script>"#;
    let (hits, stats) = pages::extract(Tiktok, &url, html, 1);
    assert_eq!(hits[0].url, url.as_str());
    assert_eq!(hits[0].snippet, "901 views · 33 likes");
    assert_eq!(
        hits[0].social.as_ref().unwrap().author.as_deref(),
        Some("@nasa")
    );
    assert_eq!(stats.unwrap().views, 901);
    let mixed = html.replace(
        r#""stats":"#,
        r#""statsV2":{"playCount":"1.2M","diggCount":"0","collectCount":"8"},"stats":"#,
    );
    let (hits, stats) = pages::extract(Tiktok, &url, &mixed, 1);
    assert_eq!(stats.unwrap().views, 901);
    assert_eq!(hits[0].snippet, "901 views · 0 likes · 8 saves");
    assert!(
        pages::extract(Tiktok, &url, &html.replace("901", "1.2M"), 1)
            .1
            .is_none()
    );
}

#[tokio::test]
async fn slow_index_does_not_lock_platform_or_hide_usable_links() {
    struct SlowIndex {
        started: tokio::sync::Notify,
        resume: tokio::sync::Notify,
    }
    #[async_trait]
    impl SearchProvider for SlowIndex {
        fn name(&self) -> &'static str {
            "bing"
        }
        async fn search(&self, _: &ProviderQuery) -> Result<Vec<RawHit>> {
            self.started.notify_one();
            self.resume.notified().await;
            Ok(vec![RawHit::simple(
                "https://youtu.be/0123456789A".into(),
                "Example".into(),
                "Indexed text".into(),
                None,
            )])
        }
    }
    let mut social = test_provider(CacheStore::open_in_memory().unwrap());
    social
        .gate
        .cache
        .put_kv(
            "social:robots:pirgano:https://www.youtube.com/robots.txt",
            "User-agent: *\nDisallow: /",
            3600,
        )
        .await;
    let index = Arc::new(SlowIndex {
        started: Default::default(),
        resume: Default::default(),
    });
    social.indexes.push(index.clone());
    let q = ProviderQuery {
        query: "example".into(),
        lang: "en".into(),
        lang_explicit: false,
        freshness: Freshness::Any,
        category: SearchCategory::General,
        near: None,
        limit: 10,
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(2)),
    };
    let concurrent = async {
        tokio::time::timeout(std::time::Duration::from_secs(1), index.started.notified())
            .await
            .unwrap();
        let _turn = tokio::time::timeout(
            std::time::Duration::from_millis(300),
            social.gate.enter(Youtube),
        )
        .await
        .unwrap()
        .unwrap();
        index.resume.notify_one();
    };
    let (answer, _) = tokio::join!(social.search_report(&q), concurrent);
    let result = answer.unwrap();
    assert_eq!(result.hits.len(), 1);
    assert_eq!(
        result.hits[0].url,
        "https://www.youtube.com/watch?v=0123456789A"
    );
    assert!(result.hits[0].social.as_ref().unwrap().stale);
}

#[tokio::test]
async fn attribution_survives_refresh_and_offline_search_without_using_the_index_as_author() {
    let source = test_provider(CacheStore::open_in_memory().unwrap());
    let url = Youtube.target("https://youtu.be/0123456789A").unwrap();
    let html = r#"<script>var ytInitialPlayerResponse={"videoDetails":{"videoId":"0123456789A","author":"Example & Co","title":"Orbit","shortDescription":"Space","channelId":"UC_private_id","viewCount":"2600"}};</script>"#;
    let (hits, metrics) = pages::extract(Youtube, &url, html, 1);
    let meta = hits[0].social.as_ref().unwrap();
    assert_eq!(meta.author.as_deref(), Some("Example & Co"));
    source
        .index
        .save("youtube", "youtube", &hits, Some(url.as_str()), metrics)
        .await
        .unwrap();
    let snippet = RawHit::simple(url.to_string(), "Result".into(), "Snippet".into(), None);
    source
        .index
        .save("youtube", "bing", &[snippet], None, None)
        .await
        .unwrap();
    let result = source.index.find("orbit", 1).await.unwrap().remove(0);
    assert_eq!(result.url, url.as_str());
    assert_eq!(result.social.unwrap().credit(), "Example & Co · YouTube");
    let details = source.index.recent(&hits).await.unwrap();
    assert_eq!(
        details[url.as_str()]
            .hit
            .social
            .as_ref()
            .unwrap()
            .author
            .as_deref(),
        Some("Example & Co")
    );
}

#[tokio::test]
async fn empty_listing_does_not_prevent_a_permitted_video_read() {
    let (url, requests)=fixture(vec![
        http_ok("User-agent: *\nAllow: /"),
        http_ok("<html><div id='app'></div></html>"),
        http_ok(r#"<meta itemprop="videoId" content="0123456789A"><meta property="og:title" content="Orbit"><meta property="og:description" content="Space">"#)
    ]).await;
    let social = test_provider(CacheStore::open_in_memory().unwrap());
    assert!(
        read_direct(&social, &url.join("/results?search_query=orbit").unwrap())
            .await
            .is_err()
    );
    let hit = read_direct(&social, &url).await.unwrap();
    assert_eq!(hit[0].title, "Orbit");
    assert_eq!(requests.await.unwrap().len(), 3);
}

#[test]
fn youtube_requires_positive_identity_and_instagram_accepts_same_shortcode() {
    let url = Youtube.target("https://youtu.be/0123456789A").unwrap();
    let generic = r#"<meta property="og:title" content="Consent"><meta property="og:description" content="Choose cookies">"#;
    assert!(pages::parse(Youtube, &url, generic, 1).is_empty());
    let url = Instagram.target("https://instagram.com/p/ABC/").unwrap();
    let page = r#"<meta property="og:title" content="Orbit"><meta property="og:description" content="Space"><link rel="canonical" href="/reel/ABC/">"#;
    assert_eq!(pages::parse(Instagram, &url, page, 1).len(), 1);
    assert!(pages::parse(Instagram, &url, &page.replace("ABC", "abc"), 1).is_empty());
}

#[test]
fn reddit_accepts_epoch_timestamps_in_seconds_or_milliseconds() {
    let url = Reddit.target("r/rust").unwrap();
    for date in ["1700000000", "1700000000000", "2023-11-14T22:13:20Z"] {
        let html = format!(
            r#"<shreddit-post permalink="/r/rust/comments/abc/name/" created-timestamp="{date}" post-title="Rust"></shreddit-post>"#
        );
        assert_eq!(
            pages::parse(Reddit, &url, &html, 1)[0]
                .published_at
                .unwrap()
                .timestamp(),
            1700000000
        );
    }
}

#[test]
fn channel_redirects_are_bound_to_the_same_identity() {
    let source = Youtube.target("@NASA").unwrap();
    assert_eq!(feeds::redirect(&source, "/@NASA").unwrap().path(), "/@NASA");
    for url in [
        "/@other",
        "/watch?v=0123456789A",
        "/@NASA?next=x",
        "/@NASA/videos",
        "https://consent.youtube.com/m",
        "https://evil.org/@NASA",
        "http://www.youtube.com/@NASA",
        "https://user@www.youtube.com/@NASA",
    ] {
        assert!(feeds::redirect(&source, url).is_none(), "{url}");
    }
}

#[test]
fn channel_feed_matches_the_requested_channel_and_each_video() {
    let id = "UCLA_DiR1FfKNvjuUpBHmylQ";
    let url = feeds::target(Youtube, &format!("https://youtube.com/channel/{id}")).unwrap();
    let feed = feeds::alternative(Youtube, &url, "").unwrap();
    assert_eq!(feeds::target(Youtube, feed.as_str()), Some(feed.clone()));
    assert!(Youtube.indexed_url(url.as_str(), "").is_none());
    let html = format!(
        r#"<script>var ytInitialData = {{"metadata":{{"channelMetadataRenderer":{{"externalId":"{id}","vanityChannelUrl":"https://www.youtube.com/@NASA"}}}}}};</script>"#
    );
    assert_eq!(
        feeds::alternative(Youtube, &Youtube.target("@NASA").unwrap(), &html),
        Some(feed.clone())
    );
    assert!(feeds::alternative(Youtube, &Youtube.target("@other").unwrap(), &html).is_none());
    let entry = format!(
        r#"<entry><yt:channelId>{id}</yt:channelId><yt:videoId>0123456789A</yt:videoId>
    <title>Orbit &amp; Earth</title><link rel="alternate" href="https://youtube.com/shorts/0123456789A"/>
    <author><name>NASA</name></author><published>2026-01-02T03:04:05Z</published>
    <media:group><media:description>Moon</media:description></media:group></entry>"#
    );
    let xml = format!(
        r#"<feed xmlns:yt="urn:youtube" xmlns:media="urn:media"><yt:channelId>{id}</yt:channelId>{entry}{entry}</feed>"#
    );
    let hits = feeds::parse(Youtube, &feed, &xml, 4);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "Orbit & Earth");
    assert_eq!(hits[0].snippet, "Moon");
    assert!(hits[0].published_at.is_some());
    let source = hits[0].social.as_ref().unwrap();
    assert_eq!(source.author.as_deref(), Some("NASA"));
    assert!(source.verified_at.is_none());
    for bad in [
        xml.replace("UCLA_", "UCLB_"),
        xml.replace("/shorts/0123456789A", "/shorts/0123456789B"),
        xml.replace("</entry>", ""),
    ] {
        assert!(feeds::parse(Youtube, &feed, &bad, 2).is_empty());
    }
}

const THREAD_FEED: &str = r#"<feed><entry><title>Trip</title><link href="https://reddit.com/r/travel/comments/abc/trip/"/>
<author><name>/u/reader</name></author><content type="html">&lt;p&gt;Train &amp;amp; bus&lt;/p&gt;</content></entry></feed>"#;

#[test]
fn thread_feeds_keep_only_comments_from_the_requested_thread() {
    let url = feeds::target(
        Reddit,
        "https://www.reddit.com/r/travel/comments/abc/trip/.rss",
    )
    .unwrap();
    assert_eq!(url.path(), "/r/travel/comments/abc/trip/.rss");
    let hits = feeds::parse(Reddit, &url, THREAD_FEED, 1);
    assert_eq!(hits[0].snippet, "Train & bus");
    assert_eq!(
        hits[0].social.as_ref().unwrap().author.as_deref(),
        Some("/u/reader")
    );
    for wrong in [
        THREAD_FEED.replace("/abc/", "/def/"),
        THREAD_FEED.replace("/travel/", "/travelx/"),
        THREAD_FEED.replace("reddit.com", "reddit.com.example.org"),
    ] {
        assert!(feeds::parse(Reddit, &url, &wrong, 2).is_empty());
    }
}

#[tokio::test]
async fn subreddit_feed_needs_its_own_permission_and_never_verifies_the_post() {
    for allowed in [true, false] {
        let mut responses = vec![http_ok(if allowed {
            "User-agent: *\nDisallow: /r/travel/$\n"
        } else {
            "User-agent: *\nDisallow: /r/\n"
        })];
        if allowed {
            responses.push(http_ok(THREAD_FEED));
        }
        let (url, requests) = fixture(responses).await;
        let mut s = test_provider(CacheStore::open_in_memory().unwrap());
        s.site = Reddit;
        let answer = read_direct(&s, &url.join("/r/travel/").unwrap()).await;
        if allowed {
            assert!(
                answer.unwrap()[0]
                    .social
                    .as_ref()
                    .unwrap()
                    .verified_at
                    .is_none()
            );
            assert_eq!(
                requests.await.unwrap(),
                ["GET /robots.txt HTTP/1.1", "GET /r/travel/.rss HTTP/1.1"]
            );
        } else {
            assert!(matches!(answer, Err(PirganoError::RobotsDisallowed(_))));
            assert_eq!(requests.await.unwrap(), ["GET /robots.txt HTTP/1.1"]);
        }
    }
}

#[test]
fn tiktok_alternate_layouts_require_the_requested_author_and_id() {
    let video = Tiktok
        .target("https://www.tiktok.com/@nasa/video/1234")
        .unwrap();
    let account = Tiktok.target("@nasa").unwrap();
    let legacy = r#"<script id="SIGI_STATE">{"UserModule":{"users":{"NASA":{"uniqueId":"nasa","nickname":"NASA"}},"stats":{"NASA":{"videoCount":8}}},"ItemModule":{"1234":{"id":"1234","author":"nasa","desc":"Orbit","statsV2":{"playCount":"23"}}}}</script>"#;
    let (hits, stats) = pages::extract(Tiktok, &video, legacy, 1);
    assert_eq!(hits[0].snippet, "23 views");
    assert_eq!(stats.unwrap().views, 23);
    assert_eq!(
        pages::parse(Tiktok, &account, legacy, 1)[0].snippet,
        "8 videos"
    );
    assert!(
        pages::parse(
            Tiktok,
            &video,
            &legacy.replace("author\":\"nasa", "author\":\"someone"),
            1
        )
        .is_empty()
    );
    let next = r#"<script id="__NEXT_DATA__">{"props":{"pageProps":{"itemInfo":{"itemStruct":{"id":1234,"author":{"uniqueId":"NASA"},"desc":"Voyager"}}}}}</script>"#;
    assert!(
        pages::parse(Tiktok, &video, next, 1)[0]
            .title
            .contains("Voyager")
    );
    let og = r#"<link rel="canonical" href="https://www.tiktok.com/@nasa/video/1234"><meta property="og:title" content="NASA"><meta property="og:description" content="Earth">"#;
    let (hits, stats) = pages::extract(Tiktok, &video, og, 1);
    assert_eq!(
        hits[0].social.as_ref().unwrap().author.as_deref(),
        Some("@nasa")
    );
    assert!(stats.is_none());
    assert!(pages::parse(Tiktok, &video, &og.replace("canonical", "alternate"), 1).is_empty());
    assert!(
        pages::parse(
            Tiktok,
            &video,
            &format!("{og}{}", next.replace("1234", "1235")),
            1
        )
        .is_empty()
    );
    assert!(
        pages::parse(
            Tiktok,
            &video,
            &format!("{legacy}{}", og.replace("1234", "1235")),
            1
        )
        .is_empty()
    );
}

#[cfg(feature = "social-extract")]
#[tokio::test]
async fn media_pipe_checks_size_type_and_signature_before_writing() {
    for (mime, body, len, valid) in [
        ("video/mp4", "0000ftypisomdata", 16, true),
        ("application/octet-stream", "0000ftypisom", 12, true),
        ("video/mp4", "0000ftyp", 8, false),
        ("video/mp4", "this is not mp4!", 16, false),
        ("text/html", "0000ftypisom", 12, false),
        ("video/mp4", "0000ftypisom", 134217729, false),
    ] {
        let (url, requests) = fixture(vec![format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: {mime}\r\nContent-Length: {len}\r\n\r\n{body}"
        )]).await;
        let s = test_provider(CacheStore::open_in_memory().unwrap());
        let mut turn = s.gate.enter(s.site).await.unwrap();
        let mut output = Vec::new();
        let result = s.request(&mut turn, &url, false, Some(&mut output)).await;
        assert_eq!(result.is_ok(), valid, "{mime}, {body}, {len}");
        assert_eq!(output, if valid { body.as_bytes() } else { &[] });
        assert_eq!(requests.await.unwrap().len(), 1);
    }
}
