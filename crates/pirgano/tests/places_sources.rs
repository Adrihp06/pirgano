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
    lat: f64,
    lon: f64,
    /// What Wikidata and the map give as its site.
    websites: [Option<String>; 2],
}

fn spot(number: u32, name: &'static str, website: Option<String>) -> Spot {
    Spot {
        qid: format!("Q{number}00"),
        name,
        lat: f64::from(number),
        lon: 1.0,
        websites: [website.clone(), website],
    }
}

fn place(number: u32, name: &str) -> Value {
    json!({"id": format!("p{number}"), "name": name, "type": "castle", "country": "ES",
           "lat": number, "lon": 1})
}

fn claim(value: Value) -> Value {
    json!([{"rank": "normal", "mainsnak": {"datavalue": {"value": value}}}])
}

/// The map answers at most `most` places per query, and says it ran out of time beyond that. With
/// none it is down.
fn registries(spots: Vec<Spot>, most: usize) -> TestServer {
    TestServer::start(move |request| {
        let form = form_urlencoded::parse(request.body.as_bytes());
        let query = form.map(|(_, v)| v.into_owned()).collect::<String>();
        if request.path == "/overpass" {
            let parts: Vec<&str> = query.split("make part").skip(1).collect();
            if most == 0 {
                return HttpResponse::new(504, "");
            }
            if parts.len() > most {
                let body = json!({"elements": [], "remark": "runtime error: Query timed out"});
                return HttpResponse::new(200, body.to_string());
            }
            let mut elements = Vec::new();
            for (part, text) in parts.iter().enumerate() {
                elements.push(json!({"type": "part", "id": part, "tags": {"n": part.to_string()}}));
                if text.contains("is_in") && text.contains("admin_level") {
                    elements.push(json!({"type": "relation", "id": 1, "tags": {
                        "name": "Lakeside", "name:prefix": "Town", "admin_level": "8",
                        "boundary": "administrative", "wikidata": "Q2"}}));
                    elements.push(json!({"type": "node", "id": 2, "tags": {
                        "addr:postcode": "10001", "addr:street": "Lake road"}}));
                    continue;
                }
                for s in &spots {
                    if text.contains(&format!(",{},", s.lat)) {
                        let mut tags = json!({"name": s.name, "wikidata": s.qid,
                            "historic": "castle", "opening_hours": "Mo-Su 09:00-12:00"});
                        if let Some(url) = &s.websites[1] {
                            tags["website"] = json!(url);
                        }
                        elements.push(json!({"type": "node", "id": s.lat, "lat": s.lat,
                                             "lon": s.lon, "tags": tags}));
                    }
                }
            }
            return HttpResponse::new(200, json!({"elements": elements}).to_string());
        }
        if request.path == "/sparql" {
            let row = |id: &str, name: &str| {
                json!({"i": {"value": format!("http://www.wikidata.org/entity/{id}")},
                       "n": {"value": name, "xml:lang": "en"}, "main": {"value": "1"}})
            };
            // Every place is where Catalan is spoken, in Spain.
            if query.contains("P424") {
                let items = query
                    .split([' ', '{', '}'])
                    .filter_map(|w| w.strip_prefix("wd:"));
                let rows = items.flat_map(|id| {
                    let mut region = row(id, "ca");
                    region.as_object_mut().unwrap().remove("main");
                    [row(id, "es"), region]
                });
                let rows: Vec<Value> = rows.collect();
                return HttpResponse::new(200, json!({"results": {"bindings": rows}}).to_string());
            }
            let known = [("Q2", "Lakeside"), ("Q29", "Spain"), ("Q29", "ES")];
            let asked = known.iter().filter(|(id, _)| {
                query
                    .split([' ', '{', '}'])
                    .any(|w| w == format!("wd:{id}"))
            });
            let rows: Vec<Value> = asked.map(|(id, name)| row(id, name)).collect();
            return HttpResponse::new(200, json!({"results": {"bindings": rows}}).to_string());
        }
        let query = request.path.split_once('?').map_or("", |(_, q)| q);
        let wanted = form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "ids");
        let wanted = wanted.map(|(_, v)| v.into_owned()).unwrap_or_default();
        let mut entities = serde_json::Map::new();
        for s in spots
            .iter()
            .filter(|s| wanted.split('|').any(|id| id == s.qid))
        {
            let mut claims = json!({
                "P17": claim(json!({"id": "Q29"})), "P131": claim(json!({"id": "Q2"})),
                "P625": claim(json!({"latitude": s.lat, "longitude": s.lon})),
            });
            if let Some(url) = &s.websites[0] {
                claims["P856"] = claim(json!(url));
            }
            entities.insert(
                s.qid.clone(),
                json!({"labels": {"en": {"value": s.name}}, "claims": claims,
                       "sitelinks": {"enwiki": {"title": s.name}, "cawiki": {"title": "Castell"},
                                     "frwiki": {"title": "Château"}},
                       "descriptions": {"en": {"value": "castle in Lakeside"}}}),
            );
        }
        HttpResponse::new(200, json!({"entities": entities}).to_string())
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

fn run_with(root: &Path, registry: &TestServer, input: &[u8], robots_ms: u64) -> Vec<Value> {
    let config = root.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[general]\ncache_dir = \"{}\"\n[fetch]\nallow_private_ips = true\n\
             per_domain_rps = 1000\nrobots_timeout_ms = 1\n[places_batch]\n\
             robots_timeout_ms = {robots_ms}\nwikidata_url = \"{}\"\noverpass_url = \"{}\"\n\
             wikidata_query_url = \"{}\"\n",
            root.join("cache").display(),
            registry.url("/wikidata"),
            registry.url("/overpass"),
            registry.url("/sparql"),
        ),
    )
    .unwrap();
    let output = root.join("out.jsonl");
    let mut cmd = Command::new(BIN);
    isolated_env(&mut cmd, root);
    cmd.arg("--config").arg(&config);
    cmd.args(["places-batch", "--sources", "--output"]);
    cmd.arg(&output).stdin(Stdio::piped()).stdout(Stdio::null());
    let mut child = cmd.spawn().unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    assert!(child.wait().unwrap().success());
    let rows = std::fs::read_to_string(&output).unwrap();
    rows.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn lines(places: &[Value]) -> Vec<u8> {
    let lines = places.iter().map(|p| format!("{p}\n"));
    lines.collect::<String>().into_bytes()
}

fn run(registry: &TestServer, places: &[Value]) -> Vec<Value> {
    let root = TempDir::new("places-sources-");
    run_with(root.path(), registry, &lines(places), 5_000)
}

/// The last line of a place is the valid one.
fn row<'a>(rows: &'a [Value], id: &str) -> &'a Value {
    rows.iter().rfind(|r| r["id"] == id).unwrap()
}

#[test]
fn namesakes_are_ambiguous_and_get_no_pages() {
    let mut twin = spot(1, "Rowan Castle", None);
    twin.qid = "Q900".into();
    twin.lon = 1.001;
    let registry = registries(
        vec![
            spot(1, "Rowan Castle", None),
            twin,
            spot(2, "Birch Castle", None),
        ],
        100,
    );
    let mut first = place(1, "Rowan Castle");
    first["website"] = json!("https://rowan.example/");
    let mut abroad = place(2, "Birch Castle");
    abroad["country"] = json!("PT");
    let rows = run(&registry, &[first, abroad]);
    let rowan = row(&rows, "p1");
    assert_eq!(rowan["status"], "ambiguous");
    assert_eq!(rowan["pages"], Value::Null);
    assert_eq!(rowan["alternatives"].as_array().unwrap().len(), 2);
    assert_eq!(rowan["search"]["outcome"], "not_identifiable");
    assert_eq!(rowan["search"]["site"], "not_asked");
    assert_eq!(rowan["candidates"][0]["url"], "https://rowan.example/");
    // The only candidate stands in another country.
    assert_eq!(row(&rows, "p2")["identity"], Value::Null);
}

#[test]
fn an_address_that_leads_elsewhere_gives_way_to_the_next() {
    let good = TestServer::start(|r| {
        robots(&r).unwrap_or_else(|| page("Rowan Castle", "<p>In Lakeside</p>"))
    });
    let other = TestServer::start(|r| robots(&r).unwrap_or_else(|| page("Lake news", "")));
    let news = other.url("/");
    let bad = TestServer::start(move |r| {
        robots(&r).unwrap_or_else(|| match r.path.as_str() {
            "/moved" => HttpResponse::new(302, "").header("Location", &news),
            "/sale" => page("rowancastle.example", "<p>This domain is for sale</p>"),
            "/wall" => page(
                "Captcha",
                "<p>Rowan Castle, Lakeside. Your IP: 93.184.216.34</p>",
            ),
            // Another castle with the same name, in another town.
            _ => page("Rowan Castle", "<p>Rowan Castle, Hillside</p>"),
        })
    });
    let mut spots = Vec::new();
    let mut places = Vec::new();
    for (n, path) in [(1, "/moved"), (2, "/sale"), (3, "/wall")] {
        let mut s = spot(n, "Rowan Castle", Some(good.url("/")));
        s.websites[0] = Some(bad.url(path));
        spots.push(s);
        places.push(place(n, "Rowan Castle"));
    }
    spots.push(spot(4, "Rowan Castle", None));
    let mut only_catalogue = place(4, "Rowan Castle");
    only_catalogue["website"] = json!(bad.url("/hillside"));
    places.push(only_catalogue);
    let rows = run(&registries(spots, 100), &places);
    for id in ["p1", "p2", "p3"] {
        let row = row(&rows, id);
        // It names the place, and only the map proposes it: not enough to call it official.
        assert_eq!(row["status"], "site", "{row}");
        assert_eq!(row["site"]["url"], good.url("/"));
        assert_eq!(row["site"]["proposed_by"], "openstreetmap");
        assert_eq!(row["site"]["official_proof"], Value::Null);
        assert_eq!(row["failures"][0]["proposed_by"], "wikidata");
    }
    let causes = ["p1", "p2", "p3", "p4"].map(|id| row(&rows, id)["failures"][0]["cause"].clone());
    assert_eq!(
        causes,
        [
            "redirected_elsewhere",
            "domain_for_sale",
            "blocked",
            "place_not_confirmed"
        ]
    );
    assert!(!format!("{rows:?}").contains("93.184"), "our address");
    let namesake = row(&rows, "p4");
    assert_eq!(namesake["status"], "no_site");
    assert_eq!(namesake["hints"]["osm"][0]["licence"], "ODbL");
}

#[test]
fn a_site_with_several_venues_gives_each_place_its_own_pages() {
    let homes = Arc::new(AtomicUsize::new(0));
    let (busy, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let site = {
        let (homes, busy, most) = (homes.clone(), busy.clone(), most.clone());
        TestServer::start(move |r| {
            most.fetch_max(busy.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            sleep(Duration::from_millis(20));
            let links = "<a href='/en/rowan-castle/'>Rowan Castle</a> \
                         <a href='/en/birch-castle/'>Birch Castle</a> \
                         <a href='/en/birch-castle/opening-hours'>Opening hours</a> \
                         <a href='/en/tickets'><img src='/t.png'></a> \
                         <a href='/en/tickets'>Tickets</a> <a href='/en/prices'>Prices</a>";
            let answer = robots(&r).unwrap_or_else(|| match r.path.trim_end_matches('/') {
                "/en" => {
                    homes.fetch_add(1, Ordering::SeqCst);
                    page("Castles of Lakeside", links)
                }
                "/en/rowan-castle" => page(
                    "Rowan Castle",
                    &format!("{links} <a href='/en/rowan-castle/opening-hours'>Opening hours</a>"),
                ),
                "/en/rowan-castle/opening-hours" => page(
                    "Rowan Castle: hours",
                    "<table><tr><th>Days</th><th>Hours</th></tr>\
                     <tr><td>Daily</td><td>10:00-17:00</td></tr></table>",
                ),
                "/en/birch-castle" => page("Birch Castle", links),
                "/en/birch-castle/opening-hours" => {
                    page("Birch Castle: hours", "<p>Open daily 9:00-12:00</p>")
                }
                "/en/tickets" => page("Tickets", "<p>Rowan Castle €9</p><p>Birch Castle €7</p>"),
                _ => page("Prices", "<p>Adults €7</p>"),
            });
            busy.fetch_sub(1, Ordering::SeqCst);
            answer
        })
    };
    let registry = registries(
        vec![
            spot(1, "Rowan Castle", Some(site.url("/en/"))),
            spot(2, "Birch Castle", Some(site.url("/en/"))),
        ],
        100,
    );
    let rows = run(
        &registry,
        &[place(1, "Rowan Castle"), place(2, "Birch Castle")],
    );
    for (id, own, hours) in [
        ("p1", "/en/rowan-castle", "| Daily | 10:00-17:00 |"),
        ("p2", "/en/birch-castle", "Open daily 9:00-12:00"),
    ] {
        let row = row(&rows, id);
        let pages = row["pages"].as_array().unwrap();
        let of = |p: &Value| p["final_url"].as_str().unwrap().to_owned();
        assert_eq!(of(&pages[0]), site.url(own), "{row}");
        assert_eq!(of(&pages[1]), site.url(&format!("{own}/opening-hours")));
        assert_eq!(pages.len(), 3, "the common price page names neither: {row}");
        assert_eq!(of(&pages[2]), site.url("/en/tickets"));
        let several = |i: usize| pages[i]["several_places"].clone();
        assert_eq!([several(1), several(2)], [json!(false), json!(true)]);
        assert_eq!(pages[1]["role"], "hours");
        assert!(pages[1]["content"].as_str().unwrap().contains(hours));
        assert!(pages[1]["retrieved_at"].is_string());
        assert_eq!(row["site"]["several_places"], true);
    }
    assert_eq!(homes.load(Ordering::SeqCst), 1);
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
    let registry = registries(
        vec![
            spot(1, "Rowan Castle", Some(slow.url("/"))),
            spot(2, "Birch Castle", Some(silent.url("/"))),
            spot(3, "Elm Castle", Some(slow.url("/private/elm"))),
        ],
        100,
    );
    let root = TempDir::new("places-sources-");
    let input = lines(&[
        place(1, "Rowan Castle"),
        place(2, "Birch Castle"),
        place(3, "Elm Castle"),
    ]);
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
    let registry = registries(
        vec![
            spot(1, "Rowan Castle", Some(busy.url("/rowan"))),
            spot(2, "Birch Castle", Some(busy.url("/birch"))),
            spot(3, "Elm Castle", Some(calm.url("/"))),
            // The map cannot finish more than two places at once.
        ],
        2,
    );
    let root = TempDir::new("places-sources-");
    // Spreadsheets leave empty strings and numbers as text.
    let mut third = place(3, "Elm Castle");
    third["wikidata"] = json!("");
    third["osm"] = json!("");
    third["lat"] = json!("3");
    let mut input = lines(&[place(1, "Rowan Castle"), place(2, "Birch Castle"), third]);
    input.extend(
        b"not json\n{\"id\": 7, \"name\": \"No point\"}\n{\"id\": 8, \"name\": \"\xe9\"}\n",
    );
    let rows = run_with(root.path(), &registry, &input, 5_000);
    assert_eq!(rows.len(), 6, "a bad line does not lose the others");
    assert_eq!(log.lock().unwrap().len(), 1, "no request after the 429");
    for id in ["p1", "p2"] {
        assert_eq!(row(&rows, id)["failures"][0]["cause"], "rate_limited");
        assert_eq!(row(&rows, id)["search"]["site"], "technical_failure");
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
    assert_eq!(rows.len(), 8, "bad lines are not answered twice");
    for id in ["p1", "p2"] {
        assert_eq!(row(&rows, id)["status"], "official");
    }
    assert_eq!(log.lock().unwrap().len(), 3);
}

#[test]
fn the_page_with_the_hours_is_always_among_the_few() {
    let site = TestServer::start(|r| {
        let links = "<a href='/visit-tickets-access'>Visit: tickets and access</a> \
                     <a href='/visit-tickets'>Visit: tickets</a> <a href='/visit'>Visit</a> \
                     <a href='/plan-your-visit'>Plan your visit</a> \
                     <a href='/2025/03/opening-hours'>Opening hours at Easter</a> \
                     <a href='/a/b/c/opening'>Opening</a>";
        robots(&r).unwrap_or_else(|| match r.path.as_str() {
            "/" => page("Rowan Castle", links),
            "/old" => HttpResponse::new(404, "gone"),
            "/a/b/c/opening" => {
                let days = "<tr><td>Some day of the year</td><td>10:00-17:00</td></tr>".repeat(250);
                let table = format!("<table><tr><th>Day</th><th>Hours</th></tr>{days}</table>");
                page("Opening", &format!("<p>Closed on Mondays</p>{table}"))
            }
            path => page(&format!("Page {path}"), &format!("<p>{path}</p>")),
        })
    });
    let registry = registries(vec![spot(1, "Rowan Castle", Some(site.url("/old")))], 100);
    let rows = run(&registry, &[place(1, "Rowan Castle")]);
    let row = row(&rows, "p1");
    assert_eq!(row["failures"][0]["cause"], "http_404");
    assert_eq!(row["site"]["url"], site.url("/"), "the home page instead");
    let pages = row["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 4);
    let hours = &pages[1];
    assert_eq!(hours["final_url"], site.url("/a/b/c/opening"), "{row}");
    let content = hours["content"].as_str().unwrap();
    assert!(content.len() > 8_000 && hours["cut"].is_null());
    assert!(content.contains("Closed on Mondays"));
    let articles = json!({"en": "https://en.wikipedia.org/wiki/Rowan_Castle",
                          "ca": "https://ca.wikipedia.org/wiki/Castell"});
    assert_eq!(row["identity"]["wikipedia"], articles);
    let order = row["identity"]["articles"].as_array().unwrap().iter();
    let order = order.map(|a| (a["language"].as_str().unwrap(), a["local"] == true));
    assert_eq!(order.collect::<Vec<_>>(), [("ca", true), ("en", false)]);
}

#[test]
fn a_map_that_is_down_delays_and_spends_no_tries() {
    let site = TestServer::start(|r| {
        robots(&r).unwrap_or_else(|| page("Rowan Castle", "<p>In Lakeside</p>"))
    });
    let mut known = spot(1, "Rowan Castle", Some(site.url("/")));
    let mut asked = place(1, "Rowan Castle");
    asked["wikidata"] = json!(known.qid);
    known.websites[1] = None;
    let input = lines(&[asked]);
    let root = TempDir::new("places-sources-");
    let down = registries(vec![known.clone()], 0);
    for _ in 0..2 {
        let rows = run_with(root.path(), &down, &input, 5_000);
        let last = rows.last().unwrap();
        assert_eq!(last["status"], "site", "{last}");
        assert_eq!(last["retry"], true);
        assert_eq!(last["attempts"], 0);
        assert!(
            last["unavailable"][0]
                .as_str()
                .unwrap()
                .contains("overpass")
        );
    }
    let rows = run_with(root.path(), &registries(vec![known], 100), &input, 5_000);
    let last = rows.last().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        (&last["retry"], &last["attempts"]),
        (&Value::Null, &json!(1))
    );
}

#[test]
fn other_names_identify_a_place_only_when_they_are_its_own() {
    let registry = registries(
        vec![spot(1, "Rowan Castle", None), spot(2, "Birch Castle", None)],
        100,
    );
    let named = |number, aliases: Value| {
        let mut place = place(number, "Alcázar del Serbal");
        place["aliases"] = aliases;
        place
    };
    let mut abroad = named(1, json!(["Rowan Castle"]));
    abroad["id"] = json!("abroad");
    abroad["country"] = json!("PT");
    let mut far = named(1, json!(["Rowan Castle"]));
    far["id"] = json!("far");
    far["lon"] = json!(1.9);
    let rows = run(
        &registry,
        &[
            named(1, json!({"en": "Rowan Castle", "ca": ["Castell"]})),
            named(2, json!(["The Castle", "Castle"])),
            abroad,
            far,
        ],
    );
    assert_eq!(row(&rows, "p1")["identity"]["wikidata"], "Q100");
    for id in ["p2", "abroad", "far"] {
        assert_eq!(row(&rows, id)["identity"], Value::Null, "{id}");
    }
}

#[test]
fn a_place_no_registry_knows_needs_a_site_that_names_it_and_its_address() {
    let site =
        TestServer::start(|r| {
            robots(&r).unwrap_or_else(|| match r.path.as_str() {
            "/elsewhere" => page("Rowan Fair", "<p>Rowan Fair, in Hillside</p>"),
            "/town" => page("What to do in Lakeside", "<p>Lakeside</p>"),
            "/refused" => HttpResponse::new(403, "no"),
            "/unwelcome" => HttpResponse::new(406, "no"),
            "/guarded" => HttpResponse::new(999, "no"),
            "/slow" => HttpResponse::new(408, "late"),
            "/empty" => HttpResponse::new(200, "<html><body><p>Loading</p></body></html>")
                .header("Content-Type", "text/html"),
            // The town may be any word, as "Town" is.
            "/word" => page("Rowan Fair", "<p>By the Town hall of Lakeside</p>"),
            "/chain" => page(
                "Rowan Fair",
                "<p>10001 Lakeside, 20001 Hill, 20002 Vale, 30001 Ford, 30002 Moor, 40001 Glen, \
                 40002 Cove</p>",
            ),
            "/hotel" => page("Hotel by Rowan Fair", "<p>Lake road 1, 10001 Lakeside</p>"),
            _ => page("Rowan Fair", "<p>Every autumn. Lake road 3, 10001 Lakeside</p>"),
        })
        });
    let mut places = Vec::new();
    let paths = [
        "/",
        "/elsewhere",
        "/town",
        "/refused",
        "/unwelcome",
        "/slow",
        "/empty",
        "/word",
        "/chain",
        "/hotel",
        "/guarded",
    ];
    for (n, path) in (1..).zip(paths) {
        let mut place = place(n, "Rowan Fair");
        place["website"] = json!(site.url(path));
        places.push(place);
    }
    let rows = run(&registries(Vec::new(), 100), &places);
    let good = row(&rows, "p1");
    assert_eq!(good["status"], "site", "{good}");
    assert_eq!(good["identity"], Value::Null);
    assert_eq!(good["site"]["proposed_by"], "catalogue");
    assert_eq!(good["search"]["outcome"], "found");
    assert_eq!(good["languages"], json!(["ca", "es"]));
    let asked = good["search"]["asked"].as_array().unwrap();
    let sources = asked
        .iter()
        .map(|a| (&a["source"], &a["answered"], &a["result"]));
    let (yes, none) = (json!(true), Value::Null);
    let expected = [
        (&json!("openstreetmap"), &yes, &none),
        (&json!("wikidata"), &yes, &none),
        (&none, &none, &json!("read")),
    ];
    assert_eq!(sources.collect::<Vec<_>>(), expected);
    assert!(asked.iter().all(|a| a["at"].is_string()));
    for (id, outcome) in [
        ("p2", "not_found"),
        ("p3", "not_found"),
        ("p4", "blocked"),
        ("p5", "blocked"),
        ("p6", "technical_failure"),
        ("p7", "technical_failure"),
        ("p8", "not_found"),
        ("p9", "not_found"),
        ("p10", "not_found"),
        ("p11", "blocked"),
    ] {
        let row = row(&rows, id);
        assert_eq!(row["status"], "none", "{row}");
        assert_eq!(row["pages"], Value::Null);
        assert_eq!(row["candidates"].as_array().unwrap().len(), 1);
        assert_eq!(row["search"]["outcome"], outcome, "{row}");
        let retry = if id == "p6" { json!(true) } else { Value::Null };
        assert_eq!(row["retry"], retry, "{row}");
    }
}

#[test]
fn the_version_in_the_language_of_the_place_goes_first() {
    let site = TestServer::start(|r| {
        let hours = "<p>Open every day of the year from 10:00 to 17:00, and the last visitors \
                     come in half an hour before that. Children do not pay.</p>";
        let catalan = "<p>El castell és a Lakeside i es pot visitar cada dia de l'any. Les visites \
                       comencen a la porta de la torre i els nens no paguen entrada.</p>";
        let versions = "<link rel='alternate' hreflang='ca' href='/ca/'>";
        robots(&r).unwrap_or_else(|| match r.path.as_str() {
            "/en" => {
                let links = "<a href='/en/opening-hours'>Opening hours</a>";
                let mut page = page("Rowan Castle", &format!("{links}{hours}"));
                page.body = [page.body, versions.as_bytes().to_vec()].concat();
                page
            }
            "/menu/en" | "/en/menu" => page(
                "Birch Castle",
                &format!("<a href='/ca/menu'>Català</a>{hours}"),
            ),
            "/ca" => page("Rowan Castle", catalan),
            "/ca/menu" => page("Birch Castle", catalan),
            // Spanish is spoken there too, and Catalan is of the region.
            "/alder?idiom=ca" => page("Alder Castle", catalan),
            "/alder?idiom=es" => page(
                "Alder Castle",
                "<a href='/alder?idiom=ca'>Català</a><p>El castillo se puede visitar todos los \
                 días del año. Las visitas empiezan en la puerta de la torre y los niños no pagan \
                 la entrada en ninguna época.</p>",
            ),
            // The other version is of something else.
            "/ca/elm" => page("Benvinguts", catalan),
            "/en/elm" => page(
                "Elm Castle",
                "<a href='/ca/elm'>Català</a><p>In Lakeside</p>",
            ),
            _ => page("Opening hours", hours),
        })
    });
    let registry = registries(
        vec![
            spot(1, "Rowan Castle", Some(site.url("/en/"))),
            spot(2, "Birch Castle", Some(site.url("/en/menu"))),
            spot(3, "Elm Castle", Some(site.url("/en/elm"))),
            spot(4, "Alder Castle", Some(site.url("/alder?idiom=es"))),
        ],
        100,
    );
    let rows = run(
        &registry,
        &[
            place(1, "Rowan Castle"),
            place(2, "Birch Castle"),
            place(3, "Elm Castle"),
            place(4, "Alder Castle"),
        ],
    );
    let addresses = |id: &str| -> Vec<(String, Value)> {
        let row = row(&rows, id);
        let pages = row["pages"]
            .as_array()
            .unwrap_or_else(|| panic!("{row}"))
            .iter();
        let page = |p: &Value| {
            (
                p["final_url"].as_str().unwrap().into(),
                p["language"].clone(),
            )
        };
        pages.map(page).collect()
    };
    let (ca, en) = (json!("ca"), json!("en"));
    // The hours are only in English, and the first page in English comes last.
    let rowan = [
        (site.url("/ca"), ca.clone()),
        (site.url("/en/opening-hours"), en.clone()),
        (site.url("/en"), en.clone()),
    ];
    assert_eq!(addresses("p1"), rowan);
    // It stays the official one in any language.
    assert_eq!(row(&rows, "p1")["status"], "official");
    let birch = [(site.url("/ca/menu"), ca), (site.url("/en/menu"), en)];
    assert_eq!(addresses("p2"), birch);
    assert_eq!(addresses("p3")[0].0, site.url("/en/elm"));
    let first = &addresses("p4")[0];
    assert_eq!(*first, (site.url("/alder?idiom=ca"), json!("ca")));
}

#[test]
fn a_site_that_may_be_a_namesakes_keeps_its_pages_apart() {
    let site = TestServer::start(|r| {
        robots(&r).unwrap_or_else(|| match r.path.as_str() {
            "/blog" => page(
                "Lakeside Castle",
                "<p>Lakeside Castle, by a lover of Lakeside</p>",
            ),
            "/castle" => page("Lakeside Castle", "<p>Lakeside, near Hillside</p>"),
            "/access" => page("Access", "<p>Elm Castle, Lakeside</p>"),
            _ => page("Elm Castle", "<a href='/access'>Access</a>"),
        })
    });
    let mut both = spot(1, "Lakeside Castle", Some(site.url("/blog")));
    both.websites[1] = None;
    // The next one tells its town on another page, and the catalogue has nothing to add.
    let mut further = spot(3, "Elm Castle", Some(site.url("/")));
    further.websites[1] = None;
    let mut elm = place(3, "Elm Castle");
    elm["website"] = json!(site.url("/castle"));
    let mut alone = spot(2, "Lakeside Castle", Some(site.url("/blog")));
    alone.websites[1] = None;
    let mut asked = place(1, "Lakeside Castle");
    asked["website"] = json!(site.url("/castle"));
    asked["locality"] = json!("Hillside");
    let rows = run(
        &registries(vec![both, alone, further], 100),
        &[asked, place(2, "Lakeside Castle"), elm],
    );
    // The town in the name proves nothing, so the catalogue has its say.
    let proven = row(&rows, "p1");
    assert_eq!(proven["status"], "site", "{proven}");
    assert_eq!(proven["site"]["url"], site.url("/castle"));
    let elm = row(&rows, "p3");
    assert_eq!(elm["status"], "site", "{elm}");
    assert_eq!(elm["site"]["url"], site.url("/"));
    let unproven = row(&rows, "p2");
    assert_eq!(unproven["status"], "unproven", "{unproven}");
    assert_eq!(unproven["pages"], Value::Null);
    assert_eq!(unproven["unproven_pages"].as_array().unwrap().len(), 1);
}
