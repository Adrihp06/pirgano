//! Identify many places with few requests: one Overpass query and one or two Wikidata queries
//! per group, and a Wikidata search only for the places those did not settle.
//!
//! The evidence is the name, the kind of place, the distance and the country. Two candidates that
//! fit equally well are reported as ambiguous, never chosen between.

use super::{WbEntitiesResp, extract_p625};
use crate::providers::budget::RequestBudget;
use governor::Quota;
use pirgano_core::config::PlacesBatchConfig;
use pirgano_core::{GeoNear, PirganoError, Result};
use pirgano_fetch::place_text::{distinctive, fold, is_cjk, is_neighbour, kinds, name_score};
use reqwest::{Client, ClientBuilder};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::OnceCell;
use url::Url;

/// Around the given point, for names without a word of their own.
const NEAR_M: u32 = 300;
const HERE_M: u32 = 60;
/// Items considered per place, those with the closest names.
const CANDIDATES: usize = 8;
/// Items per Action API request without special rights.
const IDS: usize = 50;
const EXTRACTS: usize = 20;
/// An item whose own point is this far from its place on the map is about another place.
const ELSEWHERE_KM: f64 = 5.0;
/// A given identifier further than this from the given point contradicts it.
const CONFLICT_KM: f64 = 25.0;

/// One place to identify, as the caller knows it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PlaceInput {
    pub name: String,
    /// ISO 3166-1 alpha-2 code, or the country's name in any language.
    pub country: Option<String>,
    #[serde(alias = "place_type")]
    pub r#type: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub locality: Option<String>,
    /// `Q…`, used without searching.
    pub wikidata: Option<String>,
    /// `node/1`, `way/1` or `relation/1`, used without searching.
    pub osm: Option<String>,
    /// An unverified address from a catalogue: one more candidate.
    pub website: Option<String>,
}

impl PlaceInput {
    fn point(&self) -> Option<GeoNear> {
        Some(GeoNear {
            lat: self.lat?,
            lon: self.lon?,
            radius_km: 1.0,
        })
    }

    fn kinds(&self) -> BTreeSet<&'static str> {
        let mut out = kinds(&self.name);
        out.extend(self.r#type.as_deref().map(kinds).unwrap_or_default());
        out
    }
}

/// OpenStreetMap facts are hints under their own licence, never quotes from the official site.
#[derive(Debug, Clone, Serialize)]
pub struct OsmHint {
    pub url: String,
    pub edited_at: Option<String>,
    pub licence: &'static str,
    pub tags: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Identity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wikidata: Option<String>,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance_km: Option<f64>,
    pub evidence: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Description {
    pub url: String,
    pub lang: String,
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct Identified {
    pub identity: Option<Identity>,
    /// Several places fit, or the given data contradict each other.
    pub ambiguous: bool,
    pub alternatives: Vec<Identity>,
    pub names: Vec<String>,
    pub towns: Vec<String>,
    /// Address and the registry that proposed it.
    pub websites: Vec<(String, &'static str)>,
    pub hints: Vec<OsmHint>,
    pub description: Option<Description>,
    /// A registry could not be asked: this place deserves another try later.
    pub unavailable: Vec<String>,
}

struct OsmElement {
    url: String,
    edited_at: Option<String>,
    point: Option<(f64, f64)>,
    tags: BTreeMap<String, String>,
}

impl OsmElement {
    fn names(&self) -> Vec<String> {
        let keys = [
            "name",
            "alt_name",
            "official_name",
            "int_name",
            "short_name",
            "loc_name",
        ];
        self.tags
            .iter()
            .filter(|(k, _)| keys.contains(&k.split(':').next().unwrap_or("")))
            .flat_map(|(_, v)| v.split(';').map(|n| n.trim().to_owned()))
            .filter(|n| !n.is_empty())
            .collect()
    }

    fn kinds(&self) -> BTreeSet<&'static str> {
        let mut out = BTreeSet::new();
        for (key, value) in &self.tags {
            match key.as_str() {
                "railway" | "public_transport" | "highway" | "aeroway" => {
                    out.insert("transport");
                }
                "shop" => {
                    out.extend(["other"].into_iter().chain(kinds(value)));
                }
                "tourism" | "historic" | "amenity" | "natural" | "leisure" | "building"
                | "place" => {
                    out.extend(kinds(&value.replace('_', " ")));
                }
                _ => {}
            }
        }
        out
    }

    /// Whether the caller gave this very element.
    fn is(&self, place: &PlaceInput) -> bool {
        let given = place.osm.as_deref();
        given.is_some_and(|id| self.url.ends_with(&format!(".org/{id}")))
    }

    fn is_sight(&self) -> bool {
        let tag = |key: &str| self.tags.get(key).map(String::as_str);
        tag("tourism") == Some("attraction")
            || tag("historic").is_some()
            || tag("natural").is_some()
    }

    fn website(&self) -> Option<&str> {
        ["website", "contact:website", "url"]
            .iter()
            .find_map(|k| self.tags.get(*k))
            .and_then(|v| v.split(';').next())
            .map(str::trim)
            .filter(|v| !v.is_empty())
    }

    fn hint(&self) -> OsmHint {
        const KEEP: &[&str] = &[
            "name",
            "website",
            "opening_hours",
            "fee",
            "charge",
            "wheelchair",
            "reservation",
            "operator",
            "check_date",
            "check_date:opening_hours",
        ];
        let kept = |(k, _): &(&String, &String)| KEEP.contains(&k.as_str());
        OsmHint {
            url: self.url.clone(),
            edited_at: self.edited_at.clone(),
            licence: "ODbL",
            tags: self
                .tags
                .iter()
                .filter(kept)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    }
}

struct Candidate<'a> {
    qid: Option<String>,
    score: u8,
    fits_kind: bool,
    distance: Option<f64>,
    entity: Option<&'a Value>,
    osm: Vec<&'a OsmElement>,
}

#[derive(Default, Clone)]
struct Labels {
    names: Vec<String>,
    iso: Option<String>,
}

pub struct PlaceIdentifier {
    client: Client,
    user_agent: String,
    /// One client per server of the Overpass service, and the one that answered last.
    servers: OnceCell<Vec<Client>>,
    healthy: AtomicUsize,
    cfg: PlacesBatchConfig,
    wikimedia: RequestBudget,
    overpass: RequestBudget,
    /// Countries and municipalities repeat all along a batch.
    labels: Mutex<HashMap<String, Labels>>,
}

fn is_qid(id: &str) -> bool {
    id.strip_prefix('Q')
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// Current statements, the preferred ones when there are any.
fn claims<'a>(entity: &'a Value, property: &str) -> Vec<&'a Value> {
    let all: Vec<&Value> = entity["claims"][property]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["rank"] != "deprecated" && c["qualifiers"]["P582"].is_null())
        .collect();
    let preferred: Vec<&Value> = all
        .iter()
        .filter(|c| c["rank"] == "preferred")
        .copied()
        .collect();
    let best = if preferred.is_empty() { all } else { preferred };
    best.into_iter()
        .map(|c| &c["mainsnak"]["datavalue"]["value"])
        .collect()
}

fn claim_ids(entity: &Value, property: &str) -> Vec<String> {
    claims(entity, property)
        .iter()
        .filter_map(|v| v["id"].as_str().map(str::to_owned))
        .collect()
}

fn entity_names(entity: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |v: &Value| {
        if let Some(name) = v.as_str() {
            let name = name.split(" (").next().unwrap_or(name).trim();
            if !name.is_empty() && !out.iter().any(|n| n == name) {
                out.push(name.to_owned());
            }
        }
    };
    for label in entity["labels"].as_object().into_iter().flatten() {
        push(&label.1["value"]);
    }
    for aliases in entity["aliases"].as_object().into_iter().flatten() {
        aliases
            .1
            .as_array()
            .into_iter()
            .flatten()
            .for_each(|a| push(&a["value"]));
    }
    for (site, link) in entity["sitelinks"].as_object().into_iter().flatten() {
        if site.ends_with("wiki") && site != "commonswiki" {
            push(&link["title"]);
        }
    }
    out
}

fn label(entity: &Value) -> String {
    ["en", "es", "mul"]
        .iter()
        .find_map(|l| entity["labels"][l]["value"].as_str())
        .map(str::to_owned)
        .or_else(|| entity_names(entity).into_iter().next())
        .unwrap_or_default()
}

/// "church in Milan, Italy" describes a church; Milan is only where it stands.
fn described_kinds(entity: &Value) -> BTreeSet<&'static str> {
    let mut out = BTreeSet::new();
    for (lang, stops) in [
        (
            "en",
            " in | of | on | near | at | above | beside | next to |,",
        ),
        ("es", " en | de | del |,"),
        ("de", " in | bei | von |,"),
    ] {
        if let Some(text) = entity["descriptions"][lang]["value"].as_str() {
            let end = stops.split('|').filter_map(|s| text.find(s)).min();
            // "Cultural heritage monument" may be anything.
            let text = text[..end.unwrap_or(text.len())].replace("monument", " ");
            out.extend(kinds(&text));
        }
    }
    out
}

fn names_a_thing_instead(entity: &Value) -> bool {
    // Disambiguation page, person, list, category, painting, film, article, book.
    const NOT_A_PLACE: &[&str] = &[
        "Q4167410",
        "Q5",
        "Q13406463",
        "Q4167836",
        "Q3305213",
        "Q11424",
        "Q13442814",
        "Q571",
        "Q7725634",
        "Q101352",
    ];
    claim_ids(entity, "P31")
        .iter()
        .any(|id| NOT_A_PLACE.contains(&id.as_str()))
}

fn round(km: f64) -> f64 {
    (km * 100.0).round() / 100.0
}

impl Candidate<'_> {
    fn identity(&self) -> Identity {
        let mut evidence = vec![match self.score {
            3 => "same name".to_owned(),
            2 => "same distinctive words".to_owned(),
            _ => "identifier given".to_owned(),
        }];
        if self.fits_kind {
            evidence.push("same kind of place".into());
        }
        if let Some(km) = self.distance {
            evidence.push(format!("{} km from the given point", round(km)));
        }
        let osm_name = || self.osm.first().and_then(|e| e.tags.get("name").cloned());
        Identity {
            wikidata: self.qid.clone(),
            label: self.entity.map(label).or_else(osm_name).unwrap_or_default(),
            description: self.entity.and_then(|e| {
                ["en", "es"]
                    .iter()
                    .find_map(|l| e["descriptions"][l]["value"].as_str())
                    .map(str::to_owned)
            }),
            distance_km: self.distance.map(round),
            evidence: evidence.join(", "),
        }
    }
}

/// The best candidate, unless another one fits as well.
fn choose(candidates: &[Candidate<'_>]) -> Option<usize> {
    let rank = |c: &Candidate<'_>| (c.score, c.fits_kind);
    let best = candidates.iter().map(rank).max()?;
    let mut top: Vec<usize> = (0..candidates.len())
        .filter(|i| rank(&candidates[*i]) == best)
        .collect();
    top.sort_by(|a, b| {
        let km = |i: &usize| candidates[*i].distance.unwrap_or(f64::MAX);
        km(a).total_cmp(&km(b))
    });
    let km = |i: usize| candidates[i].distance;
    match (top.first(), top.get(1)) {
        (Some(first), None) => Some(*first),
        // Namesakes some way off do not compete with one at the given point.
        (Some(first), Some(second)) => match (km(*first), km(*second)) {
            (Some(a), Some(b)) if b > 0.5 && b > 5.0 * a.max(0.1) => Some(*first),
            _ => None,
        },
        _ => None,
    }
}

fn client(user_agent: &str) -> ClientBuilder {
    Client::builder()
        .user_agent(user_agent)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
}

fn http_error(error: reqwest::Error) -> PirganoError {
    PirganoError::Http(error.to_string())
}

impl PlaceIdentifier {
    pub fn new(cfg: PlacesBatchConfig, user_agent: &str) -> Result<Self> {
        // Wikimedia allows 200 requests a minute to clients that say how to reach them and 10 to
        // the rest: https://www.mediawiki.org/wiki/Wikimedia_APIs/Rate_limits
        let contact = user_agent.contains("http") || user_agent.contains('@');
        let gap = |ms| Quota::with_period(Duration::from_millis(ms)).unwrap();
        Ok(Self {
            client: client(user_agent).build().map_err(http_error)?,
            user_agent: user_agent.to_owned(),
            servers: OnceCell::new(),
            healthy: AtomicUsize::new(0),
            wikimedia: RequestBudget::with_quota(
                "wikidata",
                gap(if local(&cfg.wikidata_url) {
                    1
                } else if contact {
                    400
                } else {
                    6_500
                }),
            ),
            overpass: RequestBudget::with_quota(
                "overpass",
                gap(if local(&cfg.overpass_url) { 1 } else { 2_000 }),
            ),
            cfg,
            labels: Mutex::default(),
        })
    }

    async fn action<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        params: &[(&str, &str)],
    ) -> Result<T> {
        let mut again = true;
        loop {
            let request = |_| {
                let request = self.client.get(url).query(&[("format", "json")]);
                request.query(params)
            };
            let resp = self.wikimedia.send_patiently(request).await?;
            let bytes = self.wikimedia.body(resp, 48 * 1024 * 1024).await?;
            // A busy search answers 200 with an error inside, and works a moment later.
            match self.wikimedia.action_json(&bytes) {
                Err(_) if again => again = false,
                answer => return answer,
            }
        }
    }

    async fn entities(&self, ids: &[String], props: &str) -> Result<HashMap<String, Value>> {
        let mut out = HashMap::new();
        for group in ids.chunks(IDS) {
            let ids = group.join("|");
            let params = [("action", "wbgetentities"), ("ids", &ids), ("props", props)];
            let body: WbEntitiesResp = self.action(&self.cfg.wikidata_url, &params).await?;
            // A merged item answers under its new number, inside the entry asked for.
            out.extend(
                body.entities
                    .into_iter()
                    .filter(|(_, e)| e.get("missing").is_none()),
            );
        }
        Ok(out)
    }

    /// Items with these words close to the point, in any language.
    async fn search(&self, place: &PlaceInput) -> Result<Vec<String>> {
        let (Some(lat), Some(lon)) = (place.lat, place.lon) else {
            return Ok(Vec::new());
        };
        let own: Vec<String> = distinctive(&place.name).into_iter().collect();
        let words = if own.is_empty() {
            fold(&place.name)
        } else {
            own.join(" ")
        };
        let query = format!("nearcoord:10km,{lat},{lon} {words}");
        let params = [
            ("action", "query"),
            ("list", "search"),
            ("srsearch", &query),
            ("srlimit", "10"),
        ];
        let body: Value = self.action(&self.cfg.wikidata_url, &params).await?;
        Ok(body["query"]["search"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|hit| hit["title"].as_str())
            .filter(|id| is_qid(id))
            .map(str::to_owned)
            .collect())
    }

    /// The public service is several servers behind one name, and one of them may be down.
    async fn overpass_servers(&self) -> Result<Vec<Client>> {
        let url = Url::parse(&self.cfg.overpass_url)
            .map_err(|e| PirganoError::InvalidUrl(e.to_string()))?;
        let host = url.host_str().unwrap_or_default();
        let port = url.port_or_known_default().unwrap_or(443);
        let found: Vec<SocketAddr> = match tokio::net::lookup_host((host, port)).await {
            Ok(found) => found.collect(),
            Err(_) => Vec::new(),
        };
        // Many machines resolve IPv6 addresses that they cannot reach.
        let four: Vec<SocketAddr> = found.iter().filter(|a| a.is_ipv4()).copied().collect();
        let pinned = |at: &SocketAddr| client(&self.user_agent).resolve(host, *at).build();
        let mut servers: Vec<Client> = (if four.is_empty() { &found } else { &four })
            .iter()
            .map(pinned)
            .collect::<reqwest::Result<_>>()
            .map_err(http_error)?;
        if servers.is_empty() {
            servers.push(self.client.clone());
        }
        Ok(servers)
    }

    /// One list per query, in order.
    async fn overpass(&self, queries: &[String]) -> Result<Vec<Vec<OsmElement>>> {
        let mut text = String::from("[out:json][timeout:60];");
        for (i, query) in queries.iter().enumerate() {
            text += &format!("make part n={i};out;({query});out meta center;");
        }
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("data", &text)
            .finish();
        // A sick server often never answers, so the first attempts wait less and the next one asks
        // another server.
        let servers = self.servers.get_or_try_init(|| self.overpass_servers());
        let servers = servers.await?;
        let first = self.healthy.load(Ordering::Relaxed);
        let last = AtomicUsize::new(first);
        let request = |attempt: u32| {
            let server = (first + attempt as usize - 1) % servers.len();
            last.store(server, Ordering::Relaxed);
            servers[server]
                .post(&self.cfg.overpass_url)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(form.clone())
                .timeout(Duration::from_secs(15 * u64::from(attempt)))
        };
        let resp = self.overpass.send_patiently(request).await?;
        self.healthy.store(last.into_inner(), Ordering::Relaxed);
        let bytes = self.overpass.body(resp, 48 * 1024 * 1024).await?;
        let body: Value = self.overpass.action_json(&bytes)?;
        let mut out: Vec<Vec<OsmElement>> = queries.iter().map(|_| Vec::new()).collect();
        let mut part = 0;
        for e in body["elements"].as_array().into_iter().flatten() {
            let kind = e["type"].as_str().unwrap_or("");
            if kind == "part" {
                part = e["tags"]["n"]
                    .as_str()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
                continue;
            }
            let at = if e["center"].is_object() {
                &e["center"]
            } else {
                e
            };
            let tags = e["tags"].as_object().into_iter().flatten();
            if let Some(list) = out.get_mut(part) {
                list.push(OsmElement {
                    url: format!("https://www.openstreetmap.org/{kind}/{}", e["id"]),
                    edited_at: e["timestamp"].as_str().map(str::to_owned),
                    point: at["lat"].as_f64().zip(at["lon"].as_f64()),
                    tags: tags
                        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                        .collect(),
                });
            }
        }
        Ok(out)
    }

    /// Names of countries and municipalities, asked once per batch.
    async fn learn_labels(&self, ids: BTreeSet<String>, iso: bool) -> Result<()> {
        let new: Vec<String> = {
            let known = self.labels.lock().unwrap();
            let missing = |id: &String| known.get(id).is_none_or(|l| iso && l.iso.is_none());
            ids.into_iter().filter(missing).collect()
        };
        if new.is_empty() {
            return Ok(());
        }
        // Statements of a country weigh about a megabyte, and few countries take part in a batch.
        let props = if iso {
            "labels|aliases|claims"
        } else {
            "labels|aliases"
        };
        for group in new.chunks(if iso { 8 } else { IDS }) {
            for (id, entity) in self.entities(group, props).await? {
                let code = claims(&entity, "P297").first().and_then(|v| v.as_str());
                let labels = Labels {
                    names: entity_names(&entity),
                    iso: iso.then(|| code.unwrap_or("").to_owned()),
                };
                self.labels.lock().unwrap().insert(id, labels);
            }
        }
        Ok(())
    }

    /// `None` when either side does not say.
    fn same_country(&self, place: &PlaceInput, entity: &Value) -> Option<bool> {
        let wanted = place.country.as_deref().filter(|c| !c.trim().is_empty())?;
        let known = self.labels.lock().unwrap();
        let ids = claim_ids(entity, "P17");
        let found: Vec<&Labels> = ids.iter().filter_map(|id| known.get(id)).collect();
        (!found.is_empty()).then(|| {
            found.iter().any(|l| {
                l.iso
                    .as_deref()
                    .is_some_and(|iso| iso.eq_ignore_ascii_case(wanted.trim()))
                    || l.names.iter().any(|n| fold(n) == fold(wanted))
            })
        })
    }

    fn candidates<'a>(
        &self,
        place: &PlaceInput,
        ids: &[String],
        entities: &'a HashMap<String, Value>,
        osm: &'a [OsmElement],
    ) -> Vec<Candidate<'a>> {
        let wanted = place.kinds();
        let point = place.point();
        let km =
            |at: Option<(f64, f64)>| point.zip(at).map(|(p, (lat, lon))| p.distance_km(lat, lon));
        let mut out = Vec::new();
        for id in ids {
            let Some(entity) = entities.get(id) else {
                continue;
            };
            let own: Vec<&OsmElement> = osm
                .iter()
                .filter(|e| e.tags.get("wikidata") == Some(id))
                .collect();
            let given = place.wikidata.as_deref() == Some(id) || own.iter().any(|e| e.is(place));
            if !given
                && (names_a_thing_instead(entity)
                    || self.same_country(place, entity) == Some(false))
            {
                continue;
            }
            let mut names = entity_names(entity);
            names.extend(own.iter().flat_map(|e| e.names()));
            let score = names
                .iter()
                .map(|n| name_score(&place.name, n))
                .max()
                .unwrap_or(0);
            let mut found = described_kinds(entity);
            // "Library of the monastery" shares its words, and says what it is.
            let another = !found.is_empty() && found.is_disjoint(&wanted);
            found.extend(own.iter().flat_map(|e| e.kinds()));
            let neighbour = is_neighbour(&found, &wanted);
            found.extend(
                names
                    .iter()
                    .filter(|n| name_score(&place.name, n) == score)
                    .flat_map(|n| kinds(n)),
            );
            let fits_kind = !found.is_disjoint(&wanted);
            let own_point = km(extract_p625(entity));
            let distance = own.iter().filter_map(|e| km(e.point)).chain(own_point);
            let distance = distance.min_by(f64::total_cmp);
            let reach = reach_km(&wanted, score == 3);
            // The map sometimes links a namesake's item: the item has to stand
            // here too, give or take a coarse point.
            let close = distance.is_some_and(|km| km <= reach)
                && own_point.is_none_or(|km| km <= reach.max(ELSEWHERE_KM));
            // The same words under another kind may be the town, or the museum by the castle.
            let sure = score == 3 || score == 2 && fits_kind && !another;
            if given || sure && !neighbour && close {
                out.push(Candidate {
                    qid: Some(id.clone()),
                    score,
                    fits_kind,
                    distance,
                    entity: Some(entity),
                    osm: own,
                });
            }
        }
        out
    }

    /// Fill in one answer per place, in the same order.
    pub async fn identify(&self, places: &[PlaceInput]) -> Vec<Identified> {
        let start = std::time::Instant::now();
        let mut out: Vec<Identified> = places.iter().map(|_| Identified::default()).collect();
        // 1. What OpenStreetMap has at each point, or under the given identifiers.
        let queries: Vec<String> = places.iter().map(osm_query).collect();
        let osm = match self.overpass(&queries).await {
            Ok(osm) => osm,
            Err(e) => {
                out.iter_mut()
                    .for_each(|o| o.unavailable.push(e.to_string()));
                places.iter().map(|_| Vec::new()).collect()
            }
        };
        let mut ids: Vec<Vec<String>> = places
            .iter()
            .zip(&osm)
            .map(|(place, elements)| known_ids(place, elements))
            .collect();
        // 2. The items those point to.
        let mut entities = HashMap::new();
        let mut wikidata = self.load(places, &ids, &mut entities).await;
        // 3. A search for whoever has no item yet, since items know more names than the map. The
        // only step that costs one request per place.
        let mut searched = 0;
        for (i, place) in places.iter().enumerate() {
            let found = self.candidates(place, &ids[i], &entities, &osm[i]);
            if wikidata.is_err() || place.wikidata.is_some() || !found.is_empty() {
                continue;
            }
            searched += 1;
            tracing::debug!(name = place.name, "searching");
            match self.search(place).await {
                Ok(found) => ids[i].extend(found),
                Err(e) => out[i].unavailable.push(e.to_string()),
            }
        }
        if searched > 0 {
            wikidata = self.load(places, &ids, &mut entities).await;
        }
        if let Err(e) = &wikidata {
            out.iter_mut()
                .for_each(|o| o.unavailable.push(e.to_string()));
        }
        // 4. Choose. Never between two that fit.
        for (i, place) in places.iter().enumerate() {
            self.settle(place, &ids[i], &entities, &osm[i], &mut out[i]);
        }
        // 5. Facts OpenStreetMap holds under the item, when it was not found at the point.
        let missing: Vec<usize> = (0..places.len())
            .filter(|i| {
                let found = out[*i].identity.as_ref().and_then(|x| x.wikidata.as_ref());
                found.is_some() && out[*i].hints.is_empty() && out[*i].unavailable.is_empty()
            })
            .collect();
        if !missing.is_empty() {
            let queries: Vec<String> = missing
                .iter()
                .filter_map(|i| out[*i].identity.as_ref()?.wikidata.as_ref())
                .map(|id| format!("nwr[\"wikidata\"=\"{id}\"];"))
                .collect();
            match self.overpass(&queries).await {
                Ok(found) => {
                    for (i, elements) in missing.into_iter().zip(found) {
                        add_osm(&mut out[i], &elements.iter().collect::<Vec<_>>());
                    }
                }
                Err(e) => {
                    for i in missing {
                        out[i].unavailable.push(e.to_string());
                    }
                }
            }
        }
        self.towns(&entities, &mut out).await;
        self.describe(&entities, &mut out).await;
        tracing::info!(places = places.len(), searched, items = entities.len(), elapsed = ?start.elapsed(), "identified");
        out
    }

    async fn load(
        &self,
        places: &[PlaceInput],
        ids: &[Vec<String>],
        entities: &mut HashMap<String, Value>,
    ) -> Result<()> {
        let props = "claims|labels|aliases|descriptions|sitelinks";
        let new: BTreeSet<String> = ids
            .iter()
            .flatten()
            .filter(|id| !entities.contains_key(*id))
            .cloned()
            .collect();
        let new: Vec<String> = new.into_iter().collect();
        entities.extend(self.entities(&new, props).await?);
        let countries = entities
            .values()
            .flat_map(|e| claim_ids(e, "P17"))
            .collect();
        let by_code = |p: &PlaceInput| p.country.as_deref().is_some_and(|c| c.trim().len() == 2);
        self.learn_labels(countries, places.iter().any(by_code))
            .await
    }

    fn settle(
        &self,
        place: &PlaceInput,
        ids: &[String],
        entities: &HashMap<String, Value>,
        osm: &[OsmElement],
        out: &mut Identified,
    ) {
        let mut candidates = self.candidates(place, ids, entities, osm);
        // Something mapped under this very name that has no item. Only the name and the point tie
        // them, so ask for the kind too: a bicycle stand is named after the church beside it.
        let known = |e: &&OsmElement| {
            let same = e.names().iter().any(|n| name_score(&place.name, n) == 3);
            !e.tags.contains_key("wikidata")
                && (e.is(place) || same && (e.is_sight() || !e.kinds().is_disjoint(&place.kinds())))
        };
        let loose: Vec<&OsmElement> = osm.iter().filter(known).collect();
        if candidates.is_empty() && !loose.is_empty() {
            let point = place.point().zip(loose[0].point);
            candidates.push(Candidate {
                qid: None,
                score: 3,
                fits_kind: true,
                distance: point.map(|(p, (lat, lon))| p.distance_km(lat, lon)),
                entity: None,
                osm: Vec::new(),
            });
        }
        let far = |c: &Candidate<'_>| c.distance.is_some_and(|km| km > CONFLICT_KM);
        let chosen = choose(&candidates).filter(|i| !far(&candidates[*i]));
        out.alternatives = candidates
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != chosen)
            .map(|(_, c)| c.identity())
            .take(5)
            .collect();
        out.names.push(place.name.clone());
        out.towns.extend(place.locality.clone());
        let Some(chosen) = chosen else {
            out.ambiguous = !candidates.is_empty();
            return;
        };
        let best = &candidates[chosen];
        out.identity = Some(best.identity());
        if let Some(entity) = best.entity {
            out.names.extend(entity_names(entity));
            for value in claims(entity, "P856") {
                if let Some(url) = value.as_str() {
                    out.websites.push((url.to_owned(), "wikidata"));
                }
            }
        }
        let elements: Vec<&OsmElement> = best.osm.iter().copied().chain(loose).collect();
        add_osm(out, &elements);
    }

    /// The municipalities each place stands in: the caller rarely knows them.
    async fn towns(&self, entities: &HashMap<String, Value>, out: &mut [Identified]) {
        let within = |o: &Identified| -> Vec<String> {
            let id = o.identity.as_ref().and_then(|i| i.wikidata.as_ref());
            let entity = id.and_then(|id| entities.get(id));
            ["P131", "P276"]
                .iter()
                .flat_map(|p| entity.map(|e| claim_ids(e, p)).unwrap_or_default())
                .collect()
        };
        let all: BTreeSet<String> = out.iter().flat_map(within).collect();
        if let Err(e) = self.learn_labels(all, false).await {
            for o in out.iter_mut().filter(|o| !within(o).is_empty()) {
                o.unavailable.push(e.to_string());
            }
            return;
        }
        let known = self.labels.lock().unwrap();
        for o in out.iter_mut() {
            let ids = within(o);
            let names = ids
                .iter()
                .filter_map(|id| known.get(id))
                .flat_map(|l| l.names.clone());
            o.towns.extend(names);
        }
    }

    /// The opening paragraphs of one Wikipedia article per place. Never a source of hours or fees.
    async fn describe(&self, entities: &HashMap<String, Value>, out: &mut [Identified]) {
        let mut by_lang: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
        for (i, o) in out.iter().enumerate() {
            let id = o.identity.as_ref().and_then(|i| i.wikidata.as_ref());
            let Some(links) = id
                .and_then(|id| entities.get(id))
                .and_then(|e| e["sitelinks"].as_object())
            else {
                continue;
            };
            // Few languages, since each edition is one more request.
            let known = ["en", "es", "fr", "it", "de", "pt"]
                .iter()
                .map(|lang| format!("{lang}wiki"))
                .find(|site| links.contains_key(site));
            let site = known.or_else(|| {
                let edition = |s: &&String| {
                    s.strip_suffix("wiki")
                        .is_some_and(|l| (2..=3).contains(&l.len()))
                };
                links.keys().find(edition).cloned()
            });
            if let Some(site) = site
                && let Some(title) = links[&site]["title"].as_str()
            {
                let lang = site.trim_end_matches("wiki").to_owned();
                by_lang.entry(lang).or_default().push((i, title.to_owned()));
            }
        }
        for (lang, wanted) in by_lang {
            let url = self.cfg.wikipedia_url.replace("{lang}", &lang);
            for group in wanted.chunks(EXTRACTS) {
                let titles: Vec<&str> = group.iter().map(|(_, t)| t.as_str()).collect();
                let titles = titles.join("|");
                let params = [
                    ("action", "query"),
                    ("prop", "extracts|info"),
                    ("inprop", "url"),
                    ("exintro", "1"),
                    ("explaintext", "1"),
                    ("exlimit", "max"),
                    ("titles", &titles),
                ];
                let body: Value = match self.action(&url, &params).await {
                    Ok(body) => body,
                    Err(e) => {
                        for (i, _) in group {
                            out[*i].unavailable.push(e.to_string());
                        }
                        continue;
                    }
                };
                for page in body["query"]["pages"].as_object().into_iter().flatten() {
                    let page = page.1;
                    let (Some(title), Some(text)) =
                        (page["title"].as_str(), page["extract"].as_str())
                    else {
                        continue;
                    };
                    for (i, _) in group.iter().filter(|(_, t)| t == title) {
                        if !text.trim().is_empty() {
                            out[*i].description = Some(Description {
                                url: page["fullurl"].as_str().unwrap_or_default().to_owned(),
                                lang: lang.clone(),
                                title: title.to_owned(),
                                text: text.trim().to_owned(),
                            });
                        }
                    }
                }
            }
        }
    }
}

/// A mirror on this machine needs no pacing.
fn local(url: &str) -> bool {
    url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost")
}

/// How far from the given point a place of this kind can still be the same one. Parks and
/// valleys have no single point, while the next church of the same saint may be a street away.
fn reach_km(wanted: &BTreeSet<&str>, same_name: bool) -> f64 {
    let (same, similar) = if wanted.contains("land") {
        (10.0, 1.0)
    } else if wanted.contains("nature") || wanted.contains("ruins") {
        (2.0, 1.0)
    } else {
        (0.75, 0.5)
    };
    if same_name { same } else { similar }
}

/// The longest word of its own in a name, as an Overpass pattern that forgives accents.
fn name_pattern(name: &str) -> Option<String> {
    let own = distinctive(name);
    let word = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| own.contains(&fold(w)) && (w.chars().count() > 2 || is_cjk(w)))
        .max_by_key(|w| w.chars().count())?;
    let forgiving = |c: char| match c {
        'a' | 'e' | 'i' | 'o' | 'u' | 'A' | 'E' | 'I' | 'O' | 'U' => ".".to_owned(),
        c if c.is_ascii() || is_cjk(&c.to_string()) => c.to_string(),
        _ => ".".to_owned(),
    };
    Some(word.chars().map(forgiving).collect())
}

fn osm_query(place: &PlaceInput) -> String {
    let mut query = String::new();
    if let Some((kind, id)) = place.osm.as_deref().and_then(|o| o.split_once('/'))
        && matches!(kind, "node" | "way" | "relation")
        && !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
    {
        query += &format!("{kind}({id});");
    }
    match (&place.wikidata, place.lat, place.lon) {
        (Some(id), ..) if is_qid(id) => query += &format!("nwr[\"wikidata\"=\"{id}\"];"),
        (None, Some(lat), Some(lon)) if query.is_empty() => {
            let (metres, named) = match name_pattern(&place.name) {
                Some(word) => (
                    (reach_km(&place.kinds(), true) * 1000.0) as u32,
                    format!("[~\"^(name|alt_name|official_name|int_name)(:.*)?$\"~\"{word}\",i]"),
                ),
                None => (NEAR_M, "[\"name\"]".to_owned()),
            };
            for key in ["wikidata", "website"] {
                query += &format!("nwr(around:{metres},{lat},{lon})[\"{key}\"]{named};");
            }
            // What stands on the very point may go by another name on the map.
            query += &format!("nwr(around:{HERE_M},{lat},{lon})[\"wikidata\"][\"name\"];");
        }
        _ => {}
    }
    query
}

fn known_ids(place: &PlaceInput, elements: &[OsmElement]) -> Vec<String> {
    if let Some(id) = place.wikidata.as_ref().filter(|id| is_qid(id)) {
        return vec![id.clone()];
    }
    let own = distinctive(&place.name);
    let mut found: Vec<(usize, &String)> = Vec::new();
    for e in elements {
        let Some(id) = e.tags.get("wikidata").filter(|id| is_qid(id)) else {
            continue;
        };
        // Aliases in the item may complete a partial match.
        let closeness = |name: &String| match name_score(&place.name, name) {
            0 => {
                let words = distinctive(name);
                (own.intersection(&words).count() * 10)
                    .saturating_sub(own.symmetric_difference(&words).count())
            }
            score => 100 * usize::from(score),
        };
        let best = e.names().iter().map(closeness).max().unwrap_or(0);
        let best = if e.is(place) { 1000 } else { best };
        match found.iter_mut().find(|(_, known)| *known == id) {
            Some(known) => known.0 = known.0.max(best),
            None => found.push((best, id)),
        }
    }
    found.sort_by_key(|(closeness, _)| std::cmp::Reverse(*closeness));
    found.truncate(CANDIDATES);
    found.into_iter().map(|(_, id)| id.clone()).collect()
}

fn add_osm(out: &mut Identified, elements: &[&OsmElement]) {
    for e in elements {
        for name in e.names() {
            if !out.names.contains(&name) {
                out.names.push(name);
            }
        }
        for key in ["addr:city", "addr:town", "addr:village"] {
            out.towns.extend(e.tags.get(key).cloned());
        }
        if let Some(url) = e.website() {
            out.websites.push((url.to_owned(), "openstreetmap"));
        }
        let hint = e.hint();
        if hint.tags.len() > 1 && out.hints.len() < 3 {
            out.hints.push(hint);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(name: &str, description: &str, lat: f64) -> Value {
        json!({
            "labels": {"en": {"value": name}}, "descriptions": {"en": {"value": description}},
            "claims": {"P625": [{"mainsnak": {"datavalue": {"value":
                {"latitude": lat, "longitude": 1.0}}}}]},
        })
    }

    fn mapped(name: &str, tags: &[(&str, &str)]) -> OsmElement {
        let name = [("name", name)];
        let tags = tags.iter().chain(&name);
        OsmElement {
            url: "https://www.openstreetmap.org/node/1".into(),
            edited_at: None,
            point: Some((40.0, 1.0)),
            tags: tags.map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        }
    }

    fn settle(place: &PlaceInput, items: &[Value], osm: &[OsmElement]) -> Identified {
        let identifier = PlaceIdentifier::new(PlacesBatchConfig::default(), "").unwrap();
        let ids: Vec<String> = (1..=items.len()).map(|n| format!("Q{n}")).collect();
        let entities = ids.iter().cloned().zip(items.iter().cloned()).collect();
        let mut out = Identified::default();
        identifier.settle(place, &ids, &entities, osm, &mut out);
        out
    }

    fn church() -> PlaceInput {
        PlaceInput {
            name: "Santa Maria delle Grazie".into(),
            r#type: Some("iglesia".into()),
            lat: Some(40.0),
            lon: Some(1.0),
            ..PlaceInput::default()
        }
    }

    #[test]
    fn the_name_the_kind_and_the_distance_must_agree() {
        let name = "Santa Maria delle Grazie";
        for (items, chosen, ambiguous) in [
            (vec![item(name, "church in Milan", 40.0)], Some("Q1"), false),
            // Too far away, or something that only borrows the name.
            (vec![item(name, "church in Naples", 40.01)], None, false),
            (
                vec![item(name, "railway station in Milan", 40.0)],
                None,
                false,
            ),
            (
                vec![item("Santa Maria", "church in Milan", 40.0)],
                None,
                false,
            ),
            (
                vec![item(
                    "Biblioteca di Santa Maria delle Grazie",
                    "library in Italy",
                    40.0,
                )],
                None,
                false,
            ),
            // Two that fit: at the same spot, and with the second one well away.
            (
                vec![item(name, "church", 40.0), item(name, "church", 40.001)],
                None,
                true,
            ),
            (
                vec![item(name, "church", 40.0), item(name, "church", 40.006)],
                Some("Q1"),
                false,
            ),
        ] {
            let got = settle(&church(), &items, &[]);
            let id = got.identity.as_ref().and_then(|i| i.wikidata.as_deref());
            assert_eq!((id, got.ambiguous), (chosen, ambiguous), "{items:?}");
        }
    }

    #[test]
    fn the_map_is_asked_for_the_rarest_word_without_its_accents() {
        for (name, word) in [
            ("Abbaye du Thoronet", Some("Th.r.n.t")),
            ("Museu do Côa", Some("C..")),
            ("清水寺", Some("清水寺")),
            ("Village Museum", None),
        ] {
            assert_eq!(name_pattern(name).as_deref(), word);
        }
        let place = PlaceInput {
            name: "rowan\"];out;".into(),
            ..church()
        };
        assert!(!osm_query(&place).contains("];out"));
    }

    #[test]
    fn a_given_identifier_is_used_unless_the_point_contradicts_it() {
        let mut place = church();
        place.wikidata = Some("Q1".into());
        let near = settle(&place, &[item("Another name", "", 40.05)], &[]);
        assert_eq!(
            near.identity.unwrap().evidence,
            "identifier given, 5.56 km from the given point"
        );
        let far = settle(&place, &[item("Another name", "", 45.0)], &[]);
        assert!(far.identity.is_none() && far.ambiguous);
    }

    #[test]
    fn an_item_linked_from_the_map_by_mistake_is_refused() {
        let name = "Santa Maria delle Grazie";
        let church_here = mapped(name, &[("building", "church"), ("wikidata", "Q1")]);
        for (lat, found) in [(40.02, true), (41.0, false)] {
            let items = [item(name, "church", lat)];
            let got = settle(&church(), &items, std::slice::from_ref(&church_here));
            assert_eq!(got.identity.is_some(), found);
        }
    }

    #[test]
    fn a_map_feature_without_an_item_must_be_of_the_kind() {
        let name = "Santa Maria delle Grazie";
        let web = ("website", "https://a.example/");
        let bikes = mapped(name, &[("amenity", "bicycle_rental"), web]);
        assert!(settle(&church(), &[], &[bikes]).identity.is_none());
        for tag in [("building", "church"), ("tourism", "attraction")] {
            let got = settle(&church(), &[], &[mapped(name, &[tag, web])]);
            assert_eq!(got.websites, [(web.1.to_owned(), "openstreetmap")]);
            assert_eq!(got.hints[0].licence, "ODbL");
        }
    }
}
