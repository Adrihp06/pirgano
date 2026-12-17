//! Exercise the real transport, citation and snapshot contracts on a loopback-only origin.
//! Verify dynamic values before normalising the ephemeral port for the comparison.
use super::{Runner, V, contracts::Mcp, fs, hash, json};
use anyhow::{Context, Result, ensure};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

#[allow(dead_code)]
#[path = "../../pirgano/tests/common/server.rs"]
mod server;
use server::{HttpResponse, TestServer};

const FIXTURE: &[u8] = include_bytes!("../fixtures/workflows.json");
const CONFIG: &str = "workflow.toml";
const RECIPE: &str =
    "item='li'\nnext='a[rel=next]'\nprovenance=true\n[fields]\nid='b'\namount='i'\n";

struct Origin {
    server: TestServer,
    stage: Arc<AtomicUsize>,
    paths: Arc<Mutex<Vec<String>>>,
}

impl Origin {
    fn new() -> Result<Self> {
        let pages: std::collections::BTreeMap<String, String> = serde_json::from_slice(FIXTURE)?;
        let stage = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let version = stage.clone();
        let log = paths.clone();
        let server = TestServer::start(move |request| {
            let path = &request.path;
            log.lock().unwrap().push(path.clone());
            let host = request.header("host").unwrap_or("");
            let port = host.rsplit(':').next().unwrap_or("");
            if path == "/redirect" {
                return HttpResponse::new(302, "")
                    .header("Location", format!("http://localhost:{port}/outside"));
            }
            let key = if path == "/listing" {
                format!("/listing/{}", version.load(Ordering::SeqCst))
            } else {
                path.clone()
            };
            let Some(template) = pages.get(&key) else {
                return HttpResponse::new(404, "absent");
            };
            let mime = match path.as_str() {
                "/robots.txt" | "/llms.txt" => "text/plain",
                "/sitemap.xml" => "application/xml",
                "/plugin" | "/sources" => "application/json",
                _ => "text/html; charset=utf-8",
            };
            HttpResponse::new(
                200,
                template.replace("{host}", host).replace("{port}", port),
            )
            .header("Content-Type", mime)
        });
        Ok(Self {
            server,
            stage,
            paths,
        })
    }

    fn url(&self, path: &str) -> String {
        self.server.url(path)
    }

    fn count(&self, path: &str) -> usize {
        self.paths
            .lock()
            .unwrap()
            .iter()
            .filter(|v| v.as_str() == path)
            .count()
    }

    fn fingerprint(&self, value: &V) -> String {
        hash(
            value
                .to_string()
                .replace(&self.url(""), "http://fixture.test")
                .replace(
                    &format!("http://localhost:{}", self.server.port()),
                    "http://other.test",
                ),
        )
    }
}

fn research(mcp: &mut Mcp, origin: &Origin, cases: &mut V) -> Result<()> {
    let query = format!("{} irrigation orchard", origin.url("/irrigation"));
    let result = mcp.call(
        "web_research",
        json!({
            "queries":[query], "allow_domains":["127.0.0.1"], "max_pages":2, "follow_links":1,
            "max_tokens":500, "output_format":"xml_citations", "rerank":"fast"
        }),
        false,
    )?;
    let chunks = result["chunks"].as_array().context("missing evidence")?;
    ensure!(
        result["source_trust"] == "untrusted_web"
            && result["total_tokens"].as_u64().is_some_and(|n| n <= 500),
        "unbounded research or trust escalation"
    );
    let mut citations = vec![];
    for (index, c) in chunks.iter().enumerate() {
        let content = c["content"].as_str().context("empty citation")?;
        ensure!(
            c["content_sha256"] == hash(content)
                && c["citation_id"] == index + 1
                && c["source_kind"] == "page",
            "invalid citation identity or digest"
        );
        ensure!(
            result["formatted"]
                .as_str()
                .is_some_and(|s| s.contains(c["url"].as_str().unwrap_or("missing"))),
            "missing formatted citation URL"
        );
        citations.push(json!([
            c["citation_id"],
            c["url"],
            // The body can include local Markdown links with the ephemeral port.
            // Compare their normalized content only after verifying the actual digest.
            content,
            c["providers"]
        ]));
    }
    for (path, provider, claim) in [
        ("/irrigation", "direct_url", "26 litres"),
        ("/irrigation/detail", "followed_link", "7 litres"),
    ] {
        ensure!(
            chunks.iter().any(|c| c["url"] == origin.url(path)
                && c["providers"] == json!([provider])
                && c["content"].as_str().is_some_and(|s| s.contains(claim))),
            "misattributed fact from {provider}"
        );
        ensure!(origin.count(path) == 1, "page request budget exceeded");
    }
    cases["workflows/research"] = json!({"citations":origin.fingerprint(&json!(citations)), "count":chunks.len(), "tokens":result["total_tokens"]});

    let snippet = mcp.call(
        "web_research",
        json!({"queries":["orchard irrigation"],"providers":["fixture"],"max_pages":0}),
        false,
    )?;
    let c = &snippet["chunks"][0];
    ensure!(
        c["source_kind"] == "search_snippet"
            && c["url"] == origin.url("/unread")
            && c["providers"] == json!(["fixture"])
            && c["content"]
                .as_str()
                .is_some_and(|s| s.contains("recalibration") && c["content_sha256"] == hash(s)),
        "unread page cited or unverified snippet omitted"
    );
    cases["workflows/snippet"] =
        json!({"kind":c["source_kind"],"sha256":c["content_sha256"],"providers":c["providers"]});
    let rejected=mcp.call("web_research",json!({"queries":[origin.url("/redirect"), origin.url("/hidden")],"deny_domains":["localhost"]}),false)?;
    let mut blocked: Vec<&str> = rejected["skipped_urls"]
        .as_array()
        .context("missing rejection reason")?
        .iter()
        .filter_map(|s| s["status"].as_str())
        .collect();
    blocked.sort_unstable();
    ensure!(
        rejected["chunks"] == json!([]) && blocked == ["blocked", "robots_disallowed"],
        "domain or robots restriction violated"
    );
    cases["workflows/scope"] = json!({"statuses":blocked});
    Ok(())
}

fn linked_sources(mcp: &mut Mcp, origin: &Origin, cases: &mut V) -> Result<()> {
    let result = mcp.call(
        "web_search",
        json!({
            "queries":["reservoir readings"],"providers":["sources"],"fetch_top":1,"follow_links":1
        }),
        false,
    )?;
    let page = &result["fetched_pages"][0];
    ensure!(
        page["final_url"] == origin.url("/summary")
            && page["subpages_fetched"] == json!([origin.url("/appendix")]),
        "fetch_top did not follow one link"
    );
    let content = page["content"].as_str().context("missing linked content")?;
    let spans = page["content_sources"]
        .as_array()
        .context("missing linked attribution")?;
    ensure!(spans.len() == 2, "incorrect number of cited passages");
    for (span, (path, claim)) in spans
        .iter()
        .zip([("/summary", "Reykjavík"), ("/appendix", "83 litres")])
    {
        let start = span["start_byte"].as_u64().context("missing start")? as usize;
        let end = span["end_byte"].as_u64().context("missing end")? as usize;
        let excerpt = content
            .get(start..end)
            .context("invalid UTF-8 byte offsets")?;
        ensure!(
            excerpt.contains(claim)
                && span["url"] == origin.url(path)
                && span["sha256"] == hash(excerpt),
            "linked passage attribution drift"
        );
    }
    let focus = mcp.call(
        "web_fetch",
        json!({"urls":[origin.url("/summary")],"query":"photosynthesis","max_tokens":12}),
        false,
    )?;
    ensure!(
        focus["pages"][0]["focus_matched"] == false
            && focus["pages"][0]["token_count"]
                .as_u64()
                .is_some_and(|n| n <= 12),
        "unmatched reading mislabelled or over budget"
    );
    cases["workflows/linked_sources"] = json!({"excerpt":origin.fingerprint(&page["content"]),"publishers":origin.fingerprint(&page["subpages_fetched"]),"count":spans.len(),"focus_matched":false});
    Ok(())
}

fn mapping(mcp: &mut Mcp, origin: &Origin, cases: &mut V) -> Result<()> {
    let map = mcp.call(
        "web_map",
        json!({"domain":origin.url("/"),"limit":10}),
        false,
    )?;
    let urls = map["urls"].as_array().context("missing site map")?;
    ensure!(
        map["source_trust"] == "untrusted_web"
            && urls.len() == 3
            && urls.iter().all(|u| u["url"]
                .as_str()
                .is_some_and(|s| s.starts_with(&origin.url("/")))),
        "map lost or duplicated links or included another origin"
    );
    ensure!(
        urls.iter()
            .any(|u| u["url"] == origin.url("/irrigation/detail")
                && u["lastmod"] == "2026-03-04"
                && u["discovered_via"] == "sitemap.xml"),
        "sitemap provenance lost"
    );
    let ranked = mcp.call(
        "web_map",
        json!({"domain":origin.url("/"),"limit":1,"query":"irrigation schedule"}),
        false,
    )?;
    ensure!(
        ranked["urls"].as_array().is_some_and(|v| v.len() == 1)
            && ranked["urls"][0]["url"] == origin.url("/irrigation")
            && ranked["urls"][0]["discovered_via"] == "llms.txt",
        "map truncated before ranking"
    );
    cases["workflows/map"] = json!({"urls":origin.fingerprint(&map["urls"]), "ranked":origin.fingerprint(&ranked["urls"])});
    let start = origin.paths.lock().unwrap().len();
    let directory = mcp.call(
        "web_map",
        json!({"domain":origin.url("/directory"),"from_page":true,"query":"guia practica","limit":1}),
        false,
    )?;
    let url = &directory["urls"][0];
    ensure!(
        directory["index_url"] == origin.url("/directory")
            && url["title"] == "Guía práctica"
            && url["url"] == origin.url("/irrigation")
            && url["discovered_via"] == "html"
            && directory["urls"].as_array().is_some_and(|v| v.len() == 1)
            && origin.paths.lock().unwrap()[start..] == ["/directory"],
        "directory mode lost provenance or followed another link"
    );
    cases["workflows/directory"] = json!({"source":origin.fingerprint(&directory["index_url"]),"links":origin.fingerprint(&directory["urls"])});
    Ok(())
}

fn listing(runner: &Runner, mcp: &mut Mcp, origin: &Origin, cases: &mut V) -> Result<()> {
    let url = origin.url("/listing");
    let request = json!({"url":url,"recipe":{"item":"li","next":"a[rel=next]","provenance":true,"fields":{"id":"b","amount":"i"}},"pages":2});
    let output = mcp.call("web_scrape", request.clone(), false)?;
    let rows = output["rows"].as_array().context("listing missing rows")?;
    ensure!(
        rows.len() == 2 && output["truncated"] == false,
        "listing incomplete"
    );
    for (row, (id, amount)) in rows.iter().zip([("東", "26"), ("west", "7")]) {
        ensure!(
            row["id"] == id
                && row["amount"] == amount
                && row["_listing_sha256"]
                    == hash(serde_json::to_vec(&json!({"amount":amount,"id":id}))?),
            "listing value or digest changed"
        );
        let fields: V = serde_json::from_str(
            row["_listing_provenance"]
                .as_str()
                .context("missing field provenance")?,
        )?;
        for (key, value, selector) in [("id", id, "b"), ("amount", amount, "i")] {
            ensure!(
                fields[key]["sha256"] == hash(value)
                    && fields[key]["selector"] == selector
                    && fields[key]["url"] == url
                    && fields[key]["snippet"] == value,
                "wrong listing field attribution"
            );
        }
    }
    cases["workflows/scrape"] = json!({"rows":origin.fingerprint(&output["rows"])});

    let auto = runner.call(
        &["-c", CONFIG, "scrape", &origin.url("/auto"), "--auto"],
        false,
    )?;
    ensure!(
        auto["tables"][0]["headers"] == json!(["Season", "Litres"])
            && auto["tables"][0]["rows"]
                .as_array()
                .is_some_and(|r| r.len() == 2)
            && auto["documents"][0]["url"] == origin.url("/report.pdf")
            && auto["jsonld"][0]["name"] == "Water usage"
            && auto["truncated"] == false,
        "automatic structured discovery failed"
    );
    cases["workflows/auto"] = json!({"collections":origin.fingerprint(&auto)});

    // An isolated profile must not inherit the fixture's private-network permission.
    let count = origin.count("/listing");
    let mut watch = Mcp::start(runner, &["--profile", "watch", "mcp"])?;
    watch.call("web_watch", json!({"request":request,"key":"id"}), true)?;
    ensure!(
        origin.count("/listing") == count,
        "watch profile inherited loopback permission"
    );
    drop(watch);

    let args = [
        "-c",
        CONFIG,
        "watch",
        &url,
        "--recipe",
        "recipe.toml",
        "--key",
        "id",
        "--pages",
        "2",
        "--changes-only",
    ];
    let mut polls = vec![];
    for phase in 0..=3 {
        origin.stage.store(phase, Ordering::SeqCst);
        if phase == 2 {
            let res = runner.execute(runner.command().args(args), None)?;
            ensure!(
                !res.status.success()
                    && String::from_utf8_lossy(&res.stderr).contains("incomplete scan")
                    && origin.count("/incomplete") == 1,
                "incomplete scan did not fail safely"
            );
            continue;
        }
        let poll = runner.call(&args, false)?;
        ensure!(
            poll["initial"] == (phase == 0) && poll["count"] == 2 && poll.get("rows").is_none(),
            "unexpected watch state"
        );
        let changes = poll["changes"]
            .as_array()
            .context("watch changes missing")?;
        match phase {
            0 => ensure!(
                changes.len() == 2 && changes.iter().all(|c| c["kind"] == "added"),
                "missing baseline"
            ),
            1 => ensure!(changes.is_empty(), "presentation-only change reported"),
            _ => {
                ensure!(
                    changes.len() == 3
                        && changes.iter().any(|c| c["kind"] == "updated"
                            && c["id"] == "東"
                            && c["previous"]["amount"] == "26"
                            && c["row"]["amount"] == "25")
                        && changes
                            .iter()
                            .any(|c| c["kind"] == "removed" && c["id"] == "west")
                        && changes
                            .iter()
                            .any(|c| c["kind"] == "added" && c["id"] == "north"),
                    "partial scan contaminated the last complete snapshot"
                );
            }
        }
        polls.push(origin.fingerprint(&poll));
    }
    cases["workflows/watch"] =
        json!({"polls":polls, "incomplete_rejected":true, "profile_isolated":true});
    Ok(())
}

pub(super) fn run(runner: &Runner, report: &mut V) -> Result<()> {
    let site = Origin::new()?;
    fs::write(
        runner.home.path().join(CONFIG),
        format!(
            "[fetch]\nallow_private_ips=true\nper_domain_rps=100\n[[providers.http_plugins]]\nname='fixture'\nurl='{}'\n[[providers.http_plugins]]\nname='sources'\nurl='{}'\n",
            site.url("/plugin"),
            site.url("/sources")
        ),
    )?;
    fs::write(runner.home.path().join("recipe.toml"), RECIPE)?;
    report["inputs"]["workflows"] = json!({"version":1,"html":hash(FIXTURE),"recipe":hash(RECIPE)});
    let cases = &mut report["cases"];
    let mut mcp = Mcp::start(runner, &["-c", CONFIG, "mcp", "--full"])?;
    research(&mut mcp, &site, cases)?;
    mapping(&mut mcp, &site, cases)?;
    linked_sources(&mut mcp, &site, cases)?;
    listing(runner, &mut mcp, &site, cases)?;
    let requests = site.paths.lock().unwrap();
    ensure!(
        !requests.iter().any(|s| matches!(
            s.split('?').next().unwrap_or(""),
            "/unread" | "/report.pdf" | "/hidden" | "/outside" | "/private.xml" | "/foreign"
        )),
        "forbidden fixture request"
    );
    Ok(())
}
