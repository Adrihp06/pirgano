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
use pirgano_fetch::place_text::{
    Shorter, distinctive, fold, is_cjk, is_neighbour, kinds, name_score, same_area,
    without_additions,
};
use reqwest::{Client, RequestBuilder};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};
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
/// How far the town of a place that no registry knows can be.
const TOWN_M: u32 = 3_000;
/// How far the addresses that tell its postal code are.
const ADDRESS_M: u32 = 1_000;
/// Items per question about where they stand.
const AREA_GROUP: usize = 60;
/// Administrative levels between a place and its country.
const AREAS: usize = 5;
/// Articles offered when none is in a language of the place, in English or in Spanish.
const OTHER_ARTICLES: usize = 3;
/// Editions that programs wrote for the most part, from databases that mix up places: those with
/// over 2,000 articles per active editor in December 2026, by
/// https://commons.wikimedia.org/wiki/Data:Wikipedia_statistics/data.tab
const BY_PROGRAMS: &str = "arz ce ceb lld min new shn tt war zh-min-nan";
/// Language codes whose Wikipedia goes by another one.
const EDITIONS: [(&str, &str); 6] = [
    ("nb", "no"),
    ("gsw", "als"),
    ("yue", "zh-yue"),
    ("nan", "zh-min-nan"),
    ("vro", "fiu-vro"),
    ("sgs", "bat-smg"),
];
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
    /// Its names without additions and the words of each, worked out once: every name of every
    /// candidate is compared with them.
    #[serde(skip)]
    short: OnceLock<Vec<(Shorter, BTreeSet<String>)>>,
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

    fn short_names(&self) -> &[(Shorter, BTreeSet<String>)] {
        self.short.get_or_init(|| {
            let short = self.names().filter_map(|name| without_additions(name));
            let with_words = short.map(|short| {
                let words = distinctive(&short.name);
                (short, words)
            });
            with_words.collect()
        })
    }

    fn shorter(&self) -> impl Iterator<Item = &Shorter> {
        self.short_names().iter().map(|(short, _)| short)
    }

    /// Whether a name found somewhere is a given one without what the catalogue adds to it, and
    /// everything added is one of the `areas` where that thing stands. "Rowan Abbey (Chapter
    /// House)" is not the abbey, and "Rowan Church (Lakeside)" is no church of another town.
    fn is_short_for(&self, found: &str, areas: &[String]) -> bool {
        self.shorter().any(|short| {
            let known = |added: &String| areas.iter().any(|area| same_area(added, area));
            name_score(&short.name, found) == 3 && short.added.iter().all(known)
        })
    }

    /// Whether a name found somewhere, without its own additions, has every word of a given one
    /// without them, and whether it has no more. "Rowan Castle (old)" is as good a "Rowan Castle"
    /// as any, "Rowan Castle Hill" may be, and "North Lodge, Rowan Castle" is not.
    fn shares_short_name(&self, found: &str) -> Option<bool> {
        if self.short_names().is_empty() {
            return None;
        }
        let cut = found.split([',', '(', '[']).next().unwrap_or(found);
        let words = distinctive(cut);
        let shorts = self.short_names().iter().map(|(_, short)| short);
        let shared = shorts.filter(|short| short.is_subset(&words));
        shared.map(|short| *short == words).max()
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

/// The place asked for by a shorter name is not what stands there, going by the kinds this says it
/// is. "Rowan Street (Lakeside)", asked as a museum, is no street and no stop of that name, though
/// all of them say "street". Whatever does not say what it is may be any of them.
fn is_of_another_kind(place: &PlaceInput, own: &BTreeSet<&'static str>) -> bool {
    let asked = place.r#type.as_deref().map(kinds).unwrap_or_default();
    let vague = asked.iter().all(|kind| matches!(*kind, "ruins" | "other"));
    let beside =
        |kind: &&str| matches!(*kind, "transport" | "lodging" | "food" | "town" | "street");
    !vague && own.is_disjoint(&asked) && (own.is_empty() || own.iter().any(beside))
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
    /// The addresses of `articles` by language.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub wikipedia: BTreeMap<String, String>,
    /// Its articles, unread, those in the languages of the place first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub articles: Vec<Article>,
    /// When nobody wrote about it, what programs did, from databases that mix up places.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub automatic_articles: Vec<Article>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Article {
    pub language: String,
    pub url: String,
    /// In a language of the place.
    pub local: bool,
}

/// A registry that was asked for a place.
#[derive(Debug, Clone, Serialize)]
pub struct Asked {
    pub source: &'static str,
    pub at: String,
    pub answered: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Identified {
    pub identity: Option<Identity>,
    /// Several places fit, or the given data contradict each other.
    pub ambiguous: bool,
    pub alternatives: Vec<Identity>,
    pub names: Vec<String>,
    pub towns: Vec<String>,
    /// The towns at the point and the postal codes around it, by the map. A town may be called
    /// like any word, so its name says where a page is about only in an address.
    pub around: Vec<String>,
    pub codes: Vec<String>,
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
    /// What is spoken there, the languages of the region before those of the country.
    pub languages: Vec<String>,
    pub asked: Vec<Asked>,
    item: Option<String>,
}

const NAMES: [&str; 5] = ["name", "alt_name", "official_name", "int_name", "loc_name"];

/// `name` and `name:de`, but not `name:prefix`, which says "Town", nor `name:etymology`.
fn is_name(key: &str) -> bool {
    let (key, language) = key.split_once(':').unwrap_or((key, "en"));
    let code = language.split(['-', '_']).next().unwrap_or("");
    NAMES.contains(&key)
        && !language.contains(':')
        && matches!(code.len(), 2 | 3)
        && code.bytes().all(|b| b.is_ascii_lowercase())
}

/// What the map calls the places where people sleep.
const LODGING: [&str; 8] = [
    "hotel",
    "hostel",
    "motel",
    "guest_house",
    "apartment",
    "chalet",
    "camp_site",
    "caravan_site",
];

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
            .filter(|(k, _)| is_name(k))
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
                // No ruins in a camp site, and no monument in a guest house.
                "tourism" if LODGING.contains(&value.as_str()) => {
                    out.insert("lodging");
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

    /// Where it says it stands.
    fn areas(&self) -> Vec<String> {
        const PARTS: [&str; 10] = [
            "city",
            "town",
            "village",
            "hamlet",
            "suburb",
            "municipality",
            "district",
            "province",
            "state",
            "county",
        ];
        let known = PARTS.iter().map(|part| format!("addr:{part}"));
        known
            .filter_map(|key| self.tags.get(&key).cloned())
            .collect()
    }

    /// A part of a town and not the town itself.
    fn is_quarter(&self) -> bool {
        let place = self.tags.get("place").map(String::as_str);
        matches!(place, Some("neighbourhood" | "quarter"))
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
    /// The names agree only without what the catalogue adds to them.
    short: bool,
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
    /// The names of the areas where an item stands, among those a catalogue added to its name.
    areas: Mutex<HashMap<String, Vec<String>>>,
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

fn article(entity: &Value, language: &str) -> Option<String> {
    let title =
        entity["sitelinks"][format!("{}wiki", language.replace('-', "_"))]["title"].as_str()?;
    let mut url = url::Url::parse(&format!("https://{language}.wikipedia.org/")).ok()?;
    let mut path = url.path_segments_mut().ok()?;
    path.push("wiki").push(&title.replace(' ', "_"));
    drop(path);
    Some(url.into())
}

/// Its Wikipedia articles: in the languages of the place, in English and Spanish, and in the others
/// of its country. Without any of those, whatever people wrote about it in other languages.
fn articles(entity: &Value, local: &[String], country: &BTreeSet<String>) -> Vec<Article> {
    let mut out: Vec<Article> = Vec::new();
    let mut add = |language: &str, local| {
        let edition = EDITIONS.iter().find(|(code, _)| *code == language);
        let language = edition.map_or(language, |(_, edition)| edition);
        if out.iter().any(|a| a.language == language) {
            return;
        }
        out.extend(article(entity, language).map(|url| Article {
            language: language.to_owned(),
            url,
            local,
        }));
    };
    local.iter().for_each(|language| add(language, true));
    ["en", "es"]
        .iter()
        .for_each(|language| add(language, false));
    country.iter().for_each(|language| add(language, false));
    if out.is_empty() {
        out = editions(entity, false);
    }
    out
}

/// A few of its articles in any language, by people or by programs.
fn editions(entity: &Value, by_programs: bool) -> Vec<Article> {
    let sites = entity["sitelinks"].as_object().into_iter().flatten();
    let editions = sites
        .filter_map(|(site, _)| site.strip_suffix("wiki"))
        .map(|code| code.replace('_', "-"))
        // `commonswiki` and `specieswiki` are no languages, and `simple` is English.
        .filter(|code| !matches!(code.as_str(), "commons" | "species" | "simple" | "meta"))
        .filter(|code| BY_PROGRAMS.split(' ').any(|own| own == code) == by_programs);
    let mut editions: Vec<String> = editions.collect();
    // The more widely read ones have two letters.
    editions.sort_by_key(|code| (code.len(), code.clone()));
    let articles = editions.iter().filter_map(|language| {
        Some(Article {
            language: language.clone(),
            url: article(entity, language)?,
            local: false,
        })
    });
    articles.take(OTHER_ARTICLES).collect()
}

/// The areas of a place that have a language, as steps up from it.
#[derive(Debug, Clone, Default)]
struct Spoken {
    /// Where it is official. Without any, it is a minority's.
    official: BTreeSet<usize>,
    /// Which have a name in it.
    named: BTreeSet<usize>,
    /// One of those names is in the area's own language. Official ones are in any: Bavaria has one
    /// in English.
    native: bool,
}

/// What is spoken at a place, out of the languages of the areas it belongs to and of its country,
/// the most local first: those of the nearest area, and of these the ones it has a name in and
/// the ones that are not of the whole country.
/// The region decides alone when it shares a language with the country: in a French-speaking canton
/// German is not local.
fn spoken(region: &BTreeMap<String, Spoken>, country: &BTreeSet<String>) -> Vec<String> {
    let mut own: Vec<(&String, &Spoken)> = region.iter().collect();
    own.retain(|(code, known)| {
        known.native || !known.official.is_empty() || country.contains(*code)
    });
    own.sort_by_key(|(code, known)| {
        let national = country.contains(*code);
        let minority = known.official.is_empty() && !national;
        // Every village has a name in the language of the country, whatever is spoken in it.
        let named = known.named.iter().filter(|_| !national);
        let nearest = named.chain(&known.official).min().copied();
        let nearest = nearest.unwrap_or(AREAS + 1);
        let named = known.named.contains(&nearest);
        // Without a name of the area in it, the language of the country is the likelier one.
        (minority, nearest, !named, national == named, *code)
    });
    let mut out: Vec<String> = own.into_iter().map(|(code, _)| code.clone()).collect();
    if !out.iter().any(|code| country.contains(code)) {
        out.extend(country.iter().cloned());
    }
    out
}

/// `de` for `de-ch`: there is one Wikipedia, and one version of a site, for all of them.
fn language_code(code: &str) -> String {
    code.split('-').next().unwrap_or(code).to_lowercase()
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

/// Whether the item says it is a parish and no church: in some regions that is a part of a
/// municipality, called like its church.
fn is_parish(entity: &Value, classes: &[String]) -> bool {
    let about = entity["descriptions"]["en"]["value"].as_str();
    let texts = about.into_iter().chain(classes.iter().map(String::as_str));
    let words: BTreeSet<String> = texts
        .flat_map(|text| fold(text).split(' ').map(str::to_owned).collect::<Vec<_>>())
        .collect();
    let is_word = |w: &&String| matches!(w.as_str(), "parish" | "parishes" | "parroquia");
    let church = |w: &String| kinds(w).contains("worship");
    words.iter().any(|w| is_word(&w)) && !words.iter().filter(|w| !is_word(w)).any(church)
}

/// Whether the item says it is a part of a town, such as a neighbourhood.
fn is_quarter(classes: &[String]) -> bool {
    classes.iter().any(|class| {
        let class = fold(class);
        let mut words = class.split(' ');
        words.any(|w| matches!(w, "neighborhood" | "neighbourhood" | "quarter"))
    })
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
            _ if self.short => "same name without its additions".to_owned(),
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
            ..Identity::default()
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
            areas: Mutex::default(),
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

    /// What kinds of place an item says it is, and the names of its classes.
    fn kinds_of(&self, entity: &Value) -> (BTreeSet<&'static str>, Vec<String>) {
        let mut found = described_kinds(entity);
        let mut classes = Vec::new();
        for class in claim_ids(entity, "P31") {
            classes.extend(self.names_of(&[class]).into_iter().next());
        }
        found.extend(classes.iter().flat_map(|n| main_kinds(n, "en")));
        (found, classes)
    }

    /// Whether another item on the spot could go by the shorter name too: the old church and the
    /// new one. What was cut may be what told them apart.
    fn has_namesake(
        &self,
        place: &PlaceInput,
        chosen: Option<&String>,
        ids: &[String],
        entities: &HashMap<String, Value>,
        osm: &[OsmElement],
    ) -> bool {
        let wanted = place.kinds();
        // On the map with a name of its own, as "Rowan Church (new)", and not the chosen one, which
        // the map may call "Basilica of Rowan".
        let chosen_names = chosen.and_then(|id| entities.get(id)).map(entity_names);
        let chosen_names = chosen_names.unwrap_or_default();
        let is_chosen = |e: &OsmElement| {
            let linked = chosen.is_some() && e.tags.get("wikidata") == chosen;
            linked || {
                let names = e.names();
                let mut known = chosen_names.iter();
                let short = |n: &String| {
                    let mut shorts = place.shorter();
                    shorts.any(|short| name_score(&short.name, n) == 3)
                };
                names.iter().any(short) || known.any(|a| names.iter().any(|b| name_score(a, b) > 0))
            }
        };
        let named_more = |n: &String| match place.shares_short_name(n) {
            Some(true) => without_additions(n).is_some_and(|short| !short.added.is_empty()),
            other => other.is_some(),
        };
        let mapped = osm.iter().any(|e| {
            let near = place.point().and_then(|p| e.km_from(&p));
            near.is_some_and(|km| km <= HERE_KM)
                && !e.kinds().is_disjoint(&wanted)
                && e.names().iter().any(named_more)
                && !is_chosen(e)
        });
        if mapped {
            return true;
        }
        // "Historic site" may be anything.
        let vague = wanted.iter().all(|kind| matches!(*kind, "ruins" | "other"));
        let others = ids.iter().filter(|id| Some(*id) != chosen);
        others.filter_map(|id| entities.get(id)).any(|entity| {
            let at = extract_p625(entity).zip(place.point());
            let here = at.is_some_and(|((lat, lon), p)| p.distance_km(lat, lon) <= HERE_KM);
            // Registers of monuments turn names round in the aliases: "Rowan Castle, North Lodge".
            let labels = entity["labels"].as_object().into_iter().flatten();
            let names = labels.filter_map(|(_, v)| v["value"].as_str());
            let shared = names.filter_map(|n| place.shares_short_name(n));
            let Some(same) = shared.max().filter(|_| here) else {
                return false;
            };
            let kinds = self.kinds_of(entity).0;
            let of_the_kind = !kinds.is_disjoint(&wanted);
            !names_a_thing_instead(entity)
                && (of_the_kind && !vague || same && (vague || kinds.is_empty() || of_the_kind))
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
        let areas = self.areas.lock().unwrap();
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
            let at = extract_p625(entity);
            let own_point = at.zip(point).map(|((lat, lon), p)| p.distance_km(lat, lon));
            let mapped = own.iter().filter_map(|e| e.km_from(&point?));
            let distance = mapped.chain(own_point).min_by(f64::total_cmp);
            let here = distance.is_some_and(|km| km <= HERE_KM);
            let score = names.iter().map(|n| place.score(n)).max();
            let score = score.unwrap_or(0);
            let (mut found, classes) = self.kinds_of(entity);
            // "Library of the monastery" shares its words, and says what it is.
            let fits_item = !found.is_disjoint(&wanted);
            let another = !found.is_empty() && !fits_item;
            found.extend(own.iter().flat_map(|e| e.kinds()));
            // "Historic site" and "family attraction" may be anything.
            let vague = wanted.iter().all(|kind| matches!(*kind, "ruins" | "other"));
            // "Rowan Castle and Gardens (Lakeside)" is Rowan Castle when it stands right there. Only
            // what the whole name does not find is looked for by the shorter one.
            let areas = areas.get(id).map_or(&[][..], Vec::as_slice);
            let short = here && score < 3 && names.iter().any(|n| place.is_short_for(n, areas));
            let own_kinds = found;
            for (score, short) in [(score, false), (3, true)]
                .into_iter()
                .take(1 + usize::from(short))
            {
                let parish = !wanted.contains("town") && is_parish(entity, &classes);
                if short && (parish || is_of_another_kind(place, &own_kinds)) {
                    break;
                }
                let mut found = own_kinds.clone();
                // Whatever else a town is, it is not the ruin or the church that bears its name, unless
                // its item says so.
                // A walled quarter or an old housing estate may be the sight itself, if it goes by that
                // very name on that very point and the kind asked for does not say otherwise.
                let quarter = score == 3
                    && here
                    && vague
                    && (is_quarter(&classes) || own.iter().any(|e| e.is_quarter()));
                let town = !quarter
                    && !own.is_empty()
                    && own.iter().all(|e| e.is_town())
                    && !wanted.contains("town")
                    && !fits_item;
                // A square may be the sight itself. The station and the hotel by it never are.
                let neighbour = is_neighbour(&found, &wanted);
                let square = score == 3 && found.iter().all(|k| matches!(*k, "street" | "other"));
                let unknown = found.is_empty() && own.is_empty();
                found.extend(
                    names
                        .iter()
                        .filter(|n| place.score(n) == score)
                        .flat_map(|n| kinds(n)),
                );
                let fits_kind = !found.is_disjoint(&wanted);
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
                        || own_point.is_none_or(|km| {
                            km <= reach.max(ELSEWHERE_KM) || at.is_some_and(within)
                        }));
                // The same words under another kind may be the town, or the museum by the castle.
                let sure = score == 3
                    || score == 2 && !another && kinds(&place.name).is_subset(&found) && fits_kind;
                if given || sure && !town && close && (!neighbour || square || quarter) {
                    out.push(Candidate {
                        qid: Some(id.clone()),
                        score: score + u8::from(score == 3 && !short && is_label(entity, place)),
                        short,
                        fits_kind,
                        doubtful: !given && (neighbour || !fits_kind && (unknown || !vague)),
                        distance,
                        entity: Some(entity),
                        osm: own.clone(),
                    });
                    break;
                }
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
            if !self.cfg.overpass_url.is_empty() {
                out.ask("openstreetmap", found.is_ok());
            }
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
        let areas = self.areas_of(places, &ids, &entities).await;
        for (i, place) in places.iter().enumerate() {
            if let Err(e) = &wikidata {
                out[i].unavailable.push(e.to_string());
            }
            let known = &mut out[i];
            if place.point().is_some() || place.wikidata.is_some() {
                known.ask("wikidata", wikidata.is_ok());
            }
            if let Err(e) = &areas
                && place.shorter().next().is_some()
                && wikidata.is_ok()
            {
                known.ask("wikidata", false);
                known.unavailable.push(e.to_string());
            }
            self.settle(place, &ids[i], &entities, &osm[i], &mut out[i]);
        }
        // 5. What is spoken there, and what the place belongs to when no registry knows it.
        self.locate(places, &mut out).await;
        self.languages(&entities, &mut out).await;
        tracing::info!(places = places.len(), searched = open.len(), items = entities.len(), elapsed = ?start.elapsed(), "identified");
        out
    }

    /// The towns and postal codes around the places without an item, by the map: they say where a
    /// page has to be about, and what is spoken there.
    async fn locate(&self, places: &[PlaceInput], out: &mut [Identified]) {
        let open: Vec<usize> = (0..places.len())
            .filter(|i| {
                let out = &out[*i];
                let wanted = out.identity.is_some() || places[*i].website.is_some();
                let unknown = out.item.is_none() && !out.ambiguous && out.unavailable.is_empty();
                unknown && wanted && places[*i].point().is_some()
            })
            .collect();
        let queries = open.iter().filter_map(|i| town_query(&places[*i]));
        let queries: Vec<String> = queries.collect();
        for (i, found) in open.into_iter().zip(self.overpass(&queries).await) {
            let out = &mut out[i];
            match found {
                Ok(found) => {
                    let (towns, addresses): (Vec<_>, Vec<_>) =
                        found.into_iter().partition(OsmElement::is_town);
                    out.item = towns.iter().find_map(|e| {
                        let id = e.tags.get("wikidata").filter(|id| is_qid(id));
                        id.filter(|_| e.tags.contains_key("admin_level")).cloned()
                    });
                    for name in towns.iter().flat_map(OsmElement::names) {
                        // "Elm and Birch" are two villages, and a page may say one of them.
                        let halves = [" and ", " y ", " e ", " et ", " und "];
                        let halves = halves.iter().find_map(|and| name.split_once(and));
                        let halves = halves.into_iter().flat_map(|(a, b)| [a, b]);
                        out.around.extend(halves.map(str::to_owned));
                        out.around.push(name);
                    }
                    for e in towns.iter().chain(&addresses) {
                        for key in ["addr:city", "addr:town", "addr:village"] {
                            out.around.extend(e.tags.get(key).cloned());
                        }
                        for key in ["addr:postcode", "postal_code"] {
                            let codes = e
                                .tags
                                .get(key)
                                .into_iter()
                                .flat_map(|v| v.split([';', ',']));
                            out.codes.extend(codes.map(|code| code.trim().to_owned()));
                        }
                    }
                    for list in [&mut out.around, &mut out.codes] {
                        list.sort();
                        list.dedup();
                    }
                }
                Err(e) => {
                    out.ask("openstreetmap", false);
                    out.unavailable.push(e);
                }
            }
        }
    }

    /// The languages of each place, by the areas its item is in, and its articles in that order.
    async fn languages(&self, entities: &HashMap<String, Value>, out: &mut [Identified]) {
        let items: BTreeSet<&String> = out.iter().filter_map(|o| o.item.as_ref()).collect();
        // The name of a castle says nothing of the languages of the area. The one of a town does,
        // and towns have a population.
        let named = out
            .iter()
            .filter_map(|o| o.identity.as_ref()?.wikidata.clone());
        let people = |id: &String| {
            entities
                .get(id)
                .is_some_and(|e| !claims(e, "P1082").is_empty())
        };
        let places: BTreeSet<String> = named.filter(|id| !people(id)).collect();
        let items: Vec<String> = items.into_iter().map(|id| format!("wd:{id}")).collect();
        type Languages = (BTreeMap<String, Spoken>, BTreeSet<String>);
        let mut found: HashMap<String, Languages> = HashMap::new();
        let mut failed = None;
        if !items.is_empty() {
            // The steps up from a village to its region. As many as there are, the query service
            // runs out of time; so it does if it chooses the order. A town says its own languages.
            let steps = (1..=AREAS).map(|n| {
                let path = "/wdt:P131".repeat(n - 1);
                format!(
                    " UNION {{?i p:P131 ?m. ?m a wikibase:BestRank; ps:P131{path} ?a. \
                     FILTER NOT EXISTS {{?m pq:P582 []}} BIND({n} AS ?s)}}"
                )
            });
            // What an area is called in its own languages, and officially.
            let names = [("P1705", 1), ("P1448", 2)].map(|(p, how)| {
                format!(
                    " UNION {{?a p:{p} ?x. ?x a wikibase:BestRank; ps:{p} ?t. \
                     FILTER NOT EXISTS {{?x pq:P582 []}} BIND(LANG(?t) AS ?n) \
                     BIND({how} AS ?named)}}"
                )
            });
            let official = "?a p:P37 ?o. ?o a wikibase:BestRank; ps:P37 ?l. \
                            FILTER NOT EXISTS {?o pq:P582 []} ?l wdt:P424 ?n";
            // Provinces that no longer exist, or no longer hold the place, spoke other languages, and so
            // did countries.
            let query = format!(
                "SELECT DISTINCT ?i ?s ?n ?main ?named {{hint:Query hint:optimizer \"None\". \
                 VALUES ?i {{{}}} {{?i p:P17 ?c. ?c a wikibase:BestRank; ps:P17 ?a. \
                 FILTER NOT EXISTS {{?c pq:P582 []}} BIND(1 AS ?main) \
                 {official}}} UNION \
                 {{{{{{?i wdt:P131? ?a FILTER(?i = ?a) BIND(0 AS ?s)}}{}}} \
                 FILTER NOT EXISTS {{?i wdt:P17 ?a}} FILTER NOT EXISTS {{?a wdt:P576 []}} \
                 {{{official}}}{}}}}}",
                items.join(" "),
                steps.collect::<String>(),
                names.concat()
            );
            match self.sparql(&query).await {
                Ok(rows) => {
                    for row in &rows {
                        if let (Some(id), Some(code)) =
                            (item_id(&row["i"]), row["n"]["value"].as_str())
                        {
                            let code = language_code(code);
                            // Several, unknown, none.
                            if matches!(code.as_str(), "" | "mul" | "und" | "mis" | "zxx") {
                                continue;
                            }
                            let (region, country) = found.entry(id.to_owned()).or_default();
                            if !row["main"].is_null() {
                                country.insert(code);
                                continue;
                            }
                            let step = row["s"]["value"].as_str().and_then(|s| s.parse().ok());
                            let (step, named) = (step.unwrap_or(0), !row["named"].is_null());
                            if step == 0 && named && places.contains(id) {
                                continue;
                            }
                            let known = region.entry(code).or_default();
                            known.native |= row["named"]["value"] == "1";
                            let steps = if named {
                                &mut known.named
                            } else {
                                &mut known.official
                            };
                            steps.insert(step);
                        }
                    }
                }
                Err(e) => failed = Some(e.to_string()),
            }
        }
        for out in out {
            let Some(item) = out.item.take() else {
                continue;
            };
            if let Some(e) = &failed {
                out.ask("wikidata", false);
                out.unavailable.push(e.clone());
            }
            let (region, country) = found.get(&item).cloned().unwrap_or_default();
            out.languages = spoken(&region, &country);
            let entity = entities.get(&item);
            if let Some(identity) = &mut out.identity
                && let Some(entity) = entity.filter(|_| identity.wikidata.as_ref() == Some(&item))
            {
                identity.articles = articles(entity, &out.languages, &country);
                if identity.articles.is_empty() {
                    identity.automatic_articles = editions(entity, true);
                }
                let addresses = identity.articles.iter();
                identity.wikipedia = addresses
                    .map(|a| (a.language.clone(), a.url.clone()))
                    .collect();
            }
        }
    }

    /// Where the items stand that go by a name without what the catalogue added to it: the areas
    /// up to the country, among those the catalogue names.
    async fn areas_of(
        &self,
        places: &[PlaceInput],
        ids: &[Vec<String>],
        entities: &HashMap<String, Value>,
    ) -> Result<()> {
        let mut parts = Vec::new();
        for (place, ids) in places.iter().zip(ids) {
            for short in place.shorter().filter(|short| !short.added.is_empty()) {
                let called = |id: &&String| {
                    let names = entities.get(*id).map(entity_names).unwrap_or_default();
                    names.iter().any(|n| name_score(&short.name, n) == 3)
                };
                let added = short.added.iter().map(|added| {
                    let words = added.split(|c: char| !c.is_alphanumeric());
                    let longest = words.max_by_key(|w| w.chars().count());
                    longest.unwrap_or("").chars().map(forgiving).collect()
                });
                let mut added: Vec<String> = added.collect();
                added.retain(|word| !word.is_empty());
                for id in ids.iter().filter(called) {
                    parts.push(format!("(wd:{id} \"{}\")", added.join("|")));
                }
            }
        }
        parts.sort();
        parts.dedup();
        for group in parts.chunks(AREA_GROUP) {
            let steps = (1..=AREAS).map(|n| {
                let path = ["wdt:P131"].repeat(n).join("/");
                format!("{{?i {path} ?a}}")
            });
            let query = format!(
                "SELECT DISTINCT ?i (STR(?name) AS ?n) {{hint:Query hint:optimizer \"None\". \
                 VALUES (?i ?w) {{{}}} {{{} UNION {{?i wdt:P276|wdt:P17 ?a}}}} \
                 ?a rdfs:label|skos:altLabel ?name. FILTER(REGEX(STR(?name),?w,\"i\"))}}",
                group.join(" "),
                steps.collect::<Vec<_>>().join(" UNION ")
            );
            let rows = self.sparql(&query).await?;
            let mut known = self.areas.lock().unwrap();
            for row in &rows {
                if let (Some(id), Some(name)) = (item_id(&row["i"]), row["n"]["value"].as_str()) {
                    known
                        .entry(id.to_owned())
                        .or_default()
                        .push(name.to_owned());
                }
            }
        }
        Ok(())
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
            // The shorter name needs them as much as the whole one: the stop by the church is
            // called like the church.
            let named = entity_names(entity)
                .iter()
                .any(|n| place.score(n) > 0 || place.shares_short_name(n).is_some());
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
             {{?i rdfs:label ?n BIND(1 AS ?main)}} UNION {{?i skos:altLabel|wdt:P297 ?n}}}}",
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
            if let Some(names) = known.get_mut(id) {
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
        if candidates.iter().any(|c| !c.short && !c.doubtful) {
            candidates.retain(|c| !c.short);
        }
        // Something mapped under this very name that has no item. Only the name and the point tie
        // them, so ask for the kind too: a bicycle stand is named after the church beside it.
        let short = |e: &OsmElement| {
            let at = place.point().and_then(|p| e.km_from(&p));
            let areas = e.areas();
            at.is_some_and(|km| km <= HERE_KM)
                && !is_of_another_kind(place, &e.kinds())
                && e.names().iter().any(|n| place.is_short_for(n, &areas))
        };
        let known = |e: &&OsmElement| {
            let same = e.names().iter().any(|n| place.score(n) == 3);
            let of_the_kind = !e.kinds().is_disjoint(&place.kinds());
            !e.tags.contains_key("wikidata")
                && (e.is(place) || same && (e.is_sight() || of_the_kind) || of_the_kind && short(e))
        };
        let loose: Vec<&OsmElement> = osm.iter().filter(known).collect();
        let only_short =
            |e: &OsmElement| e.names().iter().all(|n| place.score(n) == 0) && !e.is(place);
        // Two churches that go by the shorter name are two churches.
        let twins = loose.len() > 1 && loose.iter().all(|e| only_short(e));
        if candidates.is_empty() && !loose.is_empty() && !twins {
            candidates.push(Candidate {
                qid: None,
                score: 3,
                short: only_short(loose[0]),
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
            (!doubtful(c) || alone(c) && !c.short)
                && !c.is_next_door(place)
                && !(c.short && self.has_namesake(place, c.qid.as_ref(), ids, entities, osm))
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
        let identity = best.identity();
        if let Some(entity) = best.entity {
            out.item = best.qid.clone();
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

/// Any letter where an accent may be missing.
fn forgiving(c: char) -> char {
    match c {
        'a' | 'e' | 'i' | 'o' | 'u' | 'A' | 'E' | 'I' | 'O' | 'U' => '.',
        c if c.is_ascii() || is_cjk(&c.to_string()) => c,
        _ => '.',
    }
}

/// The longest word of its own in each name, as a pattern that forgives accents.
fn name_pattern(place: &PlaceInput) -> Option<String> {
    let mut words: Vec<String> = Vec::new();
    // The longest word may be of the town in brackets, which no registry has in the name.
    let short = place.shorter().map(|short| short.name.clone());
    let names: Vec<String> = place.names().cloned().chain(short).collect();
    for name in &names {
        let own = distinctive(name);
        let all = name.split(|c: char| !c.is_alphanumeric());
        let own = all.filter(|w| own.contains(&fold(w)) && (w.chars().count() > 2 || is_cjk(w)));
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

/// The municipality that holds the point, the towns and villages around it, and some addresses.
fn town_query(place: &PlaceInput) -> Option<String> {
    let (lat, lon) = (place.lat?, place.lon?);
    Some(format!(
        "is_in({lat},{lon})->.a;(rel(pivot.a)[\"boundary\"=\"administrative\"]\
         [\"admin_level\"~\"^[78]$\"][\"name\"];\
         node(around:{TOWN_M},{lat},{lon})[\"place\"~\"^(city|town|village)$\"][\"name\"];);\
         out tags bb;nwr(around:{ADDRESS_M},{lat},{lon})[\"addr:postcode\"];out tags bb 40;();"
    ))
}

/// The items worth loading, those called most like the place first. The items themselves know more
/// names than what found them, so a partial match still counts.
fn closest<'a>(
    place: &PlaceInput,
    found: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Vec<String> {
    let own: Vec<_> = place.names().map(|n| distinctive(n)).collect();
    let mut best: BTreeMap<&str, usize> = BTreeMap::new();
    // Whatever could be meant by the shorter name has to be weighed.
    let mut namesakes = BTreeSet::new();
    for (id, name) in found {
        if place.shares_short_name(name).is_some() {
            namesakes.insert(id);
        }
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
    for (id, _) in &best {
        namesakes.remove(id);
    }
    let best = best.into_iter().map(|(id, _)| id);
    best.chain(namesakes).take(IDS).map(str::to_owned).collect()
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
    /// One answer per registry: a failure is not undone by a question that went well.
    fn ask(&mut self, source: &'static str, answered: bool) {
        let at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        match self.asked.iter_mut().find(|a| a.source == source) {
            Some(known) => known.answered &= answered,
            None => self.asked.push(Asked {
                source,
                at,
                answered,
            }),
        }
    }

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
        // Every item of these tests stands there.
        let areas = ["Lakeside", "Hillshire"].map(str::to_owned).to_vec();
        *identifier.areas.lock().unwrap() =
            ids.iter().map(|id| (id.clone(), areas.clone())).collect();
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
    fn a_gate_or_a_quarter_is_the_sight_when_it_stands_right_there() {
        let asked = |kind: &str| PlaceInput {
            name: "Rowan Gate".into(),
            r#type: Some(kind.into()),
            ..church()
        };
        let site = "attraction.historic_site";
        for (kind, description, lat, found) in [
            (site, "city gate in Lakeside", 40.0, true),
            (site, "neighbourhood of Lakeside", 40.0, true),
            (site, "neighbourhood of Lakeside", 40.004, false),
            (site, "village in Spain", 40.0, false),
            // The church of the quarter is not the quarter.
            ("church", "neighbourhood of Lakeside", 40.0, false),
            ("church", "city gate in Lakeside", 40.004, false),
        ] {
            let mut item = item("Rowan Gate", description, lat);
            let class = json!([{"mainsnak": {"datavalue": {"value": {"id": "Q9"}}}}]);
            item["claims"]["P31"] = class;
            let identifier = PlaceIdentifier::new(PlacesBatchConfig::default(), "").unwrap();
            let class = description.split(" of ").next().unwrap().to_owned();
            let known = &identifier.labels;
            known.lock().unwrap().insert("Q9".into(), vec![class]);
            let entities = HashMap::from([("Q1".to_owned(), item)]);
            let mut out = Identified::default();
            identifier.settle(&asked(kind), &["Q1".into()], &entities, &[], &mut out);
            assert_eq!(
                out.identity.is_some(),
                found,
                "{kind}: {description}, {lat}"
            );
        }
    }

    #[test]
    fn what_a_catalogue_adds_to_a_name_is_forgiven_only_on_the_spot() {
        for (name, lat, found) in [
            ("Rowan Castle and Gardens", 40.0, true),
            ("Rowan Castle (Lakeside, Hillshire)", 40.001, true),
            ("Rowan Castle, Lakeside", 40.0, true),
            ("Rowan Castle (Lakeside)", 40.004, false),
            ("Rowan Castle (Province of Hillshire)", 40.0, true),
            ("Rowan Castle (metro station)", 40.0, false),
            // What was cut is a part of it, another town or what tells it from another one.
            ("Rowan Castle, Silver Collection", 40.0, false),
            ("Rowan Castle (Otherside)", 40.0, false),
            ("Rowan Castle (Lakeside, new)", 40.0, false),
            ("Rowan Castle and Hotel", 40.0, false),
            ("Rowan and Birch Castle", 40.0, false),
            ("Rowan Castle Lakeside", 40.0, false),
        ] {
            let place = PlaceInput {
                name: name.into(),
                r#type: Some("castle".into()),
                ..church()
            };
            let item = item("Rowan Castle", "castle in Lakeside", lat);
            let got = settle(&place, std::slice::from_ref(&item), &[]);
            assert_eq!(got.identity.is_some(), found, "{name}, {lat}");
            let twin = settle(&place, &[item.clone(), item], &[]);
            assert!(twin.identity.is_none(), "two of them: {name}");
        }
        // The old one and the new one, a few steps away.
        let place = PlaceInput {
            name: "Rowan Church (Lakeside)".into(),
            ..church()
        };
        let one = item("Rowan Church", "church in Lakeside", 40.0);
        assert!(
            settle(&place, std::slice::from_ref(&one), &[])
                .identity
                .is_some()
        );
        for (other, about, found) in [
            ("Rowan Church (old)", "church in Lakeside", false),
            ("Basilica of Rowan Hill", "church in Lakeside", false),
            ("North Hall, Rowan Church", "church hall in Lakeside", true),
            ("Rowan Church Station", "metro station in Lakeside", true),
            ("Birch Church", "church in Lakeside", true),
        ] {
            let got = settle(&place, &[one.clone(), item(other, about, 40.001)], &[]);
            assert_eq!(got.identity.is_some(), found, "{other}");
        }
        for (about, found) in [
            ("parish (parroquia) in Lakeside, Hillshire", false),
            ("parish church in Lakeside", true),
        ] {
            let got = settle(&place, &[item("Rowan Church", about, 40.0)], &[]);
            assert_eq!(got.identity.is_some(), found, "{about}");
        }
        // The stop by the church has its name, and only its class says what it is.
        let mut stop = item("Rowan Church", "", 40.0);
        stop["claims"]["P31"] = json!([{"mainsnak": {"datavalue": {"value": {"id": "Q9"}}}}]);
        for (class, found) in [("tram stop", false), ("church building", true)] {
            let identifier = PlaceIdentifier::new(PlacesBatchConfig::default(), "").unwrap();
            let known = |id: &str, name: &str| HashMap::from([(id.into(), vec![name.into()])]);
            *identifier.labels.lock().unwrap() = known("Q9", class);
            *identifier.areas.lock().unwrap() = known("Q1", "Lakeside");
            let entities = HashMap::from([("Q1".to_owned(), stop.clone())]);
            let mut out = Identified::default();
            identifier.settle(&place, &["Q1".into()], &entities, &[], &mut out);
            assert_eq!(out.identity.is_some(), found, "{class}");
        }
        // Nor is a stop or a street with a kind in its name the museum asked for.
        for (kind, class, found) in [
            ("museum", "bus stop", false),
            ("museum", "street", false),
            ("museum", "", false),
            ("museum", "museum", true),
            ("street", "street", true),
        ] {
            let place = PlaceInput {
                name: "Rowan Street (Lakeside)".into(),
                r#type: Some(kind.into()),
                ..church()
            };
            let got = settle(&place, &[item("Rowan Street", class, 40.0)], &[]);
            assert_eq!(got.identity.is_some(), found, "{kind}: {class}");
        }
        // Only on the map.
        let on_map =
            |name: &str, town: &str| mapped(name, &[("building", "church"), ("addr:city", town)]);
        let here = || on_map("Rowan Church", "Lakeside");
        for (elements, found) in [
            (vec![here()], true),
            (vec![on_map("Rowan Church", "Otherside")], false),
            (
                vec![mapped("Rowan Church", &[("building", "church")])],
                false,
            ),
            (vec![here(), here()], false),
            (vec![here(), on_map("Birch Church", "Lakeside")], true),
            (
                vec![here(), on_map("Rowan Church (new)", "Lakeside")],
                false,
            ),
        ] {
            let got = settle(&place, &[], &elements);
            assert_eq!(got.identity.is_some(), found);
        }
        let near = [("Q1", "Rowan Church"), ("Q2", "Rowan Church (old)")];
        assert_eq!(closest(&place, near).len(), 2);
    }

    #[test]
    fn the_languages_of_the_region_go_before_those_of_the_country() {
        // Code, steps up to the areas where it is official, and to those with a name in it.
        type Known<'a> = (&'a str, &'a [usize], &'a [usize]);
        let cases: [(&[Known<'_>], &str, &str); 10] = [
            (&[], "it", "it"),
            (&[("ca", &[3], &[3]), ("es", &[3], &[1])], "es", "ca es"),
            (&[("gd", &[1], &[])], "en", "gd en"),
            // One of the languages of the country, and not the others.
            (&[("fr", &[2], &[])], "de fr it", "fr"),
            // The town speaks Italian and the region has two more.
            (
                &[("it", &[1, 3], &[1]), ("fur", &[3], &[]), ("sl", &[3], &[])],
                "it",
                "it fur sl",
            ),
            // The town has a name in Friulian.
            (
                &[
                    ("it", &[3], &[1, 3]),
                    ("fur", &[3], &[1]),
                    ("sl", &[3], &[]),
                ],
                "it",
                "fur it sl",
            ),
            // The Italian name of a town says nothing: Italian is one of two in the province.
            (&[("it", &[2], &[1, 2]), ("de", &[2], &[2])], "it", "de it"),
            (&[("tt", &[1], &[1]), ("ru", &[1], &[1])], "ru", "tt ru"),
            // Only a name: a minority, after the official ones.
            (&[("de", &[3], &[]), ("da", &[], &[0])], "de", "de da"),
            // An official name in a language of nobody there.
            (&[("de", &[3], &[]), ("en", &[], &[3])], "de", "de"),
        ];
        for (region, country, local) in cases {
            let of = |(code, official, named): &Known<'_>| {
                let [official, named] = [official, named].map(|s| s.iter().copied().collect());
                let native = *code != "en";
                let known = Spoken {
                    official,
                    named,
                    native,
                };
                ((*code).to_owned(), known)
            };
            let region = region.iter().map(of).collect();
            let country = country.split_whitespace().map(str::to_owned).collect();
            assert_eq!(spoken(&region, &country).join(" "), local);
        }
    }

    #[test]
    fn a_language_code_marks_a_name_and_other_words_do_not() {
        for (key, name) in [
            ("name", true),
            ("name:de", true),
            ("name:sr-Latn", true),
            ("alt_name:zh_pinyin", true),
            ("name:prefix", false),
            ("name:etymology:wikidata", false),
            ("name:signed", false),
            ("was:name", false),
        ] {
            assert_eq!(is_name(key), name, "{key}");
        }
    }

    #[test]
    fn articles_are_local_first_and_any_that_people_wrote_is_better_than_none() {
        let item = |sites: &[&str]| {
            let links = sites
                .iter()
                .map(|s| ((*s).to_owned(), json!({"title": "A b"})));
            json!({"sitelinks": links.collect::<serde_json::Map<_, _>>()})
        };
        for (sites, local, wanted) in [
            (
                &["enwiki", "eswiki", "cawiki", "frwiki", "itwiki"][..],
                "ca es",
                "ca* es* en it",
            ),
            (&["enwiki", "nowiki"], "nb nn", "no* en"),
            (&["dewiki", "cebwiki", "commonswiki"], "en", "de"),
            (&["cebwiki", "arzwiki"], "en", ""),
        ] {
            let local: Vec<String> = local.split(' ').map(str::to_owned).collect();
            let country = BTreeSet::from(["it".to_owned()]);
            let got = articles(&item(sites), &local, &country).into_iter();
            let got = got.map(|a| format!("{}{}", a.language, if a.local { "*" } else { "" }));
            assert_eq!(got.collect::<Vec<_>>().join(" "), wanted);
            let automatic = editions(&item(sites), true).len();
            assert_eq!(
                automatic,
                sites
                    .iter()
                    .filter(|s| matches!(**s, "cebwiki" | "arzwiki"))
                    .count()
            );
        }
    }

    #[test]
    fn a_map_feature_without_an_item_must_be_of_the_kind() {
        let name = "Santa Maria delle Grazie";
        let web = ("website", "https://a.example/");
        let bikes = mapped(name, &[("amenity", "bicycle_rental"), web]);
        assert!(settle(&church(), &[], &[bikes]).identity.is_none());
        // A camp site by the ruins is no ruin.
        let ruins = PlaceInput {
            r#type: Some("historic site".into()),
            ..church()
        };
        for (tag, found) in [
            (("tourism", "camp_site"), false),
            (("historic", "ruins"), true),
        ] {
            let got = settle(&ruins, &[], &[mapped(name, &[tag, web])]);
            assert_eq!(got.identity.is_some(), found, "{tag:?}");
        }
        for tag in [("building", "church"), ("tourism", "attraction")] {
            let got = settle(&church(), &[], &[mapped(name, &[tag, web])]);
            assert_eq!(got.websites, [(web.1.to_owned(), "openstreetmap")]);
            assert_eq!(got.hints[0]["licence"], "ODbL");
        }
    }
}
