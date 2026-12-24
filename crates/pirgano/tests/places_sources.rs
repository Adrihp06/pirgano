//! `places-batch --sources` against loopback registries and sites.
mod common;

use common::*;
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::Duration;
use url::form_urlencoded;

/// One item both registries know. Places stand a degree apart, so the latitude finds it.
#[derive(Clone)]
struct Spot {
    qid: String,
    name: &'static str,
    description: &'static str,
    lat: f64,
    lon: f64,
    website: Option<String>,
}

fn spot(number: u32, name: &'static str, website: Option<String>) -> Spot {
    Spot {
        qid: format!("Q{number}00"),
        name,
        description: "castle in Lakeside",
        lat: f64::from(number),
        lon: 1.0,
        website,
    }
}

fn place(number: u32, name: &str) -> Value {
    json!({"id": format!("p{number}"), "name": name, "type": "castle", "country": "ES",
           "lat": number, "lon": 1})
}

fn ids(list: &[&str]) -> Value {
    list.iter()
        .map(|id| json!({"rank": "normal", "mainsnak": {"datavalue": {"value": {"id": id}}}}))
        .collect()
}

fn registries(spots: Vec<Spot>) -> TestServer {
    TestServer::start(move |request| {
        if request.path == "/overpass" {
            let form = form_urlencoded::parse(request.body.as_bytes());
            let query = form.map(|(_, v)| v.into_owned()).collect::<String>();
            let mut elements = Vec::new();
            for (part, text) in query.split("make part").skip(1).enumerate() {
                elements.push(json!({"type": "part", "id": part, "tags": {"n": part.to_string()}}));
                for s in &spots {
                    if text.contains(&format!(",{},", s.lat)) {
                        elements.push(json!({
                            "type": "node", "id": s.lat, "lat": s.lat, "lon": s.lon,
                            "timestamp": "2026-01-02T00:00:00Z",
                            "tags": {"name": s.name, "wikidata": s.qid, "historic": "castle",
                                     "opening_hours": "Mo-Su 09:00-12:00"},
                        }));
                    }
                }
            }
            return HttpResponse::new(200, json!({"elements": elements}).to_string());
        }
        let query = request.path.split_once('?').map_or("", |(_, q)| q);
        let wanted = form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == "ids")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        let mut entities = serde_json::Map::new();
        for id in wanted.split('|') {
            let entity = match id {
                "Q1" => json!({"labels": {"en": {"value": "Spain"}}, "claims": {"P297": [
                    {"rank": "normal", "mainsnak": {"datavalue": {"value": "ES"}}}]}}),
                "Q2" => json!({"labels": {"en": {"value": "Lakeside"}}}),
                _ => {
                    let Some(s) = spots.iter().find(|s| s.qid == id) else {
                        continue;
                    };
                    let mut claims = json!({"P17": ids(&["Q1"]), "P131": ids(&["Q2"]), "P625": [
                        {"mainsnak": {"datavalue": {"value": {"latitude": s.lat, "longitude": s.lon}}}}]});
                    if let Some(url) = &s.website {
                        claims["P856"] =
                            json!([{"rank": "normal", "mainsnak": {"datavalue": {"value": url}}}]);
                    }
                    json!({"labels": {"en": {"value": s.name}}, "claims": claims,
                           "descriptions": {"en": {"value": s.description}}})
                }
            };
            entities.insert(id.to_owned(), entity);
        }
        HttpResponse::new(
            200,
            json!({"entities": entities, "query": {"search": []}}).to_string(),
        )
    })
}

fn page(title: &str, body: &str) -> HttpResponse {
    let filler = "Thick walls look over the water and the old road. ".repeat(4);
    HttpResponse::new(
        200,
        format!("<html><head><title>{title}</title></head><body><h1>{title}</h1>{body}<p>{filler}</p></body></html>"),
    )
    .header("Content-Type", "text/html; charset=utf-8")
}

fn robots(request: &HttpRequest) -> Option<HttpResponse> {
    (request.path == "/robots.txt")
        .then(|| HttpResponse::new(200, "User-agent: *\nDisallow: /private\n"))
}

fn run_with(root: &Path, registry: &TestServer, input: &str, robots_ms: u64) -> Vec<Value> {
    let config = root.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[general]\ncache_dir = \"{}\"\n[fetch]\nallow_private_ips = true\n\
             per_domain_rps = 1000\nrobots_timeout_ms = 1\n[places_batch]\n\
             robots_timeout_ms = {robots_ms}\nwikidata_url = \"{}\"\noverpass_url = \"{}\"\n\
             wikipedia_url = \"{}\"\n",
            root.join("cache").display(),
            registry.url("/wikidata"),
            registry.url("/overpass"),
            registry.url("/{lang}"),
        ),
    )
    .unwrap();
    let output = root.join("out.jsonl");
    let mut cmd = Command::new(BIN);
    isolated_env(&mut cmd, root);
    let mut child = cmd
        .args(["--config"])
        .arg(&config)
        .args(["places-batch", "--sources", "--output"])
        .arg(&output)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
    std::fs::read_to_string(&output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn run(registry: &TestServer, places: &[Value]) -> Vec<Value> {
    let root = TempDir::new("places-sources-");
    let input: String = places.iter().map(|p| format!("{p}\n")).collect();
    run_with(root.path(), registry, &input, 5_000)
}

fn row<'a>(rows: &'a [Value], id: &str) -> &'a Value {
    rows.iter().find(|r| r["id"] == id).unwrap()
}

#[test]
fn namesakes_are_ambiguous_and_get_no_sources() {
    let site = TestServer::start(|r| robots(&r).unwrap_or_else(|| page("Rowan Castle", "")));
    let mut twin = spot(1, "Rowan Castle", Some(site.url("/")));
    twin.qid = "Q900".into();
    twin.lon = 1.001;
    let registry = registries(vec![
        spot(1, "Rowan Castle", Some(site.url("/"))),
        twin,
        spot(2, "Birch Castle", None),
    ]);
    let mut abroad = place(2, "Birch Castle");
    abroad["country"] = json!("PT");
    let mut first = place(1, "Rowan Castle");
    first["website"] = json!(site.url("/"));
    let rows = run(&registry, &[first, abroad]);
    let rowan = row(&rows, "p1");
    assert_eq!(rowan["status"], "ambiguous");
    assert_eq!(rowan["sources"], json!([]));
    assert_eq!(rowan["alternatives"].as_array().unwrap().len(), 2);
    assert_eq!(rowan["candidates"][0]["url"], site.url("/"));
    // The only candidate stands in another country.
    assert_eq!(row(&rows, "p2")["identity"], Value::Null);
}

#[test]
fn an_address_of_somebody_else_is_refused() {
    let site = TestServer::start(|r| {
        robots(&r).unwrap_or_else(|| match r.path.as_str() {
            "/hotel" => page("Hotel Rowan Castle", "<p>Rowan Castle, Lakeside</p>"),
            // Another castle with the same name, in another town.
            _ => page(
                "Birch Castle",
                "<p>Birch Castle, Hillside. Open daily 10:00-17:00</p>",
            ),
        })
    });
    let registry = registries(vec![
        spot(1, "Rowan Castle", Some(site.url("/hotel"))),
        spot(2, "Birch Castle", None),
    ]);
    let mut second = place(2, "Birch Castle");
    second["website"] = json!(site.url("/birch"));
    let rows = run(&registry, &[place(1, "Rowan Castle"), second]);
    for (id, cause) in [("p1", "other_entity"), ("p2", "place_not_confirmed")] {
        let row = row(&rows, id);
        assert_eq!(row["status"], "none", "{row}");
        assert_eq!(row["failures"][0]["cause"], cause);
        // Hours of OpenStreetMap stay a dated hint under their own licence.
        let hint = &row["hints"]["osm"][0];
        assert_eq!(hint["licence"], "ODbL");
        assert_eq!(hint["edited_at"], "2026-01-02T00:00:00Z");
    }
}

#[test]
fn a_site_with_several_venues_is_read_once_and_quoted_by_name() {
    let reads = Arc::new(AtomicUsize::new(0));
    let (busy, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let site = {
        let (reads, busy, most) = (reads.clone(), busy.clone(), most.clone());
        TestServer::start(move |r| {
            most.fetch_max(busy.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            sleep(Duration::from_millis(30));
            let answer = robots(&r).unwrap_or_else(|| {
                if r.path == "/venues" {
                    reads.fetch_add(1, Ordering::SeqCst);
                }
                page(
                    "Castles of Lakeside",
                    "<h2>Rowan Castle</h2><p>Open daily 10:00-17:00</p>\
                     <h2>Birch Castle</h2><p>Open daily 9:00-12:00</p><p>Adults €7</p>\
                     <a href='/venues/tickets'>Tickets</a> <a href='/venues/access'>Access</a>",
                )
            });
            busy.fetch_sub(1, Ordering::SeqCst);
            answer
        })
    };
    let registry = registries(vec![
        spot(1, "Rowan Castle", Some(site.url("/venues"))),
        spot(2, "Birch Castle", Some(site.url("/venues"))),
    ]);
    let rows = run(
        &registry,
        &[place(1, "Rowan Castle"), place(2, "Birch Castle")],
    );
    for (id, quotes) in [
        ("p1", vec!["Open daily 10:00-17:00"]),
        ("p2", vec!["Open daily 9:00-12:00", "Adults €7"]),
    ] {
        let source = &row(&rows, id)["sources"][0];
        let got: Vec<&Value> = source["passages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| &p["quote"])
            .collect();
        assert_eq!(got, quotes, "{source}");
        assert_eq!(source["url"], site.url("/venues"));
        assert!(source["retrieved_at"].is_string());
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(most.load(Ordering::SeqCst), 1, "one request at a time");
}

#[test]
fn slow_robots_are_awaited_and_silent_ones_leave_the_site_unread() {
    let slow = TestServer::start(|r| {
        if r.path == "/robots.txt" {
            sleep(Duration::from_millis(200));
        }
        robots(&r).unwrap_or_else(|| page("Rowan Castle", "<p>Open daily 10:00-17:00</p>"))
    });
    let read = Arc::new(AtomicUsize::new(0));
    let silent = {
        let read = read.clone();
        TestServer::start(move |r| {
            if r.path == "/robots.txt" {
                sleep(Duration::from_millis(1_500));
            } else {
                read.fetch_add(1, Ordering::SeqCst);
            }
            robots(&r).unwrap_or_else(|| page("Birch Castle", ""))
        })
    };
    let registry = registries(vec![
        spot(1, "Rowan Castle", Some(slow.url("/"))),
        spot(2, "Birch Castle", Some(silent.url("/"))),
        spot(3, "Elm Castle", Some(slow.url("/private/elm"))),
    ]);
    let root = TempDir::new("places-sources-");
    let input = format!(
        "{}\n{}\n{}\n",
        place(1, "Rowan Castle"),
        place(2, "Birch Castle"),
        place(3, "Elm Castle")
    );
    let rows = run_with(root.path(), &registry, &input, 1_000);
    assert_eq!(row(&rows, "p1")["status"], "official");
    let birch = row(&rows, "p2");
    assert_eq!(birch["failures"][0]["cause"], "robots_timeout");
    assert_eq!(birch["retry"], true);
    assert_eq!(read.load(Ordering::SeqCst), 0);
    let elm = row(&rows, "p3");
    assert_eq!(elm["failures"][0]["cause"], "robots_disallowed");
    assert_eq!(elm["retry"], Value::Null);
}

#[test]
fn a_429_stops_that_site_and_a_later_run_finishes_the_batch() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let refusing = Arc::new(AtomicUsize::new(1));
    let busy = {
        let (log, refusing) = (log.clone(), refusing.clone());
        TestServer::start(move |r| {
            if let Some(answer) = robots(&r) {
                return answer;
            }
            log.lock().unwrap().push(r.path.clone());
            if refusing.load(Ordering::SeqCst) == 1 {
                return HttpResponse::new(429, "slow down").header("Retry-After", "1");
            }
            let name = if r.path == "/rowan" {
                "Rowan Castle"
            } else {
                "Birch Castle"
            };
            page(name, "<p>Lakeside. Open daily 10:00-17:00</p>")
        })
    };
    let calm = TestServer::start(|r| {
        robots(&r).unwrap_or_else(|| page("Elm Castle", "<p>Open daily 10:00-17:00</p>"))
    });
    let registry = registries(vec![
        spot(1, "Rowan Castle", Some(busy.url("/rowan"))),
        spot(2, "Birch Castle", Some(busy.url("/birch"))),
        spot(3, "Elm Castle", Some(calm.url("/"))),
    ]);
    let root = TempDir::new("places-sources-");
    let input = format!(
        "{}\nnot json\n{}\n{{\"id\": 7, \"name\": \"No point\"}}\n{}\n",
        place(1, "Rowan Castle"),
        place(2, "Birch Castle"),
        place(3, "Elm Castle")
    );
    let rows = run_with(root.path(), &registry, &input, 5_000);
    assert_eq!(rows.len(), 5, "a bad line does not lose the others");
    assert_eq!(log.lock().unwrap().len(), 1, "no request after the 429");
    for id in ["p1", "p2"] {
        assert_eq!(row(&rows, id)["failures"][0]["cause"], "rate_limited");
        assert_eq!(row(&rows, id)["retry"], true);
    }
    assert_eq!(row(&rows, "p3")["status"], "official");

    // Interrupted while writing: the last line is incomplete.
    let output = root.path().join("out.jsonl");
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&output)
        .unwrap();
    file.write_all(b"{\"id\": \"p3\", \"stat").unwrap();
    refusing.store(0, Ordering::SeqCst);
    sleep(Duration::from_millis(1_000));
    let rows = run_with(root.path(), &registry, &input, 5_000);
    let answers = |id: &str| rows.iter().filter(|r| r["id"] == id).count();
    assert_eq!((answers("p1"), answers("p2"), answers("p3")), (2, 2, 1));
    for id in ["p1", "p2"] {
        let last = rows.iter().rfind(|r| r["id"] == id).unwrap();
        assert_eq!(last["status"], "official", "{last}");
    }
    assert_eq!(log.lock().unwrap().len(), 3);
}
