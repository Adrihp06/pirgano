use crate::providers::{ProviderQuery, RawHit, SearchProvider, strip_search_operators};
use async_trait::async_trait;
use krill_core::{GeoNear, PlaceMetadata, Result};
use krill_fetch::extract::parse_date_flexible;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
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
    #[serde(default)]
    geosearch: Vec<CommonsGeoHit>,
}

#[derive(Deserialize)]
struct CommonsSearchHit {
    title: String,
    #[serde(default)]
    snippet: String,
}

#[derive(Deserialize)]
struct CommonsGeoHit {
    title: String,
    lat: f64,
    lon: f64,
    #[serde(default)]
    dist: f64,
}

fn is_galicia_area(near: Option<GeoNear>, query: &str) -> bool {
    if let Some(n) = near {
        if (41.75..=43.85).contains(&n.lat) && (-9.40..=-6.70).contains(&n.lon) {
            return true;
        }
    }
    let ql = query.to_ascii_lowercase();
    [
        "galicia", "galego", "lugo", "coruña", "coruna", "ourense", "orense", "pontevedra",
        "begonte", "santiago de compostela", "vigo", "ferrol", "betanzos", "ribadeo", "cambados",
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
    ["scotland", "edinburgh", "glasgow", "aberdeen", "inverness", "argyll", "islay", "orkney", "perth", "ayrshire"]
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
        || ["united kingdom", "england", "wales", "ireland", "cornwall", "yorkshire"]
            .iter()
            .any(|k| query.to_ascii_lowercase().contains(k))
}

fn is_italy_area(near: Option<GeoNear>, query: &str) -> bool {
    if let Some(n) = near {
        if (36.50..=47.15).contains(&n.lat) && (6.60..=18.60).contains(&n.lon) {
            return true;
        }
    }
    let ql = query.to_ascii_lowercase();
    ["italia", "italy", "milano", "roma", "venezia", "firenze", "torino", "napoli", "lombardia", "piemonte", "toscana"]
        .iter()
        .any(|k| ql.contains(k))
}

fn has_uk_church_cue(query: &str) -> bool {
    let ql = format!(" {} ", query.to_ascii_lowercase());
    [" church ", " kirk ", " abbey ", " chapel ", " cathedral ", " priory ", " parish ", " st ", " saint ", " all saints "]
        .iter()
        .any(|k| ql.contains(k))
}

fn has_megalith_cue(query: &str) -> bool {
    let ql = format!(" {} ", query.to_ascii_lowercase());
    [
        " cairn ", " stone circle ", " standing stone", " menhir", " dolmen ", " tomb ",
        " chambered ", " broch ", " henge ", " barrow ", " crannog ", " megalith", " stone row ",
        " cist ", " ring ", " stones ",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn has_italy_church_cue(query: &str) -> bool {
    let ql = format!(" {} ", query.to_ascii_lowercase());
    [
        " chiesa ", " parrocchia ", " santuario ", " cappella ", " basilica ", " duomo ",
        " oratorio ", " abbazia ", " convento ", " monastero ", " pieve ", " san ", " santa ",
        " santo ", " madonna ", " maria ",
    ]
    .iter()
    .any(|k| ql.contains(k))
}

fn strip_country_words(q: &str) -> String {
    const DROP: &[&str] = &[
        "spain", "españa", "espana", "portugal", "italy", "italia", "scotland", "escocia",
        "uk", "united", "kingdom", "reino", "unido", "states", "estados", "unidos", "england",
        "wales", "france", "francia", "germany", "alemania", "japan", "japón", "japon",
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
        let normalized = crate::query_utils::normalize_place_abbreviations(&strip_search_operators(&q.query));
        let cleaned = strip_country_words(&normalized);
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }

        let want_galego = is_galicia_area(q.near, &cleaned);
        let want_scot_church = is_scotland_area(q.near, &q.query) && has_uk_church_cue(&cleaned);
        let want_megalith = is_uk_ireland_area(q.near, &q.query) && has_megalith_cue(&cleaned);
        let want_beweb = is_italy_area(q.near, &q.query) && has_italy_church_cue(&cleaned);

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

        let (galego_hits, scot_hits, mega_hits, beweb_hits, geo_hits, text_hits) = tokio::join!(
            galego_fut,
            scot_church_fut,
            megalith_fut,
            beweb_fut,
            geo_fut,
            text_fut
        );

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for batch in [
            scot_hits,
            mega_hits,
            beweb_hits,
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
        out.truncate(q.limit.clamp(3, 10));
        Ok(out)
    }
}

fn strip_generic_place_type_words(q: &str) -> String {
    const GENERIC: &[&str] = &[
        "parròquia", "parroquia", "església", "esglesia", "iglesia", "capella", "capilla",
        "ermita", "chiesa", "igreja", "church", "residenza", "palazzo", "castello", "castillo",
        "museo", "museu", "museum", "casa", "parc", "parque", "jardim", "jardin", "jardín",
        "de", "del", "de la", "da", "do", "di", "d'",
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
    // Fallback 1: strip comma-separated multi-word parish tail
    // (e.g. "Jardim Antero de Figueiredo Aldoar, Foz do Douro e Nevogilde" -> "Jardim Antero de Figueiredo")
    if let Some((before, after)) = query.split_once(',') {
        let bw: Vec<&str> = before.split_whitespace().collect();
        let aw: Vec<&str> = after.split_whitespace().collect();
        if bw.len() >= 3 && aw.len() >= 2 {
            let lead = bw[..bw.len() - 1].join(" ");
            let res = query_commons_text_once(client, &lead, limit).await;
            if !res.is_empty() {
                return res;
            }
        }
    }
    // Fallback 2: strip generic leading place-type words ("Parròquia Sant Miquel Batea" -> "Sant Miquel Batea")
    let simplified = strip_generic_place_type_words(query);
    if !simplified.is_empty() && simplified != query {
        let res = query_commons_text_once(client, &simplified, limit).await;
        if !res.is_empty() {
            return res;
        }
    }
    // Fallback 3: for long multi-word queries (>= 5 words, e.g. with civil parish), try leading 3 words
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.len() >= 5 {
        let lead3 = words[..3].join(" ");
        return query_commons_text_once(client, &lead3, limit).await;
    }
    Vec::new()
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

async fn query_commons_geo(client: &Client, near: GeoNear, limit: usize) -> Vec<RawHit> {
    let radius_m = ((near.clamped_radius_km() * 1000.0).round() as u32).clamp(150, 500);
    let coord = format!("{:.6}|{:.6}", near.lat, near.lon);
    let fut = async {
        let resp = client
            .get("https://commons.wikimedia.org/w/api.php")
            .query(&[
                ("action", "query"),
                ("list", "geosearch"),
                ("gscoord", coord.as_str()),
                ("gsradius", &radius_m.to_string()),
                ("gsnamespace", "14|6|0"),
                ("gslimit", &limit.to_string()),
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

    let Some(parsed) = tokio::time::timeout(Duration::from_millis(1_700), fut)
        .await
        .ok()
        .flatten()
    else {
        return Vec::new();
    };

    parsed
        .query
        .map(|q| q.geosearch)
        .unwrap_or_default()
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
                "casa" | "museo" | "de" | "del" | "da" | "do" | "iglesia" | "igrexa" | "capela"
                    | "ponte" | "castelo" | "castillo" | "torre" | "parroquia" | "pazo" | "cruceiro"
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
                let txt = e.unescape().map(|s| s.trim().to_string()).unwrap_or_default();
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
                    "menhir" | "menhire" | "von" | "the" | "and" | "stone" | "stones" | "circle"
                        | "standing" | "cairn" | "tomb" | "clyde" | "chambered" | "dolmen"
                        | "broch" | "henge" | "barrow" | "row" | "castle" | "garden" | "gardens"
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
        let card_slice = &after[end..after.len().min(end + 600)];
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(mg[0].url, "https://www.megalithic.co.uk/article.php?sid=429");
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
}
