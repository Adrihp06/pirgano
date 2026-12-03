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
        let cleaned = strip_country_words(&strip_search_operators(&q.query));
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }

        let want_galego = is_galicia_area(q.near, &cleaned);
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

        let (galego_hits, geo_hits, text_hits) = tokio::join!(galego_fut, geo_fut, text_fut);

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for batch in [galego_hits, geo_hits, text_hits] {
            for h in batch {
                if seen.insert(h.url.clone()) {
                    out.push(h);
                }
            }
        }
        out.truncate(q.limit.clamp(3, 8));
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
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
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
}
