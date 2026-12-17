//! Exercise the real full MCP tool and CLI against a disposable loopback origin.
mod common;

use common::*;
use serde_json::{Value, json};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Fixture {
    server: TestServer,
    requests: Arc<Mutex<Vec<String>>>,
    root: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let server = TestServer::start(move |request| {
            let path = request.path.as_str();
            log.lock().unwrap().push(path.to_string());
            let host = request.header("host").unwrap();
            let denied = host.replace("127.0.0.1", "localhost");
            match path {
                "/robots.txt" => HttpResponse::new(200, "User-agent: *\nDisallow: /hidden\n"),
                "/repaired" => HttpResponse::new(200, r#"
                    <html><title>Orchard log</title><article>
                    <strong><p>The east orchard was watered on Monday morning.
                    <span hidden>PrivateMarker</span><!-- HiddenMarker -->
                    The west orchard was watered on Wednesday afternoon.</strong></p>
                    <p>Engineers verified the measurements independently after the irrigation cycle. The figures will appear in the seasonal report.</p>
                    </article></html>"#).header("Content-Type","text/html"),
                "/start" => HttpResponse::new(200, format!(r#"
                    <html><title>Orchard experiment</title><article>
                    <h1>Orchard records</h1>
                    <p>The orchard irrigation controller saved thirty litres in April. We logged every measurement during the morning shift and checked the readings a second time.</p>
                    <p>The sensor hardware is calibrated on the same calendar every year. Our public report includes the data for each variety.</p>
                    <a href="http://{denied}/secret">Orchard irrigation controller experiment</a>
                    <a href="/detail">Orchard irrigation records</a>
                    </article></html>"#)).header("Content-Type","text/html"),
                "/alias" => HttpResponse::new(302, "").header("Location", "/self"),
                "/directory" => HttpResponse::new(302, "").header("Location", "/catalog/index.html"),
                "/catalog/index.html" => HttpResponse::new(200, format!(r#"
                    <a href="water#top">General</a>
                    <a href="http://{denied}/secret">Información hídrica</a>
                    <a href="/other">Información</a>
                    <a href="water#details">Información hídrica</a>"#)).header("Content-Type","text/html"),
                "/self" => HttpResponse::new(200, "<article><p>The irrigation journal gives the orchard team a complete watering schedule and records each test result. Every farm has a different arrangement.</p><a href='/self'>Orchard irrigation journal</a></article>").header("Content-Type","text/html"),
                "/slow" => {
                    std::thread::sleep(Duration::from_millis(120));
                    HttpResponse::new(200,"The orchard irrigation log records the slow page. ".repeat(4)).header("Content-Type","text/plain")
                }
                "/redirect" => HttpResponse::new(302, "").header("Location", format!("http://{denied}/secret")),
                "/disallowed" => HttpResponse::new(302, "").header("Location","/hidden"),
                "/bad-hop" => HttpResponse::new(200, "<article><p>Orchard irrigation controller reports are published here along with the winter evaluation for regional growers and the water board. The following page contains the raw measurements.</p><a href='/broken'>Orchard irrigation records</a></article>").header("Content-Type", "text/html"),
                "/plugin" => HttpResponse::new(200, json!({"hits":[
                    {"url": format!("http://{host}/broken?utm_campaign=fixture"), "title":"Orchard irrigation", "snippet":"Orchard irrigation information from a search result only."}
                ]}).to_string()).header("Content-Type", "application/json"),
                "/multiple" => HttpResponse::new(200, json!({"hits":[
                    {"url": format!("http://{host}/crop.zip?view=1"), "title":"Orchard irrigation dataset"},
                    {"url": format!("http://{host}/file.pdf?ref=arxiv.org"), "title":"Orchard irrigation report"},
                    {"url": format!("http://{denied}/secret"), "title":"Orchard irrigation private"},
                    {"url": format!("http://{host}/detail"), "title":"Orchard irrigation flow"},
                    {"url": format!("http://{host}/slow"), "title":"Orchard irrigation schedule"},
                    {"url": format!("http://{host}/broken"), "title":"Orchard irrigation reference","snippet":"Orchard irrigation index abstract."}
                ]}).to_string()).header("Content-Type", "application/json"),
                "/hidden" | "/secret" => HttpResponse::new(200, "The orchard irrigation controller contains a private reading. This text must never appear in a restricted request. ".repeat(3)).header("Content-Type","text/plain"),
                "/detail" => HttpResponse::new(200, "The orchard irrigation flow meter measured 24 litres on Tuesday. The reservoir was full. The engineer published the timetables for the growers in a separate appendix. ".repeat(3)).header("Content-Type", "text/plain"),
                _ => HttpResponse::new(404, "missing"),
            }
        });
        let root = TempDir::new("research");
        std::fs::write(root.path().join("config.toml"), format!(
            "[fetch]\nallow_private_ips=true\nper_domain_rps=100\n[[providers.http_plugins]]\nname='fixture'\nurl='{}'\n[[providers.http_plugins]]\nname='batchprobe'\nurl='{}'\n", server.url("/plugin"), server.url("/multiple")
        )).unwrap();
        Self {
            server,
            requests,
            root,
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        isolated_env(&mut cmd, self.root.path());
        cmd.env("PIRGANO_KEYLESS", "1")
            .arg("-c")
            .arg(self.root.path().join("config.toml"));
        cmd
    }

    fn mcp(&self) -> McpClient {
        McpClient::start(
            self.command().args(["mcp", "--full"]),
            Duration::from_secs(12),
        )
        .unwrap()
    }

    fn paths(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

fn research(client: &mut McpClient, args: Value) -> Value {
    let output = client.call_tool("web_research", args).unwrap();
    serde_json::from_str(&output).unwrap()
}

#[test]
fn directory_mapping_ranks_after_redirect_without_searching_or_reading_targets() {
    let f = Fixture::new();
    let output = f
        .command()
        .args([
            "map",
            &f.server.url("/directory"),
            "--from-page",
            "--query",
            "informacion hidrica",
            "--limit",
            "1",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let map: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(map["index_url"], f.server.url("/catalog/index.html"));
    assert_eq!(
        map["urls"],
        json!([{
            "url":f.server.url("/catalog/water"), "title":"Información hídrica", "discovered_via":"html"
        }])
    );
    assert_eq!(
        f.paths(),
        ["/robots.txt", "/directory", "/catalog/index.html"]
    );
}

#[test]
fn directory_block_or_miss_never_triggers_fallback_discovery() {
    let f = Fixture::new();
    let mut mcp = f.mcp();
    for (path, crawl, expect_warning) in [
        ("/start", true, true),
        ("/hidden", false, true),
        ("/redirect", false, true),
        ("/start", false, false),
    ] {
        let output = mcp
            .call_tool(
                "web_map",
                json!({
                    "domain":f.server.url(path), "from_page":true, "query":"privatequery",
                    "include_common_crawl":crawl
                }),
            )
            .unwrap();
        let map: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(map["urls"], json!([]));
        assert_eq!(map.get("warnings").is_some(), expect_warning, "{map}");
        if crawl {
            assert!(f.paths().is_empty());
        }
    }
    assert_eq!(f.paths(), ["/robots.txt", "/redirect", "/start"]);
}

#[test]
fn explicit_urls_redirects_and_robots_are_checked_on_every_hop() {
    let f = Fixture::new();
    let mut mcp = f.mcp();
    let blocked = f.server.url("/secret").replace("127.0.0.1", "localhost.");
    let output = research(
        &mut mcp,
        json!({
            "queries":[blocked, f.server.url("/redirect"), f.server.url("/disallowed")],
            "deny_domains":["LOCALHOST"], "follow_links":2
        }),
    );
    assert_eq!(output["chunks"], json!([]), "{output}");
    let failed = output["skipped_urls"].as_array().unwrap();
    assert_eq!(
        failed.iter().filter(|s| s["status"] == "blocked").count(),
        2,
        "{output}"
    );
    assert!(failed.iter().any(|s| s["status"] == "robots_disallowed"));
    assert!(!f.paths().iter().any(|p| p == "/secret" || p == "/hidden"));
}

#[test]
fn cached_redirect_cannot_leak_across_scopes() {
    let f = Fixture::new();
    let mut mcp = f.mcp();
    let url = f.server.url("/redirect");
    let open = research(&mut mcp, json!({"queries":[url]}));
    assert!(open.to_string().contains("private reading"), "{open}");
    let restricted = research(
        &mut mcp,
        json!({"queries":[url],"allow_domains":["127.0.0.1"]}),
    );
    assert_eq!(restricted["chunks"], json!([]), "{restricted}");
    assert_eq!(restricted["skipped_urls"][0]["status"], "blocked");
    assert_eq!(f.paths().iter().filter(|p| *p == "/secret").count(), 1);
}

#[test]
fn source_attribution_and_budgets_survive_link_expansion() {
    let f = Fixture::new();
    let mut mcp = f.mcp();
    let query = format!("{} orchard irrigation", f.server.url("/start"));
    let output = research(
        &mut mcp,
        json!({
            "queries":[query], "allow_domains":["127.0.0.1"], "max_pages":2, "follow_links":1,
            "max_tokens":500, "output_format":"xml_citations", "rerank":"precision"
        }),
    );
    assert_eq!(output["source_trust"], "untrusted_web");
    assert!(output["rerank_used"].as_str().unwrap().contains("fallback"));
    let chunks = output["chunks"].as_array().unwrap();
    for (path, provider) in [("/start", "direct_url"), ("/detail", "followed_link")] {
        assert!(
            chunks.iter().any(|c| c["url"] == f.server.url(path)
                && c["source_kind"] == "page"
                && c["providers"] == json!([provider])
                && c["content_sha256"].as_str().unwrap().len() == 64),
            "{output}"
        );
    }
    assert!(
        output["formatted"]
            .as_str()
            .unwrap()
            .contains("kind=\"page\"")
    );
    assert!(!f.paths().iter().any(|p| p == "/secret"));
    let narrowed = research(
        &mut mcp,
        json!({
            "queries":[query, f.server.url("/never")], "max_pages":1, "follow_links":3, "max_tokens":15
        }),
    );
    assert!(narrowed["total_tokens"].as_u64().unwrap() <= 15);
    assert_eq!(narrowed["skipped_urls"][0]["reason"], "max_pages reached");
    assert!(!f.paths().iter().any(|p| p == "/never"));
}

#[test]
fn search_snippets_are_distinguished_from_fetched_pages() {
    let f = Fixture::new();
    let mut mcp = f.mcp();
    for limit in [0, 1] {
        let output = research(
            &mut mcp,
            json!({
                "queries":["orchard irrigation"],"providers":["fixture"],"max_pages":limit
            }),
        );
        let c = &output["chunks"][0];
        assert_eq!(c["source_kind"], "search_snippet", "{output}");
        assert_eq!(c["providers"], json!(["fixture"]));
        assert_eq!(c["url"], f.server.url("/broken"));
        assert_eq!(f.paths().iter().filter(|p| *p == "/broken").count(), limit);
    }
}

#[test]
fn unused_link_slots_fund_new_eligible_search_results_only() {
    let f = Fixture::new();
    let mut mcp = f.mcp();
    let output = research(
        &mut mcp,
        json!({
            "queries":["orchard irrigation"],"providers":["batchprobe"],"max_pages":3,
            "follow_links":2, "allow_domains":["127.0.0.1"],"max_per_domain":6
        }),
    );
    let mut paths = f.paths();
    paths.sort_unstable();
    assert_eq!(
        paths,
        ["/broken", "/detail", "/multiple", "/robots.txt", "/slow"],
        "{output}"
    );
    for (url, kind) in [
        ("/detail", "page"),
        ("/slow", "page"),
        ("/broken", "search_snippet"),
    ] {
        assert!(
            output["chunks"].as_array().unwrap().iter().any(|c| {
                c["url"] == f.server.url(url)
                    && c["source_kind"] == kind
                    && c["providers"] == json!(["batchprobe"])
            }),
            "{output}"
        );
    }
}

#[test]
fn failed_followed_link_spends_its_reserved_slot() {
    let f = Fixture::new();
    let mut mcp = f.mcp();
    let output = research(
        &mut mcp,
        json!({
            "queries":[f.server.url("/bad-hop"),"orchard irrigation"],
            "providers":["batchprobe"],"max_pages":2,"follow_links":1,
            "allow_domains":["127.0.0.1"],"max_per_domain":6
        }),
    );
    let mut paths = f.paths();
    paths.sort_unstable();
    assert_eq!(
        paths,
        ["/bad-hop", "/broken", "/multiple", "/robots.txt"],
        "{output}"
    );
}

#[test]
fn cli_reports_failed_hops_and_zero_page_reads() {
    let f = Fixture::new();
    for pages in [0, 2] {
        let result = f
            .command()
            .args([
                "research",
                &format!("{} orchard irrigation", f.server.url("/bad-hop")),
                "--max-pages",
                &pages.to_string(),
                "--follow-links",
                "1",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let output: Value = serde_json::from_slice(&result.stdout).unwrap();
        if pages == 0 {
            assert!(f.paths().is_empty());
            assert_eq!(output["chunks"], json!([]));
        } else {
            assert_eq!(
                output["skipped_urls"][0]["url"],
                f.server.url("/broken"),
                "{output}"
            );
            assert!(f.paths().iter().any(|p| p == "/broken"));
        }
    }
}

#[test]
fn explicit_robots_exception_cannot_populate_the_automated_cache() {
    let f = Fixture::new();
    let mut mcp = f.mcp();
    let url = f.server.url("/hidden");
    let explicit = mcp
        .call_tool(
            "web_fetch",
            json!({"urls":[url],"ignore_robots":true,"extract_links":true}),
        )
        .unwrap();
    assert!(explicit.contains("private reading"));
    let automated = mcp.call_tool("web_fetch", json!({"urls":[url]})).unwrap();
    assert!(automated.contains("robots_disallowed"), "{automated}");
    assert!(!automated.contains("private reading"));
    assert_eq!(f.paths().iter().filter(|p| *p == "/hidden").count(), 1);
}

#[test]
fn redirect_alias_is_not_followed_twice_or_counted_as_an_independent_source() {
    let f = Fixture::new();
    let mut mcp = f.mcp();
    let output = research(
        &mut mcp,
        json!({
            "queries":[format!("{} irrigation journal",f.server.url("/alias"))],"follow_links":2,"max_pages":3
        }),
    );
    assert_eq!(
        output["chunks"][0]["url"],
        f.server.url("/self"),
        "{output}"
    );
    assert_eq!(f.paths().iter().filter(|p| *p == "/self").count(), 1);
}

#[test]
fn malformed_scope_and_zero_limit_do_not_issue_requests() {
    let f = Fixture::new();
    let mut mcp = f.mcp();
    let output = research(
        &mut mcp,
        json!({"queries":[f.server.url("/start")],"deny_domains":["https://localhost"]}),
    );
    assert_eq!(output["chunks"], json!([]));
    let map: Value = serde_json::from_str(
        &mcp.call_tool("web_map", json!({"domain":f.server.url("/"),"limit":0}))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(map["urls"], json!([]));
    assert!(map["warnings"].as_array().is_some_and(|v| !v.is_empty()));
    assert!(f.paths().is_empty(), "{:?}", f.paths());
}

#[test]
fn repaired_html_preserves_visible_text_and_the_lite_mcp_session() {
    let f = Fixture::new();
    let mut mcp = McpClient::start(f.command().arg("mcp"), Duration::from_secs(12)).unwrap();
    let fetch = |client: &mut McpClient, path: &str| {
        let out = client
            .call_tool("web_fetch", json!({"url":f.server.url(path)}))
            .unwrap();
        let page: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(page["url"], f.server.url(path));
        page["content"].as_str().unwrap().to_string()
    };
    let repaired = fetch(&mut mcp, "/repaired");
    for visible in ["east orchard", "west orchard", "seasonal report"] {
        assert!(repaired.contains(visible), "{repaired}");
    }
    assert!(!repaired.contains("PrivateMarker"));
    assert!(!repaired.contains("HiddenMarker"));
    // A worker abort must fail the next call on the same connection.
    assert!(fetch(&mut mcp, "/detail").contains("24 litres"));
}

#[test]
fn multi_fetch_keeps_input_order_under_load() {
    let f = Fixture::new();
    let mut mcp = f.mcp();
    let urls = [f.server.url("/slow"), f.server.url("/detail")];
    let fetch: Value =
        serde_json::from_str(&mcp.call_tool("web_fetch", json!({"urls":urls})).unwrap()).unwrap();
    for (i, u) in urls.iter().enumerate() {
        assert_eq!(fetch["pages"][i]["url"], *u);
    }
}

#[test]
fn streamed_research_uses_one_provider_pass_and_keeps_direct_urls_private() {
    let f = Fixture::new();
    let addr = format!("127.0.0.1:{}", free_port());
    let mut guard = ChildGuard::new(
        f.command()
            .args(["serve", "--bind", &addr])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let ready = (0..100).any(|_| {
        assert!(guard.child_mut().try_wait().unwrap().is_none());
        std::thread::sleep(Duration::from_millis(30));
        http_request(&addr, "GET", "/health", &[], &[]).ok() == Some(200)
    });
    assert!(ready);
    let stream = |args: Value| {
        let (status, body) = http_response(
            &addr,
            "POST",
            "/v1/research/stream",
            &[("Content-Type", "application/json")],
            args.to_string().as_bytes(),
        )
        .unwrap();
        assert_eq!(status, 200, "{body}");
        body.replace("\r\n", "\n")
            .split("\n\n")
            .filter(|s| !s.is_empty() && !s.starts_with(':'))
            .map(|s| {
                let mut lines = s.lines();
                let name = lines
                    .next()
                    .unwrap()
                    .strip_prefix("event: ")
                    .unwrap()
                    .to_string();
                let data: Value =
                    serde_json::from_str(lines.next().unwrap().strip_prefix("data: ").unwrap())
                        .unwrap();
                (name, data)
            })
            .collect::<Vec<_>>()
    };
    let query =
        stream(json!({"queries":["orchard irrigation"],"providers":["fixture"],"max_pages":0}));
    assert_eq!(query.len(), 2, "{query:?}");
    assert_eq!(query[0].0, "provider_batch");
    assert_eq!(query[1].0, "research_result");
    assert_eq!(query[1].1["provider_stats"], json!([query[0].1]));
    assert_eq!(query[1].1["chunks"][0]["source_kind"], "search_snippet");
    assert_eq!(f.paths(), ["/plugin"]);
    let direct = stream(json!({"queries":[f.server.url("/detail")],"providers":["fixture"]}));
    assert_eq!(direct.len(), 1, "{direct:?}");
    assert_eq!(direct[0].0, "research_result");
    assert_eq!(direct[0].1["chunks"][0]["source_kind"], "page");
    assert_eq!(f.paths(), ["/plugin", "/robots.txt", "/detail"]);
}
