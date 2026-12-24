use crate::providers::{
    ProviderQuery, RawHit, SearchProvider, strip_search_operators, until_deadline,
};
use async_trait::async_trait;
use futures::StreamExt;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use pirgano_core::{GeoNear, PlaceMetadata, Result};
use pirgano_fetch::extract::parse_date_flexible;
use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashSet;
use std::time::Duration;

const PATH_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

/// Open European & global heritage provider (100% official public APIs, 0 EUR, zero API keys):
/// 1. **Wikimedia Commons** (`commons.wikimedia.org/w/api.php`): gallery/category pages +
///    spatial `geosearch` (`<= 500 m`) for rural monuments, bridges, churches, and lighthouses
///    that lack a full Wikipedia article (e.g. *Ponte Grande sobre o Rio Côa*).
/// 2. **Patrimonio Galego** (`patrimoniogalego.net/?s=...&feed=rss2`, CC-BY-SA): automatically
///    activated ONLY when coordinates fall in Galicia or the query mentions Galician locations
///    (e.g. *Casa Museo Víctor Corral*, Begonte).
pub struct HeritageProvider {
    client: Client,
}

impl HeritageProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Deserialize)]
struct CommonsSearchResp {
    #[serde(default)]
    query: Option<CommonsSearchQuery>,
}

#[derive(Deserialize)]
struct CommonsSearchQuery {
    #[serde(default)]
    search: Vec<CommonsSearchHit>,
}

#[derive(Deserialize)]
struct CommonsSearchHit {
    title: String,
    #[serde(default)]
    snippet: String,
}

/// A Commons page geotagged near the search point.
#[derive(Debug, Clone, PartialEq)]
struct CommonsGeoHit {
    title: String,
    lat: f64,
    lon: f64,
    dist: f64,
}

/// `generator=search&gsrsearch=nearcoord:...&prop=coordinates&codistancefrompoint=...`
/// (`formatversion=2`).
#[derive(Deserialize)]
struct CommonsNearResp {
    #[serde(default)]
    query: Option<CommonsNearQuery>,
}

#[derive(Deserialize)]
struct CommonsNearQuery {
    #[serde(default)]
    pages: Vec<CommonsNearPage>,
}

#[derive(Deserialize)]
struct CommonsNearPage {
    title: String,
    #[serde(default)]
    coordinates: Vec<CommonsNearCoord>,
}

#[derive(Deserialize)]
struct CommonsNearCoord {
    lat: f64,
    lon: f64,
    #[serde(default)]
    dist: f64,
}

/// How many pages with coordinates `answers` hold.
fn nearest_commons_pages_count(answers: &[CommonsNearResp]) -> usize {
    answers
        .iter()
        .filter_map(|a| a.query.as_ref())
        .flat_map(|q| &q.pages)
        .filter(|p| !p.coordinates.is_empty())
        .count()
}

/// The pages of `nearcoord` answers that carry coordinates, nearest first, without duplicates.
fn nearest_commons_pages(answers: Vec<CommonsNearResp>, limit: usize) -> Vec<CommonsGeoHit> {
    let mut seen = HashSet::new();
    let mut hits: Vec<CommonsGeoHit> = answers
        .into_iter()
        .filter_map(|a| a.query)
        .flat_map(|q| q.pages)
        .filter_map(|p| {
            let c = p.coordinates.into_iter().next()?;
            Some(CommonsGeoHit {
                title: p.title,
                lat: c.lat,
                lon: c.lon,
                dist: c.dist,
            })
        })
        .filter(|h| seen.insert(h.title.clone()))
        .collect();
    hits.sort_by(|a, b| a.dist.total_cmp(&b.dist));
    hits.truncate(limit);
    hits
}

fn is_galicia_area(near: Option<GeoNear>, query: &str) -> bool {
    if let Some(n) = near {
        if (41.75..=43.85).contains(&n.lat) && (-9.40..=-6.70).contains(&n.lon) {
            return true;
        }
    }
    let ql = query.to_ascii_lowercase();
    [
        "galicia",
        "galego",
        "lugo",
        "coruña",
        "coruna",
        "ourense",
        "orense",
        "pontevedra",
        "begonte",
        "santiago de compostela",
        "vigo",
        "ferrol",
        "betanzos",
        "ribadeo",
        "cambados",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn is_scotland_area(near: Option<GeoNear>, query: &str) -> bool {
    if let Some(n) = near {
        if (54.60..=61.00).contains(&n.lat) && (-8.20..=-0.60).contains(&n.lon) {
            return true;
        }
    }
    let ql = query.to_ascii_lowercase();
    [
        "scotland",
        "edinburgh",
        "glasgow",
        "aberdeen",
        "inverness",
        "argyll",
        "islay",
        "orkney",
        "perth",
        "ayrshire",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn is_uk_ireland_area(near: Option<GeoNear>, query: &str) -> bool {
    if let Some(n) = near {
        if (49.80..=61.00).contains(&n.lat) && (-10.60..=2.00).contains(&n.lon) {
            return true;
        }
    }
    is_scotland_area(near, query)
        || [
            "united kingdom",
            "england",
            "wales",
            "ireland",
            "cornwall",
            "yorkshire",
        ]
        .iter()
        .any(|k| query.to_ascii_lowercase().contains(k))
}

fn is_catalonia_area(near: Option<GeoNear>, query: &str) -> bool {
    if let Some(n) = near {
        if (40.50..=42.90).contains(&n.lat) && (0.10..=3.40).contains(&n.lon) {
            return true;
        }
    }
    let ql = query.to_ascii_lowercase();
    [
        "catalunya",
        "cataluña",
        "cataluna",
        "barcelona",
        "girona",
        "tarragona",
        "lleida",
        "berguedà",
        "bergueda",
        "ripoll",
        "puig-reig",
        "sant hilari",
        "selva",
        "osona",
        "empordà",
        "emporda",
        "vallès",
        "valles",
        "bages",
        "garrotxa",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn is_basque_area(near: Option<GeoNear>, query: &str) -> bool {
    if let Some(n) = near {
        if (42.45..=43.50).contains(&n.lat) && (-3.50..=-1.70).contains(&n.lon) {
            return true;
        }
    }
    let ql = query.to_ascii_lowercase();
    [
        "euskadi",
        "euskal",
        "bilbao",
        "donostia",
        "san sebastián",
        "san sebastian",
        "vitoria",
        "gasteiz",
        "gipuzkoa",
        "bizkaia",
        "araba",
        "soraluze",
        "eibar",
        "durango",
        "gernika",
        "batzoki",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn is_portugal_area(near: Option<GeoNear>, query: &str) -> bool {
    if let Some(n) = near {
        let mainland = (36.80..=42.15).contains(&n.lat) && (-9.60..=-6.10).contains(&n.lon);
        let madeira = (32.30..=33.20).contains(&n.lat) && (-17.40..=-16.20).contains(&n.lon);
        let azores = (36.80..=39.80).contains(&n.lat) && (-31.50..=-24.90).contains(&n.lon);
        if mainland || madeira || azores {
            return true;
        }
    }
    let ql = query.to_ascii_lowercase();
    [
        "portugal",
        "lisboa",
        "lisbon",
        "porto",
        "coimbra",
        "braga",
        "faro",
        "évora",
        "evora",
        "sintra",
        "oeiras",
        "gaia",
        "ponta delgada",
        "açores",
        "azores",
        "madeira",
        "funchal",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn is_iberia_area(near: Option<GeoNear>, query: &str) -> bool {
    if let Some(n) = near {
        if (35.80..=43.85).contains(&n.lat) && (-9.60..=4.40).contains(&n.lon) {
            return true;
        }
    }
    is_portugal_area(near, query)
        || is_catalonia_area(near, query)
        || is_galicia_area(near, query)
        || is_basque_area(near, query)
        || [
            "españa",
            "espana",
            "spain",
            "madrid",
            "segovia",
            "valencia",
            "sevilla",
            "granada",
            "burgos",
            "valladolid",
        ]
        .iter()
        .any(|k| query.to_ascii_lowercase().contains(k))
}

fn has_catalan_heritage_cue(query: &str) -> bool {
    let ql = format!(" {} ", query.to_lowercase());
    [
        " església ",
        " esglesia ",
        " iglesia ",
        " ermita ",
        " capella ",
        " capilla ",
        " castell ",
        " castillo ",
        " torre ",
        " pont ",
        " puente ",
        " monestir ",
        " monasterio ",
        " sant ",
        " santa ",
        " portada ",
        " romànic",
        " romanic",
        " parròquia ",
        " parroquia ",
        " convent ",
        " casa ",
        " masia ",
        " muralla ",
        " palau ",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn has_iberian_arch_cue(query: &str) -> bool {
    let ql = format!(" {} ", query.to_lowercase());
    [
        " iglesia ",
        " igreja ",
        " església ",
        " parroquia ",
        " edificio ",
        " casa ",
        " palacio ",
        " pabellón ",
        " pabellon ",
        " mercado ",
        " teatro ",
        " cine ",
        " colegio ",
        " facultad ",
        " estación ",
        " estacion ",
        " museo ",
        " museu ",
        " hospital ",
        " iglesia de los ",
        " misioneros ",
        " fundación ",
        " fundacion ",
        " cooperativa ",
        " viviendas ",
        " conjunto ",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn is_italy_area(near: Option<GeoNear>, query: &str) -> bool {
    if let Some(n) = near {
        if (36.50..=47.15).contains(&n.lat) && (6.60..=18.60).contains(&n.lon) {
            return true;
        }
    }
    let ql = query.to_ascii_lowercase();
    [
        "italia",
        "italy",
        "milano",
        "roma",
        "venezia",
        "firenze",
        "torino",
        "napoli",
        "lombardia",
        "piemonte",
        "toscana",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn has_uk_church_cue(query: &str) -> bool {
    let ql = format!(" {} ", query.to_ascii_lowercase());
    [
        " church ",
        " kirk ",
        " abbey ",
        " chapel ",
        " cathedral ",
        " priory ",
        " parish ",
        " st ",
        " saint ",
        " all saints ",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn has_megalith_cue(query: &str) -> bool {
    let ql = format!(" {} ", query.to_ascii_lowercase());
    [
        " cairn ",
        " stone circle ",
        " standing stone",
        " menhir",
        " dolmen ",
        " tomb ",
        " chambered ",
        " broch ",
        " henge ",
        " barrow ",
        " crannog ",
        " megalith",
        " stone row ",
        " cist ",
        " ring ",
        " stones ",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn has_italy_church_cue(query: &str) -> bool {
    let ql = format!(" {} ", query.to_ascii_lowercase());
    [
        " chiesa ",
        " parrocchia ",
        " santuario ",
        " cappella ",
        " basilica ",
        " duomo ",
        " oratorio ",
        " abbazia ",
        " convento ",
        " monastero ",
        " pieve ",
        " san ",
        " santa ",
        " santo ",
        " madonna ",
        " maria ",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn strip_country_words(q: &str) -> String {
    const DROP: &[&str] = &[
        "spain", "españa", "espana", "portugal", "italy", "italia", "scotland", "escocia", "uk",
        "united", "kingdom", "reino", "unido", "states", "estados", "unidos", "england", "wales",
        "france", "francia", "germany", "alemania", "japan", "japón", "japon",
    ];
    let kept: Vec<String> = q
        .split_whitespace()
        .map(|w| {
            if let Some((_, right)) = w.rsplit_once('/') {
                if !right.is_empty() {
                    return right.to_string();
                }
            }
            w.to_string()
        })
        .filter(|w| !DROP.contains(&w.to_ascii_lowercase().as_str()))
        .collect();
    if kept.is_empty() {
        q.to_string()
    } else {
        kept.join(" ")
    }
}

#[async_trait]
impl SearchProvider for HeritageProvider {
    fn name(&self) -> &'static str {
        "heritage"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let normalized =
            crate::query_utils::normalize_catalogue_place_query(&strip_search_operators(&q.query));
        let cleaned = strip_country_words(&normalized);
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }

        let want_galego = is_galicia_area(q.near, &cleaned);
        let want_scot_church = is_scotland_area(q.near, &q.query) && has_uk_church_cue(&cleaned);
        let want_megalith = is_uk_ireland_area(q.near, &q.query) && has_megalith_cue(&cleaned);
        let want_beweb = is_italy_area(q.near, &q.query) && has_italy_church_cue(&cleaned);
        let want_cat_med =
            is_catalonia_area(q.near, &q.query) && has_catalan_heritage_cue(&cleaned);
        let want_encic_cat = is_catalonia_area(q.near, &q.query);
        let want_docomomo = is_iberia_area(q.near, &q.query) && has_iberian_arch_cue(&cleaned);
        let want_portugal = is_portugal_area(q.near, &q.query);
        let want_basque = is_basque_area(q.near, &q.query);

        let c1 = self.client.clone();
        let q1 = cleaned.clone();
        let text_fut = async move { query_commons_text(&c1, &q1, 4).await };

        let c2 = self.client.clone();
        let near = q.near;
        let geo_fut = async move {
            if let Some(n) = near {
                query_commons_geo(&c2, n, 4).await
            } else {
                Vec::new()
            }
        };

        let c3 = self.client.clone();
        let q3 = cleaned.clone();
        let galego_fut = async move {
            if want_galego {
                query_patrimonio_galego(&c3, &q3, 4).await
            } else {
                Vec::new()
            }
        };

        let c4 = self.client.clone();
        let q4 = cleaned.clone();
        let scot_church_fut = async move {
            if want_scot_church {
                query_scotlands_churches(&c4, &q4, 4).await
            } else {
                Vec::new()
            }
        };

        let c5 = self.client.clone();
        let q5 = cleaned.clone();
        let megalith_fut = async move {
            if want_megalith {
                query_megalithic_portal(&c5, &q5, 4).await
            } else {
                Vec::new()
            }
        };

        let c6 = self.client.clone();
        let q6 = cleaned.clone();
        let beweb_fut = async move {
            if want_beweb {
                query_beweb_italy(&c6, &q6, 4).await
            } else {
                Vec::new()
            }
        };

        let c7 = self.client.clone();
        let q7 = cleaned.clone();
        let cat_med_fut = async move {
            if want_cat_med {
                query_catalunya_medieval(&c7, &q7, 4).await
            } else {
                Vec::new()
            }
        };

        let c8 = self.client.clone();
        let q8 = cleaned.clone();
        let encic_cat_fut = async move {
            if want_encic_cat {
                query_enciclopedia_cat(&c8, &q8, 4).await
            } else {
                Vec::new()
            }
        };

        let c9 = self.client.clone();
        let q9 = cleaned.clone();
        let docomomo_fut = async move {
            if want_docomomo {
                query_docomomo_iberico(&c9, &q9, 4).await
            } else {
                Vec::new()
            }
        };

        let c10 = self.client.clone();
        let q10 = cleaned.clone();
        let portugal_fut = async move {
            if want_portugal {
                query_allaboutportugal(&c10, &q10, 4).await
            } else {
                Vec::new()
            }
        };

        let c11 = self.client.clone();
        let q11 = cleaned.clone();
        let basque_fut = async move {
            if want_basque {
                query_sorapedia_eus(&c11, &q11, 4).await
            } else {
                Vec::new()
            }
        };

        let (
            galego_hits,
            scot_hits,
            mega_hits,
            beweb_hits,
            cat_med_hits,
            encic_cat_hits,
            docomomo_hits,
            portugal_hits,
            basque_hits,
            geo_hits,
            text_hits,
        ) = {
            // Each source stops at the caller's deadline with what it has, so a slow regional
            // registry never costs the Commons hits.
            let d = q.deadline;
            tokio::join!(
                until_deadline(d, galego_fut),
                until_deadline(d, scot_church_fut),
                until_deadline(d, megalith_fut),
                until_deadline(d, beweb_fut),
                until_deadline(d, cat_med_fut),
                until_deadline(d, encic_cat_fut),
                until_deadline(d, docomomo_fut),
                until_deadline(d, portugal_fut),
                until_deadline(d, basque_fut),
                until_deadline(d, geo_fut),
                until_deadline(d, text_fut)
            )
        };

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for batch in [
            scot_hits,
            mega_hits,
            beweb_hits,
            cat_med_hits,
            encic_cat_hits,
            docomomo_hits,
            portugal_hits,
            basque_hits,
            galego_hits,
            geo_hits,
            text_hits,
        ] {
            for h in batch {
                if seen.insert(h.url.clone()) {
                    out.push(h);
                }
            }
        }
        out.truncate(q.limit.clamp(3, 12));
        Ok(out)
    }
}

fn strip_generic_place_type_words(q: &str) -> String {
    const GENERIC: &[&str] = &[
        "parròquia",
        "parroquia",
        "església",
        "esglesia",
        "iglesia",
        "capella",
        "capilla",
        "ermita",
        "chiesa",
        "igreja",
        "church",
        "residenza",
        "palazzo",
        "castello",
        "castillo",
        "museo",
        "museu",
        "museum",
        "casa",
        "parc",
        "parque",
        "jardim",
        "jardin",
        "jardín",
        "de",
        "del",
        "de la",
        "da",
        "do",
        "di",
        "d'",
    ];
    let kept: Vec<&str> = q
        .split_whitespace()
        .filter(|w| !GENERIC.contains(&w.to_ascii_lowercase().as_str()))
        .collect();
    if kept.len() >= 2 {
        kept.join(" ")
    } else {
        String::new()
    }
}

async fn query_commons_text(client: &Client, query: &str, limit: usize) -> Vec<RawHit> {
    let first = query_commons_text_once(client, query, limit).await;
    if !first.is_empty() {
        return first;
    }
    // The fallbacks run two at a time (at most two more round trips instead of four, without
    // a burst on Commons search); the first non-empty one in priority order wins.
    let fallbacks = commons_text_fallbacks(query);
    let mut answers = futures::stream::iter(fallbacks)
        .map(|q| {
            let client = client.clone();
            async move { query_commons_text_once(&client, &q, limit).await }
        })
        .buffered(2)
        .boxed();
    while let Some(hits) = answers.next().await {
        if !hits.is_empty() {
            return hits;
        }
    }
    Vec::new()
}

/// Simpler Commons text queries to try when `query` finds nothing, in priority order.
fn commons_text_fallbacks(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // 0: descriptive architectural sub-part -> parent monument
    // (e.g. "Portada Romànica Dins l'Església de Sant Hilari" -> "Església de Sant Hilari")
    if let Some(parent) = crate::query_utils::extract_parent_monument_query(query) {
        out.push(parent);
    }
    // 1: strip comma-separated multi-word parish tail
    // (e.g. "Jardim Antero de Figueiredo Aldoar, Foz do Douro e Nevogilde" -> "Jardim Antero de Figueiredo")
    if let Some((before, after)) = query.split_once(',') {
        let bw: Vec<&str> = before.split_whitespace().collect();
        let aw: Vec<&str> = after.split_whitespace().collect();
        if bw.len() >= 3 && aw.len() >= 2 {
            out.push(bw[..bw.len() - 1].join(" "));
        }
    }
    // 2: strip generic leading place-type words ("Parròquia Sant Miquel Batea" -> "Sant Miquel Batea")
    let simplified = strip_generic_place_type_words(query);
    if !simplified.is_empty() && simplified != query {
        out.push(simplified);
    }
    // 3: for long multi-word queries (>= 5 words, e.g. with civil parish), the leading 3 words
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.len() >= 5 {
        out.push(words[..3].join(" "));
    }
    let mut seen = HashSet::new();
    out.retain(|q| q != query && seen.insert(q.clone()));
    out
}

async fn query_commons_text_once(client: &Client, query: &str, limit: usize) -> Vec<RawHit> {
    let fut = async {
        let resp = client
            .get("https://commons.wikimedia.org/w/api.php")
            .query(&[
                ("action", "query"),
                ("list", "search"),
                ("srsearch", query),
                ("srnamespace", "0|14"),
                ("srlimit", &limit.to_string()),
                ("format", "json"),
            ])
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        resp.json::<CommonsSearchResp>().await.ok()
    };

    let Some(parsed) = tokio::time::timeout(Duration::from_millis(1_100), fut)
        .await
        .ok()
        .flatten()
    else {
        return Vec::new();
    };

    parsed
        .query
        .map(|q| q.search)
        .unwrap_or_default()
        .into_iter()
        .map(|item| {
            let encoded = utf8_percent_encode(&item.title.replace(' ', "_"), PATH_SET).to_string();
            let url = format!("https://commons.wikimedia.org/wiki/{encoded}");
            let snippet = strip_html_tags(&item.snippet);
            let title = item
                .title
                .strip_prefix("Category:")
                .unwrap_or(&item.title)
                .to_string();
            RawHit::simple(
                url,
                format!("{title} — Wikimedia Commons"),
                if snippet.is_empty() {
                    format!("Wikimedia Commons page: {}", item.title)
                } else {
                    snippet
                },
                None,
            )
        })
        .collect()
}

/// Commons pages geotagged nearest to `near`. `list=geosearch` on Commons answers in 2-3.5 s
/// (its geo search pool is often saturated, sometimes `cirrussearch-too-busy-error`), so this
/// asks CirrusSearch's `nearcoord:` keyword instead (~0.4 s). `nearcoord` ranks by relevance,
/// not distance, so it first asks within 50 m (the nearest pages of a dense centre) and only
/// when that finds fewer than `limit` pages also within the search radius; the pages are then
/// sorted nearest first.
async fn query_commons_geo(client: &Client, near: GeoNear, limit: usize) -> Vec<RawHit> {
    let radius_m = ((near.clamped_radius_km() * 1000.0).round() as u32).clamp(150, 500);
    let point = format!("{:.6}|{:.6}", near.lat, near.lon);
    let ask = |r: u32| {
        let search = format!("nearcoord:{r}m,{:.6},{:.6}", near.lat, near.lon);
        let point = point.clone();
        async move {
            let resp = client
                .get("https://commons.wikimedia.org/w/api.php")
                .query(&[
                    ("action", "query"),
                    ("generator", "search"),
                    ("gsrsearch", search.as_str()),
                    ("gsrnamespace", "14|6|0"),
                    ("gsrlimit", "50"),
                    ("gsrprop", ""),
                    ("prop", "coordinates"),
                    ("coprimary", "primary"),
                    ("codistancefrompoint", point.as_str()),
                    ("colimit", "max"),
                    ("format", "json"),
                    ("formatversion", "2"),
                ])
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            resp.json::<CommonsNearResp>().await.ok()
        }
    };
    let bounded = |r: u32| async move {
        tokio::time::timeout(Duration::from_millis(1_200), ask(r))
            .await
            .ok()
            .flatten()
    };
    let mut answers: Vec<CommonsNearResp> = bounded(50).await.into_iter().collect();
    if nearest_commons_pages_count(&answers) < limit {
        answers.extend(bounded(radius_m).await);
    }
    let found = nearest_commons_pages(answers, limit);

    found
        .into_iter()
        .map(|g| {
            let encoded = utf8_percent_encode(&g.title.replace(' ', "_"), PATH_SET).to_string();
            let url = format!("https://commons.wikimedia.org/wiki/{encoded}");
            let dist_km = ((g.dist / 1000.0) * 100.0).round() / 100.0;
            let mut images = Vec::new();
            if let Some(fname) = g.title.strip_prefix("File:") {
                let enc_f = utf8_percent_encode(&fname.replace(' ', "_"), PATH_SET).to_string();
                images.push(format!(
                    "https://commons.wikimedia.org/wiki/Special:FilePath/{enc_f}?width=1200"
                ));
            }
            let clean_title = g
                .title
                .strip_prefix("Category:")
                .or_else(|| g.title.strip_prefix("File:"))
                .unwrap_or(&g.title)
                .trim_end_matches(".jpg")
                .trim_end_matches(".JPG")
                .trim_end_matches(".png")
                .to_string();
            RawHit {
                url,
                title: format!("{clean_title} — Wikimedia Commons"),
                snippet: format!(
                    "Wikimedia Commons geotagged heritage record ({} m away)",
                    g.dist.round() as u32
                ),
                published_at: None,
                social: None,
                place: Some(PlaceMetadata {
                    lat: Some(g.lat),
                    lon: Some(g.lon),
                    distance_km: Some(dist_km),
                    images,
                    ..PlaceMetadata::default()
                }),
            }
        })
        .collect()
}

async fn query_patrimonio_galego(client: &Client, query: &str, limit: usize) -> Vec<RawHit> {
    // WordPress search is strict AND across all words: build concise progressive fallbacks so
    // "Casa Museo de Víctor Corral Castro Begonte" still matches "Casa-Museo de Víctor Corral".
    let mut attempts = Vec::new();
    let words: Vec<&str> = query.split_whitespace().collect();
    // 1. Drop trailing municipality/country word when >= 3 words
    if words.len() >= 3 {
        attempts.push(words[..words.len() - 1].join(" "));
    } else {
        attempts.push(query.to_string());
    }
    // 2. Core distinctive name: strip generic prefix ("Casa Museo de ", "Iglesia de ", etc.)
    //    and keep up to 2 core proper-name tokens (e.g. "Víctor Corral").
    let core_words: Vec<&str> = words
        .iter()
        .copied()
        .take(words.len().saturating_sub(1).max(1))
        .filter(|w| {
            !matches!(
                w.to_lowercase().as_str(),
                "casa"
                    | "museo"
                    | "de"
                    | "del"
                    | "da"
                    | "do"
                    | "iglesia"
                    | "igrexa"
                    | "capela"
                    | "ponte"
                    | "castelo"
                    | "castillo"
                    | "torre"
                    | "parroquia"
                    | "pazo"
                    | "cruceiro"
            )
        })
        .collect();
    if core_words.len() >= 2 {
        let short_core = core_words[..core_words.len().min(2)].join(" ");
        if !attempts.iter().any(|a| a.eq_ignore_ascii_case(&short_core)) {
            attempts.push(short_core);
        }
    }

    for q_try in attempts {
        let fut = async {
            let resp = client
                .get("https://patrimoniogalego.net/")
                .query(&[("s", q_try.as_str()), ("feed", "rss2")])
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            resp.text().await.ok()
        };
        let Some(xml) = tokio::time::timeout(Duration::from_millis(1_100), fut)
            .await
            .ok()
            .flatten()
        else {
            continue;
        };
        let hits = parse_wp_rss(&xml, limit);
        if !hits.is_empty() {
            return hits;
        }
    }
    Vec::new()
}

fn parse_wp_rss(xml: &str, limit: usize) -> Vec<RawHit> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut out = Vec::new();
    let mut in_item = false;
    let mut tag = String::new();
    let mut title = String::new();
    let mut link = String::new();
    let mut desc = String::new();
    let mut pubdate = String::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "item" {
                    in_item = true;
                    title.clear();
                    link.clear();
                    desc.clear();
                    pubdate.clear();
                }
                tag = name;
            }
            Ok(Event::Text(e)) if in_item => {
                let txt = e
                    .unescape()
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                match tag.as_str() {
                    "title" if title.is_empty() => title = txt,
                    "link" if link.is_empty() => link = txt,
                    "description" if desc.is_empty() => desc = strip_html_tags(&txt),
                    "pubdate" if pubdate.is_empty() => pubdate = txt,
                    _ => {}
                }
            }
            Ok(Event::CData(e)) if in_item => {
                let txt = String::from_utf8_lossy(e.as_ref()).trim().to_string();
                match tag.as_str() {
                    "title" if title.is_empty() => title = txt,
                    "description" if desc.is_empty() => desc = strip_html_tags(&txt),
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "item" && in_item {
                    if link.starts_with("http") && !title.is_empty() {
                        out.push(RawHit::simple(
                            link.clone(),
                            title.clone(),
                            format!(
                                "Patrimonio Galego: {}",
                                desc.chars().take(320).collect::<String>()
                            ),
                            parse_date_flexible(&pubdate),
                        ));
                    }
                    in_item = false;
                    if out.len() >= limit {
                        break;
                    }
                }
                tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&#038;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#8217;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Deserialize)]
struct WpSearchItem {
    title: String,
    url: String,
}

async fn query_scotlands_churches(client: &Client, query: &str, limit: usize) -> Vec<RawHit> {
    let fetch = |q_str: String| {
        let client = client.clone();
        async move {
            let fut = async {
                let resp = client
                    .get("https://www.scotlandschurchestrust.org.uk/wp-json/wp/v2/search")
                    .query(&[("search", q_str.as_str()), ("per_page", &limit.to_string())])
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let text = resp.text().await.ok()?;
                Some(parse_scotlands_churches_json(&text, limit))
            };
            tokio::time::timeout(Duration::from_millis(1_300), fut)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        }
    };

    let first = fetch(query.to_string()).await;
    if !first.is_empty() {
        return first;
    }
    // Strip trailing town / generic words (e.g. "Skelmorlie and Wemyss Bay Church Skelmorlie" -> "Skelmorlie Wemyss Bay")
    let core: Vec<&str> = query
        .split_whitespace()
        .filter(|w| {
            !matches!(
                w.to_ascii_lowercase().as_str(),
                "church" | "parish" | "and" | "of" | "the" | "roman" | "catholic" | "chapel"
            )
        })
        .take(3)
        .collect();
    if !core.is_empty() {
        let q2 = core.join(" ");
        if q2 != query {
            return fetch(q2).await;
        }
    }
    Vec::new()
}

fn parse_scotlands_churches_json(json_str: &str, limit: usize) -> Vec<RawHit> {
    let Ok(items) = serde_json::from_str::<Vec<WpSearchItem>>(json_str) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter(|i| i.url.starts_with("http://") || i.url.starts_with("https://"))
        .take(limit)
        .map(|i| {
            let clean_title = strip_html_tags(&i.title);
            RawHit::simple(
                i.url,
                clean_title.clone(),
                format!("Scotland's Churches Trust directory record: {clean_title}"),
                None,
            )
        })
        .collect()
}

async fn query_megalithic_portal(client: &Client, query: &str, limit: usize) -> Vec<RawHit> {
    let fetch = |q_str: String| {
        let client = client.clone();
        async move {
            let fut = async {
                let resp = client
                    .get("https://www.megalithic.co.uk/search.php")
                    .query(&[("query", q_str.as_str()), ("type", "all")])
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let html = resp.text().await.ok()?;
                Some(parse_megalithic_html(&html, limit))
            };
            tokio::time::timeout(Duration::from_millis(1_300), fut)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        }
    };

    // Extract focused proper noun(s) (e.g. "Menhire von Ballinaby" -> "Ballinaby", "Kinnell Stone Circle" -> "Kinnell")
    let core: Vec<&str> = query
        .split_whitespace()
        .filter(|w| {
            let wl = w.to_ascii_lowercase();
            wl.len() >= 3
                && !matches!(
                    wl.as_str(),
                    "menhir"
                        | "menhire"
                        | "von"
                        | "the"
                        | "and"
                        | "stone"
                        | "stones"
                        | "circle"
                        | "standing"
                        | "cairn"
                        | "tomb"
                        | "clyde"
                        | "chambered"
                        | "dolmen"
                        | "broch"
                        | "henge"
                        | "barrow"
                        | "row"
                        | "castle"
                        | "garden"
                        | "gardens"
                )
        })
        .take(2)
        .collect();
    let search_term = if !core.is_empty() {
        core.join(" ")
    } else {
        query.to_string()
    };

    let first = fetch(search_term.clone()).await;
    if !first.is_empty() {
        return first;
    }
    if core.len() >= 2 {
        return fetch(core[0].to_string()).await;
    }
    Vec::new()
}

fn parse_megalithic_html(html: &str, limit: usize) -> Vec<RawHit> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    while let Some(pos) = rest.find("card-title") {
        rest = &rest[pos + 10..];
        let Some(gt) = rest.find('>') else {
            break;
        };
        rest = &rest[gt + 1..];
        let Some(end_h6) = rest.find("</h6>") else {
            break;
        };
        let block = &rest[..end_h6];
        rest = &rest[end_h6 + 5..];

        let Some(href_pos) = block.find("href=\"article.php?sid=") else {
            continue;
        };
        let after_href = &block[href_pos + 6..];
        let Some(q_end) = after_href.find('"') else {
            continue;
        };
        let rel_url = &after_href[..q_end];
        let full_url = format!("https://www.megalithic.co.uk/{rel_url}");
        if !seen.insert(full_url.clone()) {
            continue;
        }
        let clean_text = strip_html_tags(block);
        if clean_text.len() < 3 {
            continue;
        }
        let title = clean_text
            .split_once('.')
            .map(|(t, _)| t.trim())
            .filter(|t| !t.is_empty())
            .unwrap_or(&clean_text)
            .to_string();
        out.push(RawHit::simple(
            full_url,
            title,
            format!("The Megalithic Portal: {clean_text}"),
            None,
        ));
        if out.len() >= limit {
            break;
        }
    }
    out
}

async fn query_beweb_italy(client: &Client, query: &str, limit: usize) -> Vec<RawHit> {
    let fetch = |q_str: String| {
        let client = client.clone();
        async move {
            let fut = async {
                let resp = client
                    .get("https://www.beweb.chiesacattolica.it/UI/page.jsp")
                    .query(&[
                        ("action", "ricerca/risultati"),
                        ("view", "griglia"),
                        ("locale", "it"),
                        ("liberadescr", q_str.as_str()),
                    ])
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let html = resp.text().await.ok()?;
                Some(parse_beweb_html(&html, limit))
            };
            tokio::time::timeout(Duration::from_millis(1_400), fut)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        }
    };

    // Strip generic leading "Chiesa di" / "Parrocchia di" so BeWeB matches both Chiesa & Parrocchia
    let core: Vec<&str> = query
        .split_whitespace()
        .filter(|w| {
            !matches!(
                w.to_ascii_lowercase().as_str(),
                "chiesa" | "parrocchia" | "di" | "della" | "delle" | "del" | "dei" | "degli"
            )
        })
        .take(5)
        .collect();
    let q_clean = if core.len() >= 2 {
        core.join(" ")
    } else {
        query.to_string()
    };
    let first = fetch(q_clean.clone()).await;
    if !first.is_empty() {
        return first;
    }
    if core.len() >= 3 {
        return fetch(core[..2].join(" ")).await;
    }
    Vec::new()
}

fn decode_plus_utf8(raw: &str) -> String {
    let mut bytes = Vec::with_capacity(raw.len());
    let src = raw.as_bytes();
    let mut i = 0;
    while i < src.len() {
        if src[i] == b'+' {
            bytes.push(b' ');
            i += 1;
        } else if src[i] == b'%' && i + 2 < src.len() {
            if let Ok(hex_str) = std::str::from_utf8(&src[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex_str, 16) {
                    bytes.push(b);
                    i += 3;
                    continue;
                }
            }
            bytes.push(src[i]);
            i += 1;
        } else {
            bytes.push(src[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&bytes)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_beweb_html(html: &str, limit: usize) -> Vec<RawHit> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    const NEEDLE: &str = "https://www.beweb.chiesacattolica.it/edificidiculto/edificio/";
    while let Some(pos) = rest.find(NEEDLE) {
        let after = &rest[pos..];
        let end = after
            .find(|c: char| matches!(c, '"' | '\'' | '#' | '<' | ' '))
            .unwrap_or(after.len());
        let clean_url = after[..end].to_string();
        // Capture nearby card text (contains diocese/municipality like "San Giuliano Milanese")
        let card_slice = &after[end..after.floor_char_boundary(end + 600)];
        let card_text: String = strip_html_tags(card_slice).chars().take(220).collect();
        rest = &after[end..];
        if !seen.insert(clean_url.clone()) {
            continue;
        }
        let slug = clean_url.rsplit('/').next().unwrap_or("");
        let title = decode_plus_utf8(slug);
        if title.len() < 4 {
            continue;
        }
        let snippet = if card_text.len() >= 12 {
            format!("BeWeB (Chiesa Cattolica Italiana) — {title} | {card_text}")
        } else {
            format!("BeWeB (Chiesa Cattolica Italiana) — {title}")
        };
        out.push(RawHit::simple(clean_url, title, snippet, None));
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn extract_core_heritage_terms(query: &str, max_terms: usize) -> Vec<String> {
    const STOP: &[&str] = &[
        "de",
        "del",
        "de la",
        "da",
        "do",
        "dos",
        "das",
        "di",
        "la",
        "el",
        "los",
        "las",
        "les",
        "els",
        "dels",
        "en",
        "a",
        "al",
        "y",
        "e",
        "i",
        "o",
        "dins",
        "d'en",
        "l'església",
        "l'esglesia",
        "església",
        "esglesia",
        "iglesia",
        "igreja",
        "igrexa",
        "ermita",
        "ermida",
        "capella",
        "capilla",
        "capela",
        "parròquia",
        "parroquia",
        "santa",
        "sant",
        "san",
        "santo",
        "maria",
        "portada",
        "romànica",
        "romanica",
        "castell",
        "castillo",
        "castelo",
        "torre",
        "pont",
        "puente",
        "ponte",
        "casa",
        "palau",
        "palacio",
        "escadas",
        "escadaria",
        "rua",
        "calle",
        "carrer",
        "plaza",
        "plaça",
        "praça",
        "praza",
        "playa",
        "praia",
        "platja",
        "jardim",
        "jardin",
        "jardín",
        "parque",
        "parc",
        "museo",
        "museu",
    ];
    let norm = crate::query_utils::extract_parent_monument_query(query)
        .unwrap_or_else(|| query.to_string());
    norm.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-'))
        .filter(|w| w.chars().count() >= 3)
        .filter(|w| !STOP.contains(&w.to_lowercase().as_str()))
        .take(max_terms)
        .map(ToString::to_string)
        .collect()
}

async fn query_catalunya_medieval(client: &Client, query: &str, limit: usize) -> Vec<RawHit> {
    let fetch = |q_str: String| {
        let client = client.clone();
        async move {
            let fut = async {
                let resp = client
                    .get("https://www.catalunyamedieval.es/")
                    .query(&[("s", q_str.as_str())])
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let html = resp.text().await.ok()?;
                Some(parse_catalunya_medieval_html(&html, limit))
            };
            tokio::time::timeout(Duration::from_millis(1_500), fut)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        }
    };

    let core = extract_core_heritage_terms(query, 3);
    let q1 = if !core.is_empty() {
        core[..core.len().min(2)].join(" ")
    } else {
        query.to_string()
    };
    let first = fetch(q1.clone()).await;
    if !first.is_empty() {
        return first;
    }
    if core.len() >= 2 {
        return fetch(core[0].clone()).await;
    }
    Vec::new()
}

fn parse_catalunya_medieval_html(html: &str, limit: usize) -> Vec<RawHit> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    while let Some(pos) = rest.find("class=\"cm-content-li\"") {
        rest = &rest[pos + 21..];
        let block_end = rest.find("</li>").unwrap_or(rest.len().min(2_500));
        let block = &rest[..block_end];
        rest = &rest[block_end..];

        let Some(t_pos) = block.find("class=\"cm-post-title\"") else {
            continue;
        };
        let t_slice = &block[t_pos..];
        let Some(h_pos) = t_slice.find("href=\"") else {
            continue;
        };
        let after_href = &t_slice[h_pos + 6..];
        let Some(h_end) = after_href.find('"') else {
            continue;
        };
        let url = after_href[..h_end].to_string();
        if !url.starts_with("https://www.catalunyamedieval.es/") || !seen.insert(url.clone()) {
            continue;
        }
        let after_gt = match after_href[h_end..].find('>') {
            Some(g) => &after_href[h_end + g + 1..],
            None => continue,
        };
        let title_raw = after_gt.split("</a>").next().unwrap_or("");
        let title = strip_html_tags(title_raw);
        if title.len() < 3 {
            continue;
        }
        let mut snippet_parts = Vec::new();
        if let Some(o_pos) = block.find("class=\"cm-post-other-names\"") {
            let o_raw = block[o_pos..].split("</p>").next().unwrap_or("");
            let o_clean = strip_html_tags(o_raw);
            if !o_clean.is_empty() {
                snippet_parts.push(o_clean);
            }
        }
        if let Some(e_pos) = block.find("class=\"cm-post-excerpt\"") {
            let e_raw = block[e_pos..].split("</p>").next().unwrap_or("");
            let e_clean = strip_html_tags(e_raw);
            if !e_clean.is_empty() {
                snippet_parts.push(e_clean);
            }
        }
        let mut images = Vec::new();
        if let Some(img_pos) = block.find("class=\"cm-content-img\"") {
            if let Some(src_pos) = block[img_pos..].find("src=\"https://") {
                let s_after = &block[img_pos + src_pos + 5..];
                if let Some(s_end) = s_after.find('"') {
                    images.push(s_after[..s_end].to_string());
                }
            }
        }
        let snippet = if snippet_parts.is_empty() {
            format!("Catalunya Medieval: {title}")
        } else {
            format!(
                "Catalunya Medieval: {}",
                snippet_parts
                    .join(" | ")
                    .chars()
                    .take(340)
                    .collect::<String>()
            )
        };
        out.push(RawHit {
            url,
            title,
            snippet,
            published_at: None,
            social: None,
            place: (!images.is_empty()).then_some(PlaceMetadata {
                images,
                ..PlaceMetadata::default()
            }),
        });
        if out.len() >= limit {
            break;
        }
    }
    out
}

async fn query_enciclopedia_cat(client: &Client, query: &str, limit: usize) -> Vec<RawHit> {
    let fetch = |q_str: String| {
        let client = client.clone();
        async move {
            let fut = async {
                let resp = client
                    .get("https://www.enciclopedia.cat/cerca/gec")
                    .query(&[("search_api_fulltext", q_str.as_str())])
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let html = resp.text().await.ok()?;
                Some(parse_enciclopedia_cat_html(&html, limit))
            };
            tokio::time::timeout(Duration::from_millis(1_500), fut)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        }
    };

    let localized = crate::query_utils::localize_place_query_for_lang(query, "ca");
    let core = extract_core_heritage_terms(&localized, 3);
    let q1 = if !core.is_empty() {
        core[..core.len().min(2)].join(" ")
    } else {
        localized
    };
    let first = fetch(q1).await;
    if !first.is_empty() {
        return first;
    }
    if core.len() >= 2 {
        return fetch(core[0].clone()).await;
    }
    Vec::new()
}

fn parse_enciclopedia_cat_html(html: &str, limit: usize) -> Vec<RawHit> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    while let Some(pos) = rest.find("class=\"views-row\"") {
        rest = &rest[pos + 17..];
        let next_row = rest
            .find("class=\"views-row\"")
            .unwrap_or(rest.len().min(3_000));
        let block = &rest[..next_row];

        let Some(h2_pos) = block.find("<h2>") else {
            continue;
        };
        let h2_block = block[h2_pos..].split("</h2>").next().unwrap_or("");
        let Some(href_pos) = h2_block.find("href=\"/") else {
            continue;
        };
        let after_href = &h2_block[href_pos + 6..];
        let Some(h_end) = after_href.find('"') else {
            continue;
        };
        let rel = &after_href[..h_end];
        if !(rel.starts_with("/catalunya-romanica/")
            || rel.starts_with("/gran-enciclopedia-catalana/")
            || rel.starts_with("/ec-gec/")
            || rel.starts_with("/art-gotic-catalunya/"))
        {
            continue;
        }
        let full_url = format!("https://www.enciclopedia.cat{rel}");
        if !seen.insert(full_url.clone()) {
            continue;
        }
        let title = strip_html_tags(h2_block);
        if title.len() < 3 {
            continue;
        }
        let body_txt = block
            .find("views-field-body")
            .map(|p| {
                let slice = &block[p..block.len().min(p + 900)];
                let inner = slice.find('>').map(|g| &slice[g + 1..]).unwrap_or(slice);
                strip_html_tags(inner).chars().take(280).collect::<String>()
            })
            .unwrap_or_default();
        let source_tag = if rel.starts_with("/catalunya-romanica/") {
            "Catalunya Romànica (enciclopedia.cat)"
        } else {
            "Gran Enciclopèdia Catalana (enciclopedia.cat)"
        };
        let snippet = if body_txt.len() >= 12 {
            format!("{source_tag}: {body_txt}")
        } else {
            format!("{source_tag}: {title}")
        };
        out.push(RawHit::simple(full_url, title, snippet, None));
        if out.len() >= limit {
            break;
        }
    }
    out
}

#[derive(Deserialize)]
struct DocomomoRendered {
    #[serde(default)]
    rendered: String,
}

#[derive(Deserialize)]
struct DocomomoItem {
    link: String,
    title: DocomomoRendered,
    #[serde(default)]
    excerpt: Option<DocomomoRendered>,
}

async fn query_docomomo_iberico(client: &Client, query: &str, limit: usize) -> Vec<RawHit> {
    let fetch = |q_str: String| {
        let client = client.clone();
        async move {
            let fut = async {
                let resp = client
                    .get("https://docomomoiberico.com/wp-json/wp/v2/edificios")
                    .query(&[
                        ("search", q_str.as_str()),
                        ("per_page", &limit.to_string()),
                        ("_fields", "title,link,excerpt"),
                    ])
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let text = resp.text().await.ok()?;
                Some(parse_docomomo_json(&text, limit))
            };
            tokio::time::timeout(Duration::from_millis(2_600), fut)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        }
    };

    // WordPress search is strict AND across all words: use core distinctive words first so
    // "Iglesia de los Misioneros Claretianos Segovia" immediately matches
    // "Iglesia de los Padres Misioneros Claretianos".
    let core = extract_core_heritage_terms(query, 3);
    let q1 = if core.len() >= 2 {
        core[..2].join(" ")
    } else if !core.is_empty() {
        core[0].clone()
    } else {
        query.to_string()
    };
    let first = fetch(q1).await;
    if !first.is_empty() {
        return first;
    }
    if core.len() >= 2 {
        return fetch(core[0].clone()).await;
    }
    Vec::new()
}

fn parse_docomomo_json(json_str: &str, limit: usize) -> Vec<RawHit> {
    let Ok(items) = serde_json::from_str::<Vec<DocomomoItem>>(json_str) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter(|i| i.link.starts_with("http://") || i.link.starts_with("https://"))
        .take(limit)
        .map(|i| {
            let title = strip_html_tags(&i.title.rendered);
            let excerpt = i
                .excerpt
                .as_ref()
                .map(|e| strip_html_tags(&e.rendered))
                .unwrap_or_default();
            let snippet = if excerpt.len() >= 12 {
                format!(
                    "Fundación Docomomo Ibérico: {}",
                    excerpt.chars().take(300).collect::<String>()
                )
            } else {
                format!("Fundación Docomomo Ibérico (arquitectura moderna ibérica): {title}")
            };
            RawHit::simple(i.link, title, snippet, None)
        })
        .collect()
}

async fn query_allaboutportugal(client: &Client, query: &str, limit: usize) -> Vec<RawHit> {
    let fetch = |q_str: String| {
        let client = client.clone();
        async move {
            let fut = async {
                let resp = client
                    .get("https://www.allaboutportugal.pt/pt/explore/")
                    .query(&[("q", q_str.as_str())])
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let html = resp.text().await.ok()?;
                Some(parse_allaboutportugal_html(&html, limit))
            };
            tokio::time::timeout(Duration::from_millis(1_400), fut)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        }
    };

    // Strip comma-separated parish tails & localize into Portuguese
    let base = query
        .split_once(',')
        .map(|(b, _)| b.trim())
        .unwrap_or(query);
    let pt_q = crate::query_utils::localize_place_query_for_lang(base, "pt");
    let first = fetch(pt_q.clone()).await;
    if !first.is_empty() {
        return first;
    }
    let words: Vec<&str> = pt_q.split_whitespace().collect();
    if words.len() >= 4 {
        let shorter = words[..words.len() - 1].join(" ");
        return fetch(shorter).await;
    }
    Vec::new()
}

fn parse_allaboutportugal_html(html: &str, limit: usize) -> Vec<RawHit> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = html;
    while let Some(pos) = rest.find("class=\"item\"") {
        rest = &rest[pos + 12..];
        let next_item = rest.find("class=\"item\"").unwrap_or(rest.len().min(1_800));
        let block = &rest[..next_item];

        let Some(h3_pos) = block.find("<h3>") else {
            continue;
        };
        let h3_block = block[h3_pos..].split("</h3>").next().unwrap_or("");
        let Some(href_pos) = h3_block.find("href=\"/pt/") else {
            continue;
        };
        let after_href = &h3_block[href_pos + 6..];
        let Some(h_end) = after_href.find('"') else {
            continue;
        };
        let rel = &after_href[..h_end];
        if rel.starts_with("/pt/explore") {
            continue;
        }
        let full_url = format!("https://www.allaboutportugal.pt{rel}");
        if !seen.insert(full_url.clone()) {
            continue;
        }
        let title = strip_html_tags(h3_block);
        if title.len() < 3 {
            continue;
        }
        let city = rel
            .trim_start_matches("/pt/")
            .split('/')
            .next()
            .unwrap_or("")
            .replace('-', " ");
        let cats = block
            .find("poi-supercategories")
            .map(|p| {
                let ul = block[p..].split("</ul>").next().unwrap_or("");
                strip_html_tags(ul)
            })
            .unwrap_or_default();
        let snippet = format!(
            "All About Portugal ({city}) — {title}{}",
            if cats.is_empty() {
                String::new()
            } else {
                format!(" | {cats}")
            }
        );
        out.push(RawHit::simple(full_url, title, snippet, None));
        if out.len() >= limit {
            break;
        }
    }
    out
}

async fn query_sorapedia_eus(client: &Client, query: &str, limit: usize) -> Vec<RawHit> {
    let fetch = |q_str: String| {
        let client = client.clone();
        async move {
            let fut = async {
                let resp = client
                    .get("https://www.sorapedia.eus/api.php")
                    .query(&[
                        ("action", "query"),
                        ("list", "search"),
                        ("srsearch", q_str.as_str()),
                        ("srlimit", &limit.to_string()),
                        ("format", "json"),
                    ])
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let text = resp.text().await.ok()?;
                Some(parse_sorapedia_json(&text, limit))
            };
            tokio::time::timeout(Duration::from_millis(1_200), fut)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        }
    };

    let first = fetch(query.to_string()).await;
    if !first.is_empty() {
        return first;
    }
    // Strip town-gentilic prefix/suffix (e.g. "Soraluzeko Batzokia Soraluze" -> "Batzokia")
    let words: Vec<&str> = query
        .split_whitespace()
        .filter(|w| !w.to_lowercase().ends_with("ko") && !w.eq_ignore_ascii_case("soraluze"))
        .collect();
    if let Some(lead) = words.first() {
        if lead.chars().count() >= 4 {
            return fetch((*lead).to_string()).await;
        }
    }
    Vec::new()
}

fn parse_sorapedia_json(json_str: &str, limit: usize) -> Vec<RawHit> {
    let Ok(parsed) = serde_json::from_str::<CommonsSearchResp>(json_str) else {
        return Vec::new();
    };
    parsed
        .query
        .map(|q| q.search)
        .unwrap_or_default()
        .into_iter()
        .take(limit)
        .map(|item| {
            let encoded = utf8_percent_encode(&item.title.replace(' ', "_"), PATH_SET).to_string();
            let url = format!("https://www.sorapedia.eus/wiki/{encoded}");
            let snippet = strip_html_tags(&item.snippet);
            RawHit::simple(
                url,
                item.title.clone(),
                if snippet.is_empty() {
                    format!("Sorapedia (Soraluze, Euskal Herria): {}", item.title)
                } else {
                    format!("Sorapedia (Soraluze, Euskal Herria): {snippet}")
                },
                None,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beweb_cards_are_cut_between_characters() {
        let url = "https://www.beweb.chiesacattolica.it/edificidiculto/edificio/1/San+Siro";
        // The cut falls inside one of two consecutive offsets of a two-byte letter.
        for spaces in ["", " "] {
            let html = format!("<a href=\"{url}\">{spaces}{}</a>", "è".repeat(400));
            let hits = parse_beweb_html(&html, 5);
            assert_eq!(hits.len(), 1);
            assert!(
                hits[0].snippet.contains("San Siro | "),
                "{}",
                hits[0].snippet
            );
        }
    }

    #[test]
    fn nearcoord_pages_merge_nearest_first() {
        let tight: CommonsNearResp = serde_json::from_str(
            r#"{"query":{"pages":[
                {"title":"File:B.jpg","coordinates":[{"lat":41.1,"lon":2.1,"dist":30.5}]},
                {"title":"Category:A","coordinates":[{"lat":41.1,"lon":2.1,"dist":4.4}]},
                {"title":"File:NoCoords.jpg"}
            ]}}"#,
        )
        .unwrap();
        let wide: CommonsNearResp = serde_json::from_str(
            r#"{"query":{"pages":[
                {"title":"File:B.jpg","coordinates":[{"lat":41.1,"lon":2.1,"dist":30.5}]},
                {"title":"File:C.jpg","coordinates":[{"lat":41.1,"lon":2.1,"dist":120.0}]}
            ]}}"#,
        )
        .unwrap();
        assert_eq!(nearest_commons_pages_count(std::slice::from_ref(&tight)), 2);
        let titles: Vec<String> = nearest_commons_pages(vec![tight, wide], 3)
            .into_iter()
            .map(|h| h.title)
            .collect();
        assert_eq!(titles, ["Category:A", "File:B.jpg", "File:C.jpg"]);
        // An error answer (e.g. search too busy) is just empty.
        let busy: CommonsNearResp =
            serde_json::from_str(r#"{"error":{"code":"cirrussearch-too-busy-error"}}"#).unwrap();
        assert!(nearest_commons_pages(vec![busy], 4).is_empty());
    }

    #[test]
    fn commons_text_fallbacks_keep_their_priority_order() {
        let q = "Parròquia Sant Miquel de Batea Terra Alta Tarragona";
        let f = commons_text_fallbacks(q);
        assert!(!f.is_empty());
        assert!(f.iter().all(|x| x != q));
        let lead3 = "Parròquia Sant Miquel".to_string();
        assert_eq!(f.last(), Some(&lead3));
        assert!(commons_text_fallbacks("Alhambra").is_empty());
    }

    #[test]
    fn detects_galicia_and_parses_wp_rss() {
        assert!(is_galicia_area(
            Some(GeoNear {
                lat: 43.15,
                lon: -7.68,
                radius_km: 5.0
            }),
            "Casa Museo Víctor Corral"
        ));
        assert!(!is_galicia_area(
            Some(GeoNear {
                lat: 55.86,
                lon: -4.25,
                radius_km: 5.0
            }),
            "St Joachim Church Glasgow"
        ));

        let rss = r#"<rss><channel><item>
            <title>Casa Museo Víctor Corral</title>
            <link>https://patrimoniogalego.net/index.php/1234/casa-museo-victor-corral/</link>
            <description><![CDATA[<p>Esculturas de Víctor Corral en Baamonde, Begonte.</p>]]></description>
        </item></channel></rss>"#;
        let hits = parse_wp_rss(rss, 5);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.contains("Baamonde, Begonte"));
    }

    #[test]
    fn parses_scotlands_churches_megalithic_and_beweb_registries() {
        let wp_json = r#"[{"id":2185,"title":"Skelmorlie &#038; Wemyss Bay Church","url":"https://www.scotlandschurchestrust.org.uk/church/skelmorlie-wemyss-bay-church/"}]"#;
        let sc = parse_scotlands_churches_json(wp_json, 4);
        assert_eq!(sc.len(), 1);
        assert_eq!(sc[0].title, "Skelmorlie & Wemyss Bay Church");

        let mega_html = r#"<h6 class="card-title mb-1"><a href="article.php?sid=429"><mark>Ballinaby</mark></a>. Stone Row / Alignment in Isle of Islay</h6>"#;
        let mg = parse_megalithic_html(mega_html, 4);
        assert_eq!(mg.len(), 1);
        assert_eq!(
            mg[0].url,
            "https://www.megalithic.co.uk/article.php?sid=429"
        );
        assert_eq!(mg[0].title, "Ballinaby");

        let beweb_html = r#"<a href="https://www.beweb.chiesacattolica.it/edificidiculto/edificio/15082/Chiesa+di+Santa+Maria+Ausiliatrice#action=ricerca">"#;
        let bw = parse_beweb_html(beweb_html, 4);
        assert_eq!(bw.len(), 1);
        assert_eq!(
            bw[0].url,
            "https://www.beweb.chiesacattolica.it/edificidiculto/edificio/15082/Chiesa+di+Santa+Maria+Ausiliatrice"
        );
        assert_eq!(bw[0].title, "Chiesa di Santa Maria Ausiliatrice");
    }

    #[test]
    fn parses_fase_c_iberian_and_regional_registries() {
        let cm_html = r#"<li class="cm-content-li" data-cm-building="35933"><div class="cm-content-img"><a href="https://www.catalunyamedieval.es/esglesia-del-carme-de-periques-puig-reig-bergueda/"><img src="https://www.catalunyamedieval.es/wp-content/uploads/01.jpg"/></a></div><div class="cm-post-header"><h2 class="cm-post-title"><a href="https://www.catalunyamedieval.es/esglesia-del-carme-de-periques-puig-reig-bergueda/" rel="bookmark">Església del Carme de Periques</a></h2></div><p class="cm-post-other-names"><span>Altres noms:</span> Església de Santa Maria de Periques</p><p class="cm-post-excerpt">A les afores de Puig-reig.</p></li>"#;
        let cm = parse_catalunya_medieval_html(cm_html, 4);
        assert_eq!(cm.len(), 1);
        assert_eq!(cm[0].title, "Església del Carme de Periques");
        assert!(cm[0].snippet.contains("Santa Maria de Periques"));
        assert_eq!(cm[0].place.as_ref().map(|p| p.images.len()).unwrap_or(0), 1);

        let ec_html = r#"<div class="views-row"><h2><a href="/catalunya-romanica/santa-maria-de-periques-puig-reig" hreflang="ca">Santa Maria de Periques (Puig-reig)</a></h2><div class="views-field views-field-body">Aquesta església romànica es troba vora el poble de Puig-reig.</div></div>"#;
        let ec = parse_enciclopedia_cat_html(ec_html, 4);
        assert_eq!(ec.len(), 1);
        assert_eq!(
            ec[0].url,
            "https://www.enciclopedia.cat/catalunya-romanica/santa-maria-de-periques-puig-reig"
        );
        assert!(ec[0].snippet.contains("Catalunya Romànica"));

        let doco_json = r#"[{"link":"https://docomomoiberico.com/edificios/iglesia-de-los-padres-misioneros-claretianos/","title":{"rendered":"Iglesia de los Padres Misioneros Claretianos"}}]"#;
        let dc = parse_docomomo_json(doco_json, 4);
        assert_eq!(dc.len(), 1);
        assert_eq!(dc[0].title, "Iglesia de los Padres Misioneros Claretianos");

        let pt_html = r#"<div class="item"><div class="info"><h3><a href="/pt/porto/atividades-de-passeio/escadaria-da-rua-da-madeira">Escadaria da Rua da Madeira</a></h3><ul class="poi-supercategories"><li>património</li></ul></div></div>"#;
        let pt = parse_allaboutportugal_html(pt_html, 4);
        assert_eq!(pt.len(), 1);
        assert_eq!(
            pt[0].url,
            "https://www.allaboutportugal.pt/pt/porto/atividades-de-passeio/escadaria-da-rua-da-madeira"
        );
        assert!(pt[0].snippet.contains("porto"));

        let sora_json =
            r#"{"query":{"search":[{"title":"Batzokia (eu)","snippet":"Soraluzeko batzokia"}]}}"#;
        let sr = parse_sorapedia_json(sora_json, 4);
        assert_eq!(sr.len(), 1);
        assert_eq!(sr[0].url, "https://www.sorapedia.eus/wiki/Batzokia_(eu)");
    }
}
