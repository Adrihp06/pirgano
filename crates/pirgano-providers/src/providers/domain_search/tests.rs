use super::routes::candidate;
use super::*;
fn hit(url: &str) -> RawHit {
    RawHit::simple(url.into(), "Test".into(), String::new(), None)
}
fn rich_hit(url: &str, title: &str, snippet: &str) -> RawHit {
    RawHit::simple(url.into(), title.into(), snippet.into(), None)
}

#[test]
fn domain_is_not_an_operator_or_url() {
    for name in [
        "",
        "127.0.0.1",
        "localhost",
        "https://example.org",
        "example.org/path",
        "foo.com OR site:other.com",
        "a..b",
        "u@example.org",
        "example.org:443",
    ] {
        assert!(
            Scope {
                allow: vec![name.into()],
                deny: vec![]
            }
            .host()
            .is_err(),
            "{name}"
        );
    }
    let mut scope = Scope {
        allow: vec!["Blog.Example.org".into()],
        deny: vec![],
    };
    assert_eq!(scope.host().unwrap(), "blog.example.org");
    scope.deny.push("example.org".into());
    assert!(scope.host().is_err());
}

#[test]
fn query_targeting_uses_path_prefixes_and_avoids_broken_at_prefix() {
    assert_eq!(
        build_query(People, "youtube.com", "viajes por libre"),
        "viajes por libre (site:youtube.com/@ OR site:youtube.com/c OR site:youtube.com/channel OR site:youtube.com/user)"
    );
    assert_eq!(
        build_query(People, "youtube.com", "viajes OR rutas"),
        "(viajes OR rutas) (site:youtube.com/@ OR site:youtube.com/c OR site:youtube.com/channel OR site:youtube.com/user)"
    );
    assert_eq!(
        build_query(People, "youtube.com", "@ViajesPorLibre"),
        "site:youtube.com @ViajesPorLibre"
    );
    assert_eq!(
        build_query(People, "tiktok.com", "viajes por libre"),
        "site:tiktok.com viajes por libre"
    );
    assert_eq!(
        build_query(People, "tiktok.com", "@nasa"),
        "site:tiktok.com @nasa"
    );
    assert_eq!(
        build_query(People, "travel.stackexchange.com", "travel planning"),
        "site:travel.stackexchange.com/users/ travel planning"
    );
    assert_eq!(
        build_query(
            Discussions,
            "travel.stackexchange.com",
            "Japan trip planner"
        ),
        "site:travel.stackexchange.com/questions/ Japan trip planner"
    );
    assert_eq!(
        build_query(People, "es.linkedin.com", "rust engineer"),
        "site:es.linkedin.com/in/ rust engineer"
    );
    assert_eq!(
        build_query(People, "old.reddit.com", "@spez"),
        "site:old.reddit.com/user/ spez"
    );
    assert_eq!(
        build_query(Discussions, "www.reddit.com", "trip planning"),
        "site:www.reddit.com/r/ trip planning"
    );
    assert_eq!(
        build_query(People, "github.com", "@rust-lang"),
        "site:github.com rust-lang"
    );
    assert_eq!(
        build_query(People, "bsky.app", "travel photography"),
        "site:bsky.app/profile/ travel photography"
    );
    assert_eq!(
        build_query(Pages, "example.org", "trip planning"),
        "site:example.org trip planning"
    );
}

#[test]
fn profiles_and_pages_are_distinct() {
    for (domain, profile, page) in [
        ("instagram.com", "/travel.guide/", "/reel/1234/"),
        ("linkedin.com", "/in/alex/", "/company/abc/"),
        ("youtube.com", "/@Travel", "/watch?v=abc"),
        (
            "travel.stackexchange.com",
            "/users/23/travel",
            "/users/current",
        ),
        (
            "superuser.com",
            "/users/42/alex",
            "/questions/99/network-fix",
        ),
        (
            "reddit.com",
            "/user/traveller",
            "/r/travel/comments/q1/question/",
        ),
        ("github.com", "/rust-lang", "/open-source"),
        ("github.com", "/dtolnay", "/sponsors"),
        (
            "bsky.app",
            "/profile/alice.bsky.social",
            "/profile/alice.bsky.social/post/123",
        ),
        ("example.org", "/es/autor/ana", "/es/blog/ana/"),
    ] {
        let profile = hit(&format!(
            "https://www.{domain}{profile}?utm_source=test#section"
        ));
        let page = hit(&format!("https://{domain}{page}"));
        assert!(
            candidate(&profile, domain, &[], People)
                .unwrap()
                .query()
                .is_none(),
            "{domain} profile"
        );
        assert!(
            candidate(&profile, domain, &[], Pages).is_none(),
            "{domain}"
        );
        assert!(candidate(&page, domain, &[], Pages).is_some(), "{domain}");
        assert!(candidate(&page, domain, &[], People).is_none(), "{domain}");
    }
    assert!(
        candidate(
            &hit("https://example.org/users/login"),
            "example.org",
            &[],
            People
        )
        .is_none()
    );
    assert!(
        candidate(
            &hit("https://example.org/team/careers"),
            "example.org",
            &[],
            People
        )
        .is_none()
    );
    assert!(
        candidate(
            &hit("https://old.reddit.com/user/traveller"),
            "reddit.com",
            &[],
            People
        )
        .is_some()
    );
}

#[test]
fn youtube_tabs_are_one_profile_and_shorts_are_content() {
    let filter = Match::new("youtube.com", &[], People, "@travel");
    for tab_url in [
        "https://www.youtube.com/@Travel/videos?view=0",
        "https://www.youtube.com/@Travel/playlists",
        "https://www.youtube.com/@Travel/Community",
        "https://www.youtube.com/@Travel/live",
    ] {
        let tab = hit(tab_url);
        assert_eq!(
            filter.url(&tab).unwrap().as_str(),
            "https://www.youtube.com/@Travel",
            "{tab_url}"
        );
        assert!(candidate(&tab, "youtube.com", &[], Pages).is_none());
    }
    assert_eq!(
        candidate(
            &hit("https://www.youtube.com/channel/UC123abc/about"),
            "youtube.com",
            &[],
            People
        )
        .unwrap()
        .as_str(),
        "https://www.youtube.com/channel/UC123abc"
    );
    assert!(
        filter
            .url(&hit("https://www.youtube.com/shorts/abcdef"))
            .is_none()
    );
    assert!(
        filter
            .url(&hit("https://www.youtube.com/live/abcdef"))
            .is_none()
    );
    let filter = Match::new("youtube.com", &[], People, "viajes por libre");
    assert!(
        filter
            .url(&hit("https://www.youtube.com/@sports"))
            .is_none()
    );
}

#[test]
fn people_topic_discovery_ignores_stopwords_and_host_tautologies() {
    // Stopword "por" must not match unrelated Spanish bios, while real channels and stems pass.
    let yt = Match::new("youtube.com", &[], People, "viajes por libre");
    let unrelated = rich_hit(
        "https://www.youtube.com/@MusicaPorElMundo",
        "Música por el mundo - YouTube",
        "Canciones por todas partes",
    );
    let exact_channel = rich_hit(
        "https://www.youtube.com/@ViajesPorLibre",
        "Viajes por Libre - YouTube",
        "Guías y rutas mochileras",
    );
    let stem_channel = rich_hit(
        "https://www.youtube.com/channel/UCtravel99",
        "Diario de un Viajero - YouTube",
        "Rutas independientes",
    );
    let encoded_channel = rich_hit(
        "https://www.youtube.com/@ViajesPorEspa%C3%B1a",
        "Canal - YouTube",
        "",
    );
    assert!(yt.evaluate(&unrelated).is_none());
    let (_, exact_score) = yt.evaluate(&exact_channel).unwrap();
    let (_, stem_score) = yt.evaluate(&stem_channel).unwrap();
    assert!(exact_score > stem_score);
    assert!(yt.evaluate(&encoded_channel).is_some());

    // "travel" is in travel.stackexchange.com, so profiles matching only the site suffix drop.
    let se = Match::new("travel.stackexchange.com", &[], People, "travel planning");
    let generic_user = rich_hit(
        "https://travel.stackexchange.com/users/999/bob",
        "User Bob - Travel Stack Exchange",
        "Member for 5 years. Last seen this week.",
    );
    let planning_user = rich_hit(
        "https://travel.stackexchange.com/users/101/alice",
        "User Alice - Travel Stack Exchange",
        "Top tags: trip-planning, rail, europe",
    );
    let planner_user = rich_hit(
        "https://travel.stackexchange.com/users/202/carl",
        "User Carl - Travel Stack Exchange",
        "Enthusiastic itinerary planner and train traveler.",
    );
    let plan_user = rich_hit(
        "https://travel.stackexchange.com/users/303/dana",
        "User Dana - Travel Stack Exchange",
        "I help people plan rail trips across Asia.",
    );
    let airplane_user = rich_hit(
        "https://travel.stackexchange.com/users/404/pilot",
        "User Pilot - Travel Stack Exchange",
        "Commercial airplane captain.",
    );
    assert!(se.evaluate(&generic_user).is_none());
    assert!(se.evaluate(&airplane_user).is_none());
    assert!(se.evaluate(&planning_user).is_some());
    assert!(se.evaluate(&planner_user).is_some());
    assert!(se.evaluate(&plan_user).is_some());
}

#[test]
fn discussions_and_pages_enforce_anchors_without_breaking_natural_queries() {
    // "Japan trip planner" must reject US/generic trip planner threads without Japan.
    let se = Match::new(
        "travel.stackexchange.com",
        &[],
        Discussions,
        "Japan trip planner",
    );
    let us_road = rich_hit(
        "https://travel.stackexchange.com/questions/7813/road-trip-planner-online",
        "Road trip planner online",
        "Looking for a free USA road trip planner tool.",
    );
    let city_tool = rich_hit(
        "https://travel.stackexchange.com/questions/33822/city-trip-planner-tool",
        "City trip planner tool",
        "Recommend a multi-city itinerary tool.",
    );
    let japan_thread = rich_hit(
        "https://travel.stackexchange.com/questions/91234/japan-itinerary-planner",
        "Best trip planner for Japan?",
        "Planning 14 days in Tokyo and Kyoto.",
    );
    let japanese_rail = rich_hit(
        "https://travel.stackexchange.com/questions/91235/japanese-rail-planning",
        "Japanese rail trip planning",
        "Which planner handles Shinkansen transfers?",
    );
    assert!(se.evaluate(&us_road).is_none());
    assert!(se.evaluate(&city_tool).is_none());
    assert!(se.evaluate(&japan_thread).is_some());
    assert!(se.evaluate(&japanese_rail).is_some());

    // Lowercase generic discussion queries still keep strong partial matches.
    let reddit = Match::new(
        "reddit.com",
        &[],
        Discussions,
        "trip planning app itinerary",
    );
    assert!(
            reddit
                .evaluate(&rich_hit(
                    "https://www.reddit.com/r/TravelHacks/comments/10skpqp/best_app_for_planning_trips/",
                    "Best app for planning trips? : r/TravelHacks",
                    "",
                ))
                .is_some()
        );
    assert!(
            reddit
                .evaluate(&rich_hit(
                    "https://www.reddit.com/r/travel/comments/11otz5x/best_free_itinerary_apps_for_travel/",
                    "Best free itinerary apps for travel? : r/travel",
                    "",
                ))
                .is_some()
        );

    // Conjunctions and common sentence openers do not create false mandatory anchors.
    let rust_docs = Match::new("doc.rust-lang.org", &[], Pages, "Ownership and borrowing");
    assert!(
        rust_docs
            .evaluate(&rich_hit(
                "https://doc.rust-lang.org/book/ch04-02-references-and-borrowing.html",
                "References and Borrowing",
                "",
            ))
            .is_some()
    );
    let spanish_blog = Match::new(
        "losviajeros.com",
        &[],
        Pages,
        "Planificar un viaje por libre a japon",
    );
    assert!(
        spanish_blog
            .evaluate(&rich_hit(
                "https://www.losviajeros.com/Blogs.php?b=14329&q=Japon-dias-libre",
                "15 días en Japón por libre",
                "",
            ))
            .is_some()
    );

    // Explicit exclusions, quoted phrases and CJK terms work cleanly.
    let excl = Match::new(
        "travel.stackexchange.com",
        &[],
        Discussions,
        "\"trip planner\" -USA",
    );
    assert!(excl.evaluate(&us_road).is_none());
    assert!(excl.evaluate(&city_tool).is_some());

    let cjk = Match::new("youtube.com", &[], People, "東京 旅行");
    assert!(
        cjk.evaluate(&rich_hit(
            "https://www.youtube.com/@TokyoWalker",
            "東京都の旅行ガイド - YouTube",
            "",
        ))
        .is_some()
    );
}

#[test]
fn rejects_off_domain_and_navigation() {
    let deny = vec!["old.example.org".into()];
    for url in [
        "https://example.org.evil/page",
        "https://notexample.org/page",
        "https://example.org@bad.org/page",
        "https://u@example.org/page",
        "https://old.example.org/post",
        "https://example.org/search?q=abc",
        "https://example.org/login",
        "https://example.org/",
        "javascript:bad()",
    ] {
        assert!(
            candidate(&hit(url), "example.org", &deny, Pages).is_none(),
            "{url}"
        );
    }
}

#[test]
fn discussions_keep_thread_links_and_reject_lists_or_unrelated_hosts() {
    for (domain, path) in [
        ("reddit.com", "/r/travel/comments/abc/trip/"),
        ("community.example.org", "/t/plan-a-trip/123/4"),
        ("example.org", "/forum/t/plan-a-trip/123"),
        ("forum.example.org", "/threads/japan.564/"),
        ("forum.example.org", "/threads/japan.564/page-2"),
        ("forum.example.org", "/threads/japan.564/post-123"),
        ("forum.example.org", "/topic/564/japan-trip"),
        ("forum.example.org", "/forum/viewtopic.php?f=2&t=23"),
        ("forum.example.org", "/forum/viewtopic.php?p=9876"),
        ("travel.stackexchange.com", "/questions/41/planning"),
        ("news.ycombinator.com", "/item?id=42001"),
        ("github.com", "/owner/project/discussions/1"),
        ("github.com", "/owner/project/issues/42"),
    ] {
        let item = hit(&format!("https://{domain}{path}"));
        assert!(
            candidate(&item, domain, &[], Discussions).is_some(),
            "{path}"
        );
        assert!(candidate(&item, "other.org", &[], Discussions).is_none());
    }
    for path in [
        "/t/popular",
        "/threads/new",
        "/threads/japan.564/post-new",
        "/topic/best-trips-2025",
        "/questions/tagged/hotel",
        "/viewtopic.php?t=oops",
        "/user/travel",
        "/search?thread=4",
    ] {
        assert!(
            candidate(
                &hit(&format!("https://example.org{path}")),
                "example.org",
                &[],
                Discussions
            )
            .is_none(),
            "{path}"
        );
    }
}

struct Fake;
#[async_trait]
impl SearchProvider for Fake {
    fn name(&self) -> &'static str {
        "bing"
    }
    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        assert_eq!(q.query, "site:example.org trip planning");
        let mut links = vec![
            hit("https://example.org/thread?id=5"),
            hit("https://example.org/thread?id=6"),
            hit("https://example.org/thread?id=6&utm_source=duplicate"),
            hit("https://example.org/outside"),
            hit("https://other.example.net/post"),
        ];
        for link in &mut links[..2] {
            link.snippet = "A repeated chunk of forum text. ".repeat(5);
        }
        Ok(links)
    }
}

#[tokio::test]
async fn filters_before_ranking_and_honours_exclusions() {
    let scoped = Scoped {
        kind: Pages,
        engines: vec![Arc::new(Fake)],
        recent: Default::default(),
    };
    let q = ProviderQuery {
        query: "trip planning".into(),
        lang: "en".into(),
        lang_explicit: false,
        freshness: pirgano_core::Freshness::Any,
        category: SearchCategory::Auto,
        near: None,
        limit: 10,
        deadline: None,
    };
    let mut group = ProviderGroup::default();
    assert!(scoped.search_grouped(&q, &group).await.is_err());
    group.scope.allow.push("example.org".into());
    let res = scoped.search_grouped(&q, &group).await.unwrap();
    // Two different IDs can share boilerplate. Only the tracking variant is a duplicate.
    assert_eq!(
        res.hits.iter().map(|h| h.url.as_str()).collect::<Vec<_>>(),
        [
            "https://example.org/thread?id=5",
            "https://example.org/thread?id=6",
            "https://example.org/outside"
        ]
    );
    assert_eq!(res.ranked_lists[0].1.len(), 3);
    assert_eq!(res.served_by, ["bing"]);
    group.social = crate::providers::social::Batch::new(&[], &["bing".into()]);
    assert!(scoped.search_grouped(&q, &group).await.is_err());
}

struct FakePeople;
#[async_trait]
impl SearchProvider for FakePeople {
    fn name(&self) -> &'static str {
        "duckduckgo"
    }
    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        assert_eq!(
            q.query,
            "viajes por libre (site:youtube.com/@ OR site:youtube.com/c OR site:youtube.com/channel OR site:youtube.com/user)"
        );
        Ok(vec![
            rich_hit(
                "https://www.youtube.com/@MusicaPorElMundo",
                "Música por el mundo",
                "Canciones por la noche",
            ),
            rich_hit(
                "https://www.youtube.com/@MochilerosTV",
                "Mochileros TV",
                "Canal de viajes en familia",
            ),
            rich_hit(
                "https://m.youtube.com/@viajesporlibre/videos",
                "Viajes por Libre",
                "Guías de viajes por libre",
            ),
            rich_hit(
                "https://www.youtube.com/@ViajesPorLibre",
                "Viajes por Libre",
                "Guías de viajes por libre",
            ),
        ])
    }
}

#[tokio::test]
async fn people_ranks_best_topic_match_first_and_dedupes_host_variants() {
    let scoped = Scoped {
        kind: People,
        engines: vec![Arc::new(FakePeople)],
        recent: Default::default(),
    };
    let q = ProviderQuery {
        query: "viajes por libre".into(),
        lang: "es".into(),
        lang_explicit: false,
        freshness: pirgano_core::Freshness::Any,
        category: SearchCategory::Auto,
        near: None,
        limit: 5,
        deadline: None,
    };
    let mut group = ProviderGroup::default();
    group.scope.allow.push("youtube.com".into());
    let res = scoped.search_grouped(&q, &group).await.unwrap();
    assert_eq!(
        res.hits.iter().map(|h| h.url.as_str()).collect::<Vec<_>>(),
        [
            "https://m.youtube.com/@viajesporlibre",
            "https://www.youtube.com/@MochilerosTV",
        ]
    );
    assert_eq!(res.served_by, ["duckduckgo"]);
}

#[test]
fn exact_handles_and_session_matches_are_scoped() {
    let scoped = Scoped {
        kind: People,
        engines: vec![],
        recent: Default::default(),
    };
    let mut group = ProviderGroup::default();
    let mut entry = hit("https://www.instagram.com/a.baker/");
    entry.title = "A Baker | Recipes".into();
    let filter = Match::new("instagram.com", &[], People, "@a.baker");
    assert!(filter.url(&entry).is_some());
    assert!(
        filter
            .url(&hit("https://help.instagram.com/a.baker"))
            .is_none()
    );
    assert!(filter.url(&hit("https://instagram.com/a.baker2")).is_none());
    scoped
        .recent
        .lock()
        .unwrap()
        .push_back((Instant::now(), "bing", entry));
    assert_eq!(
        scoped.recall(&filter, &group).unwrap().served_by,
        ["recent", "bing"]
    );
    let filter = Match::new("instagram.com", &[], People, "A Baker");
    assert!(scoped.recall(&filter, &group).is_some());
    let wrong_host = Match::new("example.org", &[], People, "A Baker");
    assert!(scoped.recall(&wrong_host, &group).is_none());
    group.social = crate::providers::social::Batch::new(&[], &["BING".into()]);
    assert!(scoped.recall(&filter, &group).is_none());
    scoped.recent.lock().unwrap()[0].0 -= Duration::from_secs(301);
    assert!(scoped.recall(&filter, &ProviderGroup::default()).is_none());
}

#[test]
fn required_terms_and_exact_handles_are_not_approximate() {
    let filter = Match::new("example.org", &[], Pages, "+rail +Japan");
    assert!(
        filter
            .url(&rich_hit(
                "https://example.org/about",
                "Trains in Japan",
                ""
            ))
            .is_none()
    );
    assert!(
        filter
            .url(&rich_hit("https://example.org/rail", "Trains in Japan", ""))
            .is_some()
    );
    let filter = Match::new("youtube.com", &[], People, "@Tokyo");
    assert!(
        filter
            .url(&hit("https://www.youtube.com/c/Tokyo"))
            .is_none()
    );
    assert!(
        filter
            .url(&hit("https://www.youtube.com/@Tokyo/videos"))
            .is_some()
    );
    let filter = Match::new("youtube.com", &[], People, "@東京");
    assert!(
        filter
            .url(&hit("https://www.youtube.com/@%E6%9D%B1%E4%BA%AC"))
            .is_some()
    );
}

#[test]
fn unknown_sites_keep_distinct_paths_and_subdomains() {
    let key = |raw| dedupe_key(&url::Url::parse(raw).unwrap(), People).unwrap();
    assert_ne!(
        key("https://m.example.org/team/abc"),
        key("https://example.org/team/abc")
    );
    assert_ne!(
        key("https://example.org/team/ABC"),
        key("https://example.org/team/abc")
    );
    assert_ne!(
        key("https://youtube.com/channel/UCabc"),
        key("https://youtube.com/channel/UCAbc")
    );
    assert_eq!(
        key("https://old.reddit.com/u/ABC"),
        key("https://www.reddit.com/user/abc")
    );
}

struct Index(&'static str, Option<&'static str>);
#[async_trait]
impl SearchProvider for Index {
    fn name(&self) -> &'static str {
        self.0
    }
    async fn search(&self, _: &ProviderQuery) -> Result<Vec<RawHit>> {
        match self.1 {
            None => Err(PirganoError::Http("blocked HTTP 202".into())),
            Some("") => Ok(vec![]),
            Some(url) => Ok(vec![hit(url)]),
        }
    }
}

#[tokio::test]
async fn parallel_indexes_share_a_profile_vote_target_and_report_incomplete_misses() {
    let q = ProviderQuery {
        query: "@Travel".into(),
        lang: "en".into(),
        lang_explicit: false,
        freshness: pirgano_core::Freshness::Any,
        category: SearchCategory::General,
        near: None,
        limit: 1,
        deadline: None,
    };
    let mut group = ProviderGroup::default();
    group.scope.allow.push("youtube.com".into());
    let search = |first, second| Scoped {
        kind: People,
        engines: vec![
            Arc::new(Index("bing", first)),
            Arc::new(Index("rightdao", second)),
        ],
        recent: Default::default(),
    };
    let url = "https://www.youtube.com/@Travel";
    let both = search(Some(url), Some("https://m.youtube.com/@travel/videos"));
    let result = both.search_grouped(&q, &group).await.unwrap();
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.served_by, ["bing", "rightdao"]);
    assert_eq!(result.ranked_lists.len(), 2);
    assert!(
        result
            .ranked_lists
            .iter()
            .all(|(_, list)| list[0].url == url)
    );
    for scoped in [search(None, Some("")), search(Some(""), None)] {
        let err = scoped.search_grouped(&q, &group).await.unwrap_err();
        assert!(matches!(err, PirganoError::IncompleteSearch(_)));
        assert!(err.to_string().contains("HTTP 202"));
    }
    assert!(matches!(
        search(None, None).search_grouped(&q, &group).await,
        Err(PirganoError::Http(_))
    ));
    assert!(
        search(Some(""), Some(""))
            .search_grouped(&q, &group)
            .await
            .unwrap()
            .hits
            .is_empty()
    );
}

#[test]
fn topical_queries_need_evidence_beyond_one_generic_word() {
    let people = Match::new("example.org", &[], People, "open source maintainers");
    assert!(
        people
            .url(&rich_hit(
                "https://example.org/team/jane",
                "Open for business",
                ""
            ))
            .is_none()
    );
    assert!(
        people
            .url(&rich_hit(
                "https://example.org/team/jane",
                "Open source contributor",
                ""
            ))
            .is_some()
    );
    let planning = Match::new("travel.stackexchange.com", &[], People, "travel planning");
    assert!(
        planning
            .url(&hit("https://travel.stackexchange.com/users/123/airplane"))
            .is_none()
    );
    let threads = Match::new(
        "travel.stackexchange.com",
        &[],
        Discussions,
        "japan trip planner",
    );
    assert!(
        threads
            .url(&rich_hit(
                "https://travel.stackexchange.com/questions/7/road-trip-planner",
                "Trip planner",
                "Driving across the USA"
            ))
            .is_none()
    );
}

#[test]
fn numbered_author_archives_match_the_author_without_promoting_articles() {
    let filter = Match::new("example.org", &[], People, "@Ana");
    for path in ["author", "es/autor", "autores", "authors"] {
        let base = format!("https://example.org/{path}/Ana");
        let archive = hit(&format!("{base}/page/2/?utm_source=test"));
        assert_eq!(filter.url(&archive).unwrap().as_str(), base);
        assert!(candidate(&archive, "example.org", &[], Pages).is_none());
    }
    for path in [
        "author/Ana/page/0",
        "author/Ana/page/news",
        "posts/Ana/page/2",
        "author/login/page/2",
    ] {
        assert!(
            candidate(
                &hit(&format!("https://example.org/{path}")),
                "example.org",
                &[],
                People
            )
            .is_none()
        );
    }
}
