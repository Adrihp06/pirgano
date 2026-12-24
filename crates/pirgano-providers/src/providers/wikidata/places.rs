//! Identify many places with few requests: per group, one Overpass query, one query to Wikidata's
//! query service for the places the map did not settle, and the items in fifties.
//!
//! The evidence is the name, the kind of place, the distance and the country. When two candidates
//! fit equally well, or the only one is of an unknown kind, the place is ambiguous.

use super::{WbEntitiesResp, extract_p625};
use crate::providers::budget::RequestBudget;
use governor::Quota;
use pirgano_core::config::PlacesBatchConfig;
use pirgano_core::{GeoNear, PirganoError, Result};
use pirgano_fetch::place_text::{distinctive, fold, is_cjk, is_neighbour, kinds, name_score};
use reqwest::{Client, RequestBuilder};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Around the given point, for names without a word of their own.
const NEAR_M: u32 = 300;
const HERE_M: u32 = 60;
/// Items considered per place, those with the closest names.
const CANDIDATES: usize = 3;
/// Items per Action API request without special rights.
const IDS: usize = 50;
/// An item whose own point is this far from its place on the map is about another place, except
/// for rivers and areas.
const ELSEWHERE_KM: f64 = 5.0;
/// Places per Overpass query and its longest run: public servers cut an answer at a minute.
const MAP_GROUP: usize = 25;
const QUERY_SECONDS: u64 = 50;
/// How long a batch goes on without a map server that did not answer.
const MAP_PAUSE: Duration = Duration::from_secs(600);
/// Places per query around their points, which Wikidata also cuts at a minute.
const NEAR_GROUP: usize = 50;
/// This close, the only candidate with the very name is the place, whatever its kind.
const HERE_KM: f64 = 0.2;
/// Tries of a registry request, about a minute in all when it refuses at once.
const ATTEMPTS: u32 = 5;
const MAX_BYTES: usize = 48 * 1024 * 1024;
/// Goes before the item of a country to keep the codes of its languages among the names.
const LANGUAGES: &str = "languages of ";
/// Where it stands: administrative entity, location.
const TOWNS: [&str; 2] = ["P131", "P276"];
/// Operator, owner, maintained by.
const OPERATORS: [&str; 3] = ["P137", "P127", "P126"];
/// Properties whose values need a name, and countries their code; the last one is "instance of".
const ABOUT: [&str; 7] = ["P131", "P276", "P137", "P127", "P126", "P17", "P31"];
/// An item whose own point is further than this from the given one does not explain it.
const ANOTHER_POINT_KM: f64 = 0.3;
/// A given identifier further than this from the given point contradicts it.
const CONFLICT_KM: f64 = 25.0;

/// One place to identify, as the caller knows it.
/// Catalogues leave unknown fields empty and write numbers as text.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PlaceInput {
    pub name: String,
    /// Other names of the place: a list, or one or several per language.
    #[serde(deserialize_with = "texts")]
    pub aliases: Vec<String>,
    /// ISO 3166-1 alpha-2 code, or the country's name in any language.
    #[serde(deserialize_with = "filled")]
    pub country: Option<String>,
    #[serde(alias = "place_type", deserialize_with = "filled")]
    pub r#type: Option<String>,
    #[serde(deserialize_with = "number")]
    pub lat: Option<f64>,
    #[serde(deserialize_with = "number")]
    pub lon: Option<f64>,
    #[serde(deserialize_with = "filled")]
    pub locality: Option<String>,
    /// `Q…`, used without searching.
    #[serde(deserialize_with = "filled")]
    pub wikidata: Option<String>,
    /// `node/1`, `way/1` or `relation/1`, used without searching.
    #[serde(deserialize_with = "filled")]
    pub osm: Option<String>,
    /// An unverified address from a catalogue: one more candidate.
    #[serde(deserialize_with = "filled")]
    pub website: Option<String>,
}

fn filled<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<String>, D::Error> {
    let text = Option::<String>::deserialize(d)?;
    Ok(text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()))
}

fn texts<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<String>, D::Error> {
    fn collect(value: Value, out: &mut Vec<String>) {
        match value {
            Value::String(text) => out.push(text.trim().to_owned()),
            Value::Array(all) => all.into_iter().for_each(|v| collect(v, out)),
            Value::Object(all) => all.into_iter().for_each(|(_, v)| collect(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    collect(Value::deserialize(d)?, &mut out);
    // "The castle" names any castle.
    out.retain(|name| !distinctive(name).is_empty());
    Ok(out)
}

fn number<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<f64>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Ok(None),
        Value::String(text) if text.trim().is_empty() => Ok(None),
        Value::String(text) => text.trim().parse().map(Some).map_err(D::Error::custom),
        other => other
            .as_f64()
            .map(Some)
            .ok_or_else(|| D::Error::custom("not a number")),
    }
}

impl PlaceInput {
    fn point(&self) -> Option<GeoNear> {
        Some(GeoNear {
            lat: self.lat?,
            lon: self.lon?,
            radius_km: 1.0,
        })
    }

    fn names(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.name).chain(&self.aliases)
    }

    /// How well a name found somewhere agrees with any of the given ones.
    fn score(&self, found: &str) -> u8 {
        let scores = self.names().map(|name| name_score(name, found));
        scores.max().unwrap_or(0)
    }

    fn kinds(&self) -> BTreeSet<&'static str> {
        let mut out = kinds(&self.name);
        out.extend(self.r#type.as_deref().map(kinds).unwrap_or_default());
        out
    }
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
    /// Its articles in English, Spanish and the languages of the country, unread.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub wikipedia: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default)]
pub struct Identified {
    pub identity: Option<Identity>,
    /// Several places fit, or the given data contradict each other.
    pub ambiguous: bool,
    pub alternatives: Vec<Identity>,
    pub names: Vec<String>,
    pub towns: Vec<String>,
    /// Its postal codes and telephone numbers.
    pub contacts: Vec<String>,
    /// Who runs or owns the place.
    pub operators: Vec<String>,
    /// Address and the registry that proposed it.
    pub websites: Vec<(String, &'static str)>,
    /// OpenStreetMap tags under their own licence, never quotes from the official site.
    pub hints: Vec<Value>,
    /// A registry could not be asked: this place deserves another try later.
    pub unavailable: Vec<String>,
}

const NAMES: [&str; 5] = ["name", "alt_name", "official_name", "int_name", "loc_name"];

struct OsmElement {
    url: String,
    /// South, west, north and east of everything it covers.
    bounds: Option<[f64; 4]>,
    tags: BTreeMap<String, String>,
}

impl OsmElement {
    fn names(&self) -> Vec<String> {
        self.tags
            .iter()
            .filter(|(k, _)| NAMES.contains(&k.split(':').next().unwrap_or("")))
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

    /// From the point to the nearest side: nothing for whoever stands inside the park.
    fn km_from(&self, point: &GeoNear) -> Option<f64> {
        let [south, west, north, east] = self.bounds?;
        let (lat, lon) = (point.lat.clamp(south, north), point.lon.clamp(west, east));
        Some(point.distance_km(lat, lon))
    }

    /// Whether the caller gave this very element.
    fn is(&self, place: &PlaceInput) -> bool {
        let given = place.osm.as_deref();
        given.is_some_and(|id| self.url.ends_with(&format!(".org/{id}")))
    }

    fn is_town(&self) -> bool {
        let place = self.tags.get("place").map(String::as_str);
        place.is_some_and(|p| !matches!(p, "island" | "islet" | "archipelago" | "square"))
            || self
                .tags
                .get("boundary")
                .is_some_and(|b| b == "administrative")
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

    /// What a visitor may want to know, if there is anything beyond its name.
    fn hint(&self) -> Option<Value> {
        const KEEP: &str = "website opening_hours fee charge wheelchair reservation operator \
             check_date check_date:opening_hours";
        let kept = |(k, _): &(&String, &String)| KEEP.split(' ').any(|keep| keep == *k);
        let tags: BTreeMap<_, _> = self.tags.iter().filter(kept).collect();
        let name = self.tags.get("name");
        (!tags.is_empty())
            .then(|| json!({"url": self.url, "licence": "ODbL", "name": name, "tags": tags}))
    }
}

struct Candidate<'a> {
    qid: Option<String>,
    score: u8,
    fits_kind: bool,
    /// Of another kind, or nothing says of which.
    doubtful: bool,
    distance: Option<f64>,
    entity: Option<&'a Value>,
    osm: Vec<&'a OsmElement>,
}

pub struct PlaceIdentifier {
    client: Client,
    cfg: PlacesBatchConfig,
    wikimedia: RequestBudget,
    overpass: RequestBudget,
    /// When the map server may be asked again.
    map_back: Mutex<Option<Instant>>,
    /// Names of towns, kinds and operators repeat all along a batch.
    labels: Mutex<HashMap<String, Vec<String>>>,
}

fn is_qid(id: &str) -> bool {
    id.strip_prefix('Q')
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// `Q64` out of `http://www.wikidata.org/entity/Q64`.
fn item_id(cell: &Value) -> Option<&str> {
    let id = cell["value"].as_str()?.rsplit('/').next();
    id.filter(|id| is_qid(id))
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

/// Whether this is how the item is called, and not one more of its names.
fn is_label(entity: &Value, place: &PlaceInput) -> bool {
    let labels = entity["labels"].as_object().into_iter().flatten();
    let mut names = labels.filter_map(|(_, v)| v["value"].as_str());
    names.any(|n| place.score(n) == 3)
}

fn label(entity: &Value) -> String {
    ["en", "es", "mul"]
        .iter()
        .find_map(|l| entity["labels"][l]["value"].as_str())
        .map(str::to_owned)
        .or_else(|| entity_names(entity).into_iter().next())
        .unwrap_or_default()
}

/// Its Wikipedia articles in these languages, by language.
fn articles(entity: &Value, languages: &[String]) -> BTreeMap<String, String> {
    let article = |lang: &String| {
        let title =
            entity["sitelinks"][format!("{}wiki", lang.replace('-', "_"))]["title"].as_str()?;
        let mut url = url::Url::parse(&format!("https://{lang}.wikipedia.org/")).ok()?;
        let mut path = url.path_segments_mut().ok()?;
        path.push("wiki").push(&title.replace(' ', "_"));
        drop(path);
        Some((lang.clone(), url.into()))
    };
    languages.iter().filter_map(article).collect()
}

/// "church in Milan, Italy" is about a church, and "constituency of the House" about no house.
fn main_kinds(text: &str, lang: &str) -> BTreeSet<&'static str> {
    let stops = match lang {
        "en" => " in | of | on | near | at | above | beside | next to |,",
        "es" => " en | de | del |,",
        _ => " in | im | bei | von |,",
    };
    let end = stops.split('|').filter_map(|s| text.find(s)).min();
    // "Cultural heritage monument" may be anything.
    kinds(&text[..end.unwrap_or(text.len())].replace("monument", " "))
}

fn described_kinds(entity: &Value) -> BTreeSet<&'static str> {
    let text = |lang| entity["descriptions"][lang]["value"].as_str();
    let langs = ["en", "es", "de"].into_iter();
    let known = langs.filter_map(|lang| Some(main_kinds(text(lang)?, lang)));
    known.flatten().collect()
}

fn names_a_thing_instead(entity: &Value) -> bool {
    // Disambiguation page, person, list, category, painting, film, article, book.
    const NOT_A_PLACE: &str = "Q4167410 Q5 Q13406463 Q4167836 Q3305213 Q11424 Q13442814 Q571 \
         Q7725634 Q101352";
    let ids = claim_ids(entity, "P31");
    NOT_A_PLACE
        .split(' ')
        .any(|no| ids.iter().any(|id| id == no))
}

/// The host of an address, however it is written.
fn site_host(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#', ':']).next()?.to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    (!host.is_empty()).then(|| host.to_owned())
}

fn round(km: f64) -> f64 {
    (km * 100.0).round() / 100.0
}

impl Candidate<'_> {
    /// The given name, point and website are all of something else: only an alias and the country
    /// led here, and they may be the ones of the place next door. Each alone means little, since
    /// names change, big places have many points and websites move.
    fn is_next_door(&self, place: &PlaceInput) -> bool {
        let Some(entity) = self.entity else {
            return false;
        };
        let given = place.website.as_deref().and_then(site_host);
        let own_sites = claims(entity, "P856").into_iter().filter_map(Value::as_str);
        let mapped_sites = self.osm.iter().filter_map(|e| e.website());
        let sites: Vec<_> = own_sites
            .chain(mapped_sites)
            .filter_map(site_host)
            .collect();
        let another_site = !sites.is_empty() && given.is_some_and(|given| !sites.contains(&given));
        let mut names = entity_names(entity);
        names.extend(self.osm.iter().flat_map(|e| e.names()));
        let another_name = names.iter().all(|n| name_score(&place.name, n) == 0);
        let another_point = extract_p625(entity)
            .zip(place.point())
            .is_some_and(|((lat, lon), at)| at.distance_km(lat, lon) > ANOTHER_POINT_KM);
        another_site && another_name && another_point
    }

    fn identity(&self) -> Identity {
        let mut evidence = vec![match self.score {
            3.. => "same name".to_owned(),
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
            wikipedia: BTreeMap::new(),
        }
    }
}

/// The best candidate, unless another one fits as well.
fn choose(candidates: &[Candidate<'_>]) -> Option<usize> {
    let rank = |i: &usize| (candidates[*i].score, candidates[*i].fits_kind);
    let best = (0..candidates.len()).max_by_key(rank)?;
    let same = (0..candidates.len()).filter(|i| rank(i) == rank(&best));
    (same.count() == 1).then_some(best)
}

fn post(client: &Client, url: &str, field: &str, value: &str) -> RequestBuilder {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    client
        .post(url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form.append_pair(field, value).finish())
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
        // A mirror on this machine needs no pacing.
        let local =
            |url: &str| url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost");
        let wikimedia = match (local(&cfg.wikidata_url), contact) {
            (true, _) => 1,
            (_, true) => 400,
            _ => 6_500,
        };
        let overpass = if local(&cfg.overpass_url) { 1 } else { 2_000 };
        Ok(Self {
            client: Client::builder()
                .user_agent(user_agent)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(QUERY_SECONDS + 10))
                .build()
                .map_err(http_error)?,
            wikimedia: RequestBudget::with_quota("wikidata", gap(wikimedia)),
            overpass: RequestBudget::with_quota("overpass", gap(overpass)),
            map_back: Mutex::default(),
            cfg,
            labels: Mutex::default(),
        })
    }

    async fn entities(&self, ids: &[String], props: &str) -> Result<HashMap<String, Value>> {
        let mut out = HashMap::new();
        for group in ids.chunks(IDS) {
            let ids = group.join("|");
            let params = [
                ("action", "wbgetentities"),
                ("format", "json"),
                ("ids", &ids),
                ("props", props),
            ];
            let request = || self.client.get(&self.cfg.wikidata_url).query(&params);
            let resp = self.wikimedia.send_patiently(ATTEMPTS, request).await?;
            let bytes = self.wikimedia.body(resp, MAX_BYTES).await?;
            let body: WbEntitiesResp = self.wikimedia.action_json(&bytes)?;
            // A merged item answers under its new number, inside the entry asked for.
            out.extend(
                body.entities
                    .into_iter()
                    .filter(|(_, e)| e.get("missing").is_none()),
            );
        }
        Ok(out)
    }

    async fn sparql(&self, query: &str) -> Result<Vec<Value>> {
        let request = || {
            post(&self.client, &self.cfg.wikidata_query_url, "query", query)
                .header("Accept", "application/sparql-results+json")
        };
        let resp = self.wikimedia.send_patiently(ATTEMPTS, request).await?;
        let bytes = self.wikimedia.body(resp, MAX_BYTES).await?;
        let mut body: Value = self.wikimedia.action_json(&bytes)?;
        let rows = body["results"]["bindings"].take();
        Ok(serde_json::from_value(rows).unwrap_or_default())
    }

    /// For each place, the items around its point with its rarest word in any of their names.
    async fn nearby(&self, places: &[&PlaceInput]) -> Result<Vec<Vec<String>>> {
        let mut parts = Vec::new();
        for (i, place) in places.iter().enumerate() {
            let (Some(lat), Some(lon)) = (place.lat, place.lon) else {
                continue;
            };
            let (km, named) = match name_pattern(place) {
                Some(word) => (
                    reach_km(&place.kinds(), true),
                    format!("FILTER(REGEX(STR(?name),\"{word}\",\"i\"))"),
                ),
                None => (f64::from(NEAR_M) / 1000.0, String::new()),
            };
            parts.push(format!(
                "{{BIND({i} AS ?i) SERVICE wikibase:around {{?item wdt:P625 ?at. \
                 bd:serviceParam wikibase:center \"Point({lon} {lat})\"^^geo:wktLiteral; \
                 wikibase:radius \"{km}\".}} ?item rdfs:label|skos:altLabel ?name. {named}}}"
            ));
        }
        if parts.is_empty() {
            return Ok(places.iter().map(|_| Vec::new()).collect());
        }
        let query = format!(
            "SELECT DISTINCT ?i ?item (STR(?name) AS ?n) {{{}}}",
            parts.join("UNION")
        );
        let rows = self.sparql(&query).await?;
        let mut found: Vec<Vec<(&str, &str)>> = places.iter().map(|_| Vec::new()).collect();
        for row in &rows {
            let i = row["i"]["value"]
                .as_str()
                .and_then(|i| i.parse::<usize>().ok());
            if let (Some(list), Some(id)) =
                (i.and_then(|i| found.get_mut(i)), item_id(&row["item"]))
            {
                list.push((id, row["n"]["value"].as_str().unwrap_or("")));
            }
        }
        let closest = |(place, found): (&&PlaceInput, _)| closest(place, found);
        Ok(places.iter().zip(found).map(closest).collect())
    }

    /// One list per query, in order. A batch goes on without a server that does not answer.
    async fn overpass(
        &self,
        queries: &[String],
    ) -> Vec<std::result::Result<Vec<OsmElement>, String>> {
        let mut out = Vec::new();
        for group in queries.chunks(MAP_GROUP) {
            let back = *self.map_back.lock().unwrap();
            if self.cfg.overpass_url.is_empty() {
                out.extend(group.iter().map(|_| Ok(Vec::new())));
            } else if back.is_some_and(|at| at > Instant::now()) {
                let why = "overpass: not asked, it was not answering";
                out.extend(group.iter().map(|_| Err(why.to_owned())));
            } else {
                out.extend(self.overpass_halves(group).await);
            }
        }
        out
    }

    /// Out of time or memory, a smaller question may work.
    async fn overpass_halves(
        &self,
        queries: &[String],
    ) -> Vec<std::result::Result<Vec<OsmElement>, String>> {
        match self.overpass_group(queries).await {
            Ok(Some(found)) => found.into_iter().map(Ok).collect(),
            Ok(None) if queries.len() > 1 => {
                let (a, b) = queries.split_at(queries.len() / 2);
                let mut out = Box::pin(self.overpass_halves(a)).await;
                out.extend(Box::pin(self.overpass_halves(b)).await);
                out
            }
            Ok(None) => vec![Err("overpass: the query did not finish".to_owned())],
            Err(e) => {
                *self.map_back.lock().unwrap() = Some(Instant::now() + MAP_PAUSE);
                queries.iter().map(|_| Err(e.to_string())).collect()
            }
        }
    }

    /// Nothing when the server gave up half way.
    async fn overpass_group(&self, queries: &[String]) -> Result<Option<Vec<Vec<OsmElement>>>> {
        let mut text = format!("[out:json][timeout:{QUERY_SECONDS}];");
        for (i, query) in queries.iter().enumerate() {
            text += &format!("make part n={i};out;{query}out tags bb;");
        }
        let request = || post(&self.client, &self.cfg.overpass_url, "data", &text);
        let resp = self.overpass.send_patiently(3, request).await?;
        let bytes = self.overpass.body(resp, MAX_BYTES).await?;
        let body: Value = self.overpass.action_json(&bytes)?;
        // Out of time or memory, it answers 200 with what it had and says so here.
        if let Some(remark) = body["remark"].as_str() {
            tracing::warn!("overpass: {remark}");
            return Ok(None);
        }
        let mut out: Vec<Vec<OsmElement>> = queries.iter().map(|_| Vec::new()).collect();
        let mut part = 0;
        for e in body["elements"].as_array().into_iter().flatten() {
            let kind = e["type"].as_str().unwrap_or("");
            if kind == "part" {
                let n = e["tags"]["n"].as_str().and_then(|n| n.parse().ok());
                part = n.unwrap_or(0);
                continue;
            }
            let side = |key: &str, own: &str| e["bounds"][key].as_f64().or(e[own].as_f64());
            let bounds = [
                side("minlat", "lat"),
                side("minlon", "lon"),
                side("maxlat", "lat"),
                side("maxlon", "lon"),
            ];
            let tags = e["tags"].as_object().into_iter().flatten();
            if let Some(list) = out.get_mut(part) {
                list.push(OsmElement {
                    url: format!("https://www.openstreetmap.org/{kind}/{}", e["id"]),
                    bounds: bounds
                        .iter()
                        .all(Option::is_some)
                        .then(|| bounds.map(Option::unwrap)),
                    tags: tags
                        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                        .collect(),
                });
            }
        }
        Ok(Some(out))
    }

    /// `None` when either side does not say.
    fn same_country(&self, place: &PlaceInput, entity: &Value) -> Option<bool> {
        let wanted = fold(place.country.as_deref()?);
        let names = self.names_of(&claim_ids(entity, "P17"));
        (!names.is_empty()).then(|| names.iter().any(|n| fold(n) == wanted))
    }

    fn names_of(&self, ids: &[String]) -> Vec<String> {
        let known = self.labels.lock().unwrap();
        let found = ids.iter().filter_map(|id| known.get(id));
        found.flatten().cloned().collect()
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
        let mut out = Vec::new();
        for id in ids {
            let Some(entity) = entities.get(id) else {
                continue;
            };
            let mut names = entity_names(entity);
            // A villa in the city may carry the city's item: what it is called has to agree too.
            let agrees = |e: &&OsmElement| {
                let known =
                    |a: &String| place.score(a) > 0 || names.iter().any(|b| name_score(a, b) > 0);
                e.is(place) || e.names().iter().any(known)
            };
            let linked = osm.iter().filter(|e| e.tags.get("wikidata") == Some(id));
            let own: Vec<&OsmElement> = linked.filter(agrees).collect();
            let given = place.wikidata.as_deref() == Some(id) || own.iter().any(|e| e.is(place));
            if !given
                && (names_a_thing_instead(entity)
                    || self.same_country(place, entity) == Some(false))
            {
                continue;
            }
            names.extend(own.iter().flat_map(|e| e.names()));
            let score = names.iter().map(|n| place.score(n)).max();
            let score = score.unwrap_or(0);
            let mut found = described_kinds(entity);
            for class in claim_ids(entity, "P31") {
                let names = self.names_of(&[class]);
                found.extend(names.first().into_iter().flat_map(|n| main_kinds(n, "en")));
            }
            // "Library of the monastery" shares its words, and says what it is.
            let fits_item = !found.is_disjoint(&wanted);
            let another = !found.is_empty() && !fits_item;
            found.extend(own.iter().flat_map(|e| e.kinds()));
            // Whatever else a town is, it is not the ruin or the church that bears its name, unless
            // its item says so.
            let town = !own.is_empty()
                && own.iter().all(|e| e.is_town())
                && !wanted.contains("town")
                && !fits_item;
            // A square may be the sight itself. The station and the hotel by it never are.
            let neighbour = is_neighbour(&found, &wanted);
            let square = score == 3 && found.iter().all(|k| matches!(*k, "street" | "other"));
            let unknown = found.is_empty() && own.is_empty();
            // "Historic site" and "family attraction" may be anything.
            let vague = wanted.iter().all(|kind| matches!(*kind, "ruins" | "other"));
            found.extend(
                names
                    .iter()
                    .filter(|n| place.score(n) == score)
                    .flat_map(|n| kinds(n)),
            );
            let fits_kind = !found.is_disjoint(&wanted);
            let at = extract_p625(entity);
            let own_point = at.zip(point).map(|((lat, lon), p)| p.distance_km(lat, lon));
            let mapped = own.iter().filter_map(|e| e.km_from(&point?));
            let distance = mapped.chain(own_point).min_by(f64::total_cmp);
            let reach = reach_km(&wanted, score == 3);
            // The map sometimes links a namesake's item: the item has to stand here too, give or
            // take a coarse point, or anywhere within what the map draws for it.
            let within = |(lat, lon): (f64, f64)| {
                let at = GeoNear {
                    lat,
                    lon,
                    radius_km: 1.0,
                };
                own.iter()
                    .filter_map(|e| e.km_from(&at))
                    .any(|km| km <= ELSEWHERE_KM)
            };
            let close = distance.is_some_and(|km| km <= reach)
                && (wanted.contains("land")
                    || own_point
                        .is_none_or(|km| km <= reach.max(ELSEWHERE_KM) || at.is_some_and(within)));
            // The same words under another kind may be the town, or the museum by the castle.
            let sure = score == 3
                || score == 2 && !another && kinds(&place.name).is_subset(&found) && fits_kind;
            if given || sure && !town && close && (!neighbour || square) {
                out.push(Candidate {
                    qid: Some(id.clone()),
                    score: score + u8::from(score == 3 && is_label(entity, place)),
                    fits_kind,
                    doubtful: !given && (neighbour || !fits_kind && (unknown || !vague)),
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
        let mut osm = Vec::new();
        for (found, out) in self.overpass(&queries).await.into_iter().zip(&mut out) {
            osm.push(found.unwrap_or_else(|e| {
                out.unavailable.push(e);
                Vec::new()
            }));
        }
        // 2. The items those point to.
        let mut ids: Vec<Vec<String>> = places
            .iter()
            .zip(&osm)
            .map(|(place, elements)| known_ids(place, elements))
            .collect();
        let mut entities = HashMap::new();
        let mut wikidata = self.load(places, &ids, &mut entities).await;
        // 3. Items know more names than the map, and more places.
        let open: Vec<usize> = (0..places.len())
            .filter(|i| {
                let found = self.candidates(&places[*i], &ids[*i], &entities, &osm[*i]);
                let clear = found.iter().any(|c| c.score > 3 && !c.doubtful);
                places[*i].wikidata.is_none() && !clear
            })
            .collect();
        if wikidata.is_ok() && !open.is_empty() {
            let asked: Vec<&PlaceInput> = open.iter().map(|i| &places[*i]).collect();
            let mut found = Ok(Vec::new());
            for group in asked.chunks(NEAR_GROUP) {
                if let Ok(all) = &mut found {
                    match self.nearby(group).await {
                        Ok(more) => all.extend(more),
                        Err(e) => found = Err(e),
                    }
                }
            }
            wikidata = match found {
                Ok(found) => {
                    for (i, found) in open.iter().zip(found) {
                        let known = std::mem::take(&mut ids[*i]);
                        let more = found.into_iter().filter(|id| !known.contains(id));
                        ids[*i] = more.chain(known.iter().cloned()).collect();
                    }
                    self.load(places, &ids, &mut entities).await
                }
                Err(e) => Err(e),
            };
        }
        // 4. Choose. Never between two that fit.
        for (i, place) in places.iter().enumerate() {
            if let Err(e) = &wikidata {
                out[i].unavailable.push(e.to_string());
            }
            self.settle(place, &ids[i], &entities, &osm[i], &mut out[i]);
        }
        tracing::info!(places = places.len(), searched = open.len(), items = entities.len(), elapsed = ?start.elapsed(), "identified");
        out
    }

    async fn load(
        &self,
        places: &[PlaceInput],
        ids: &[Vec<String>],
        entities: &mut HashMap<String, Value>,
    ) -> Result<()> {
        let props = "claims|labels|aliases|descriptions|sitelinks";
        let new: BTreeSet<&String> = ids.iter().flatten().collect();
        let new = new.into_iter().filter(|id| !entities.contains_key(*id));
        let new: Vec<String> = new.cloned().collect();
        entities.extend(self.entities(&new, props).await?);
        // The names of its town, its kind and whoever runs it, for items with the right name.
        let mut wanted = BTreeSet::new();
        for (place, id) in places
            .iter()
            .zip(ids)
            .flat_map(|(p, ids)| ids.iter().map(move |i| (p, i)))
        {
            let Some(entity) = entities.get(id) else {
                continue;
            };
            let named = entity_names(entity).iter().any(|n| place.score(n) > 0);
            if named || place.wikidata.is_some() || place.osm.is_some() {
                wanted.extend(ABOUT.iter().flat_map(|p| claim_ids(entity, p)));
            }
        }
        {
            let mut known = self.labels.lock().unwrap();
            wanted.retain(|id| !known.contains_key(id));
            known.extend(wanted.iter().map(|id| (id.clone(), Vec::new())));
        }
        if wanted.is_empty() {
            return Ok(());
        }
        // One request for hundreds of them, where the Action API takes fifty.
        let items: Vec<String> = wanted.iter().map(|id| format!("wd:{id}")).collect();
        let query = format!(
            "SELECT DISTINCT ?i ?n ?main {{VALUES ?i {{{}}} \
             {{?i rdfs:label ?n BIND(1 AS ?main)}} UNION {{?i skos:altLabel|wdt:P297 ?n}} \
             UNION {{?i wdt:P37/wdt:P424 ?n BIND(2 AS ?main)}}}}",
            items.join(" ")
        );
        let rows = self.sparql(&query).await;
        let mut known = self.labels.lock().unwrap();
        if rows.is_err() {
            known.retain(|id, _| !wanted.contains(id));
        }
        for row in rows? {
            let (Some(id), Some(name)) = (item_id(&row["i"]), row["n"]["value"].as_str()) else {
                continue;
            };
            if row["main"]["value"] == "2" {
                let spoken = known.entry(format!("{LANGUAGES}{id}")).or_default();
                spoken.push(name.to_owned());
            } else if let Some(names) = known.get_mut(id) {
                // The English label first: kinds are told by that name alone.
                let english = row["n"]["xml:lang"] == "en" && !row["main"].is_null();
                names.insert(if english { 0 } else { names.len() }, name.to_owned());
            }
        }
        Ok(())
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
            let same = e.names().iter().any(|n| place.score(n) == 3);
            !e.tags.contains_key("wikidata")
                && (e.is(place) || same && (e.is_sight() || !e.kinds().is_disjoint(&place.kinds())))
        };
        let loose: Vec<&OsmElement> = osm.iter().filter(known).collect();
        if candidates.is_empty() && !loose.is_empty() {
            candidates.push(Candidate {
                qid: None,
                score: 3,
                fits_kind: true,
                doubtful: false,
                distance: place.point().and_then(|p| loose[0].km_from(&p)),
                entity: None,
                osm: loose[..1].to_vec(),
            });
        }
        let far = |c: &Candidate<'_>| c.distance.is_some_and(|km| km > CONFLICT_KM);
        let doubtful = |c: &Candidate<'_>| c.doubtful || far(c);
        let alone = |c: &Candidate<'_>| {
            candidates.len() == 1 && c.score >= 3 && c.distance.is_some_and(|km| km <= HERE_KM)
        };
        let chosen = choose(&candidates).filter(|i| {
            let c = &candidates[*i];
            (!doubtful(c) || alone(c)) && !c.is_next_door(place)
        });
        out.alternatives = candidates
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != chosen)
            .map(|(_, c)| c.identity())
            .take(5)
            .collect();
        out.names.extend(place.names().cloned());
        out.towns.extend(place.locality.clone());
        let Some(chosen) = chosen else {
            out.ambiguous = !candidates.is_empty();
            return;
        };
        let best = &candidates[chosen];
        let mut identity = best.identity();
        if let Some(entity) = best.entity {
            let mut languages = vec!["en".to_owned(), "es".to_owned()];
            for country in claim_ids(entity, "P17") {
                let spoken = self.names_of(&[format!("{LANGUAGES}{country}")]);
                languages.extend(spoken);
            }
            identity.wikipedia = articles(entity, &languages);
            out.names.extend(entity_names(entity));
            for value in claims(entity, "P856") {
                if let Some(url) = value.as_str() {
                    out.websites.push((url.to_owned(), "wikidata"));
                }
            }
            // Postal code and telephone number.
            let contacts = ["P281", "P1329"].iter().flat_map(|p| claims(entity, p));
            out.contacts
                .extend(contacts.filter_map(|v| v.as_str().map(str::to_owned)));
            let named = |property| self.names_of(&claim_ids(entity, property));
            out.towns.extend(TOWNS.iter().flat_map(|p| named(p)));
            out.operators
                .extend(OPERATORS.iter().flat_map(|p| named(p)));
        }
        out.identity = Some(identity);
        for e in &best.osm {
            out.add(e);
        }
        for e in loose.iter().filter(|_| best.entity.is_some()) {
            out.add(e);
        }
    }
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

/// The longest word of its own in each name, as a pattern that forgives accents.
fn name_pattern(place: &PlaceInput) -> Option<String> {
    let mut words: Vec<String> = Vec::new();
    for name in place.names() {
        let own = distinctive(name);
        let all = name.split(|c: char| !c.is_alphanumeric());
        let own = all.filter(|w| own.contains(&fold(w)) && (w.chars().count() > 2 || is_cjk(w)));
        let forgiving = |c: char| match c {
            'a' | 'e' | 'i' | 'o' | 'u' | 'A' | 'E' | 'I' | 'O' | 'U' => '.',
            c if c.is_ascii() || is_cjk(&c.to_string()) => c,
            _ => '.',
        };
        if let Some(word) = own.max_by_key(|w| w.chars().count()) {
            let word: String = word.chars().map(forgiving).collect();
            if words.len() < 6 && !words.contains(&word) {
                words.push(word);
            }
        }
    }
    (!words.is_empty()).then(|| words.join("|"))
}

/// One statement whose result is everything the map has under the given identifiers or, without
/// them, with this name around the point.
fn osm_query(place: &PlaceInput) -> String {
    if let Some((kind, id)) = place.osm.as_deref().and_then(|o| o.split_once('/'))
        && matches!(kind, "node" | "way" | "relation")
        && !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
    {
        return format!("{kind}({id});");
    }
    if let Some(id) = place.wikidata.as_ref().filter(|id| is_qid(id)) {
        return format!("nwr[\"wikidata\"=\"{id}\"];");
    }
    let (Some(lat), Some(lon)) = (place.lat, place.lon) else {
        return "();".to_owned();
    };
    // What stands on the very point may go by another name on the map.
    let here = format!("nwr(around:{HERE_M},{lat},{lon})[\"wikidata\"][\"name\"];");
    let linked = "[~\"^(wikidata|website)$\"~\".\"]";
    let Some(word) = name_pattern(place) else {
        return format!("({here}nwr(around:{NEAR_M},{lat},{lon})[\"name\"]{linked};);");
    };
    let named = format!("[~\"^(name|alt_name|official_name|int_name)(:.*)?$\"~\"{word}\",i]");
    let kinds = place.kinds();
    let metres = (reach_km(&kinds, true) * 1000.0) as u32;
    let around = format!("nwr(around:{metres},{lat},{lon}){linked}{named};");
    if !kinds.contains("land") {
        return format!("({here}{around});");
    }
    // The shore of a lake or the limits of a park may be further than that from a point inside.
    format!("is_in({lat},{lon})->.a;({here}{around}wr(pivot.a)[\"wikidata\"]{named};);")
}

/// The items worth loading, those called most like the place first. The items themselves know more
/// names than what found them, so a partial match still counts.
fn closest<'a>(
    place: &PlaceInput,
    found: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Vec<String> {
    let own: Vec<_> = place.names().map(|n| distinctive(n)).collect();
    let mut best: BTreeMap<&str, usize> = BTreeMap::new();
    for (id, name) in found {
        let closeness = match place.score(name) {
            0 => {
                let words = distinctive(name);
                let shared = own.iter().map(|own| {
                    (own.intersection(&words).count() * 10)
                        .saturating_sub(own.symmetric_difference(&words).count())
                });
                shared.max().unwrap_or(0)
            }
            score => 100 * usize::from(score),
        };
        let known = best.entry(id).or_default();
        *known = closeness.max(*known);
    }
    let mut best: Vec<(&str, usize)> = best.into_iter().collect();
    best.sort_by_key(|(_, closeness)| std::cmp::Reverse(*closeness));
    let sure = best
        .iter()
        .filter(|(_, closeness)| *closeness >= 200)
        .count();
    best.truncate(if sure > 0 { sure.min(IDS) } else { CANDIDATES });
    best.into_iter().map(|(id, _)| id.to_owned()).collect()
}

fn known_ids(place: &PlaceInput, elements: &[OsmElement]) -> Vec<String> {
    if let Some(id) = place.wikidata.as_ref().filter(|id| is_qid(id)) {
        return vec![id.clone()];
    }
    let linked = elements.iter().filter_map(|e| {
        let id = e.tags.get("wikidata").filter(|id| is_qid(id))?;
        let name = if e.is(place) {
            vec![place.name.clone()]
        } else {
            e.names()
        };
        Some((id, name))
    });
    let linked: Vec<_> = linked.collect();
    let pairs = linked
        .iter()
        .flat_map(|(id, names)| names.iter().map(|n| (id.as_str(), n.as_str())));
    closest(place, pairs)
}

impl Identified {
    fn add(&mut self, e: &OsmElement) {
        for name in e.names() {
            if !self.names.contains(&name) {
                self.names.push(name);
            }
        }
        for key in ["addr:city", "addr:town", "addr:village"] {
            self.towns.extend(e.tags.get(key).cloned());
        }
        for key in ["addr:postcode", "phone", "contact:phone"] {
            self.contacts.extend(e.tags.get(key).cloned());
        }
        self.operators.extend(e.tags.get("operator").cloned());
        if let Some(url) = e.website() {
            self.websites.push((url.to_owned(), "openstreetmap"));
        }
        if self.hints.len() < 3 {
            self.hints.extend(e.hint());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            bounds: Some([40.0, 1.0, 40.0, 1.0]),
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
        let church_at = |lat| item(name, "church in Milan", lat);
        let library = "Biblioteca di Santa Maria delle Grazie";
        for (items, chosen, ambiguous) in [
            (vec![church_at(40.0)], Some("Q1"), false),
            // Too far away, or something that only borrows the name.
            (vec![church_at(40.01)], None, false),
            (vec![item(name, "station in Milan", 40.0)], None, false),
            (vec![item("Santa Maria", "church", 40.0)], None, false),
            (vec![item(library, "library in Italy", 40.0)], None, false),
            // A square of that very name may be the sight, though nothing says so.
            (vec![item(name, "square in Milan", 40.0)], Some("Q1"), false),
            (vec![item(name, "square in Milan", 40.005)], None, true),
            // Two that fit.
            (vec![church_at(40.0), church_at(40.001)], None, true),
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
            let place = PlaceInput {
                name: name.into(),
                ..PlaceInput::default()
            };
            assert_eq!(name_pattern(&place).as_deref(), word);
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
    fn a_name_a_point_and_a_website_of_somewhere_else_name_no_neighbour() {
        let mut park = item("Alder National Park", "national park", 40.03);
        let site = json!([{"mainsnak": {"datavalue": {"value": "https://alder.example/en"}}}]);
        park["claims"]["P856"] = site;
        let given = |name: &str, website: &str, lat| PlaceInput {
            name: name.into(),
            aliases: vec!["Alder National Park".into()],
            r#type: Some("park".into()),
            website: Some(website.into()),
            lat: Some(lat),
            lon: Some(1.0),
            ..PlaceInput::default()
        };
        let (rowan, theirs) = ("Rowan National Park", "https://www.rowan.example/");
        for (place, found) in [
            (given(rowan, theirs, 40.0), false),
            // Any of the three is enough.
            (given("Alder National Park", theirs, 40.0), true),
            (given(rowan, "http://www.alder.example", 40.0), true),
            (given(rowan, theirs, 40.029), true),
            (given(rowan, "", 40.0), true),
        ] {
            let got = settle(&place, std::slice::from_ref(&park), &[]);
            assert_eq!((got.identity.is_some(), got.ambiguous), (found, !found));
            assert_eq!(got.alternatives.len(), usize::from(!found));
        }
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
            assert_eq!(got.hints[0]["licence"], "ODbL");
        }
    }
}
