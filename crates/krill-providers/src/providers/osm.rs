use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use futures::stream::{self, StreamExt};
use governor::clock::DefaultClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use krill_core::{KrillError, Result};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::Arc;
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

const COUNTRY_SUFFIXES: &[&str] = &[
    "españa", "espana", "spain", "italia", "italy", "france", "francia", "germany", "alemania",
    "portugal", "japan", "japón", "japon", "uk", "united kingdom", "usa", "united states",
];

/// OpenStreetMap POI provider powered by **Photon** (Komoot's open-source fuzzy OSM search, ~150ms,
/// zero keys) + **OSM 0.6 element tag hydration** (`website`, `opening_hours`, `phone`, `addr:*`,
/// linked `wikipedia` article & `wikidata`) + non-blocking Nominatim fallback.
pub struct OsmNominatimProvider {
    client: Client,
    nominatim_limiter: Arc<RateLimiter<NotKeyed, InMemoryState, DefaultClock>>,
}

impl OsmNominatimProvider {
    pub fn new(client: Client) -> Self {
        let quota = Quota::with_period(Duration::from_millis(1_100))
            .expect("valid period")
            .allow_burst(NonZeroU32::new(1).unwrap());
        Self {
            client,
            nominatim_limiter: Arc::new(RateLimiter::direct(quota)),
        }
    }
}

#[derive(Deserialize)]
struct PhotonResp {
    #[serde(default)]
    features: Vec<PhotonFeature>,
}

#[derive(Deserialize)]
struct PhotonFeature {
    #[serde(default)]
    geometry: Option<PhotonGeom>,
    #[serde(default)]
    properties: PhotonProps,
}

#[derive(Deserialize)]
struct PhotonGeom {
    #[serde(default)]
    coordinates: Vec<f64>,
}

#[derive(Deserialize, Default)]
struct PhotonProps {
    #[serde(default)]
    osm_type: Option<String>,
    #[serde(default)]
    osm_id: Option<u64>,
    #[serde(default)]
    osm_key: Option<String>,
    #[serde(default)]
    osm_value: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    street: Option<String>,
    #[serde(default)]
    housenumber: Option<String>,
    #[serde(default)]
    postcode: Option<String>,
    #[serde(default)]
    city: Option<String>,
    #[serde(default)]
    county: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    country: Option<String>,
}

#[derive(Deserialize)]
struct OsmElementResp {
    #[serde(default)]
    elements: Vec<OsmElement>,
}

#[derive(Deserialize)]
struct OsmElement {
    #[serde(default)]
    tags: HashMap<String, String>,
}

#[derive(Deserialize)]
struct NominatimPlace {
    #[serde(default)]
    osm_type: Option<String>,
    #[serde(default)]
    osm_id: Option<u64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(rename = "type", default)]
    place_type: Option<String>,
    #[serde(default)]
    lat: Option<String>,
    #[serde(default)]
    lon: Option<String>,
    #[serde(default)]
    extratags: Option<HashMap<String, String>>,
}

#[async_trait]
impl SearchProvider for OsmNominatimProvider {
    fn name(&self) -> &'static str {
        "osm"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let limit = q.limit.clamp(1, 6);
        let variants = build_poi_query_variants(&q.query);

        // 1. Fast fuzzy search via Photon (open-source OSM geocoder, zero keys).
        // Query up to 2 cleaned variants in parallel (bounded 650 ms each) and filter/rank
        // candidates by name + locality overlap so geocoder drift is rejected cleanly.
        let variant_results: Vec<Vec<PhotonFeature>> = stream::iter(variants.iter().take(2).cloned())
            .map(|v| async move {
                self.query_photon(&v, 10)
                    .await
                    .map(|found| filter_and_rank_photon(&q.query, found))
                    .unwrap_or_default()
            })
            .buffered(2)
            .collect()
            .await;

        let features: Vec<PhotonFeature> = variant_results
            .into_iter()
            .find(|v| !v.is_empty())
            .unwrap_or_default();

        if !features.is_empty() {
            // Hydrate top 3 OSM elements in parallel via official OSM 0.6 REST API to get
            // verified `website`, `opening_hours`, `phone`, `wikipedia`, `wikidata`, `addr:*`.
            // Use `buffered(3)` to preserve relevance ranking order.
            let top: Vec<PhotonFeature> = features.into_iter().take(limit.min(4)).collect();
            let hydrated: Vec<Vec<RawHit>> = stream::iter(top.into_iter().enumerate())
                .map(|(idx, feat)| async move {
                    let tags = if idx < 3 {
                        self.fetch_osm_tags(&feat.properties).await.unwrap_or_default()
                    } else {
                        HashMap::new()
                    };
                    photon_feature_to_hits(feat, tags)
                })
                .buffered(3)
                .collect()
                .await;

            let hits: Vec<RawHit> = hydrated.into_iter().flatten().take(limit + 2).collect();
            if !hits.is_empty() {
                return Ok(hits);
            }
        }

        // 2. Non-blocking, time-bounded fallback to Nominatim (if Photon missed)
        if self.nominatim_limiter.check().is_err() {
            return Ok(Vec::new());
        }
        let nom_q = variants.first().map(String::as_str).unwrap_or(&q.query);
        Ok(self
            .query_nominatim(nom_q, &q.lang, limit)
            .await
            .unwrap_or_default())
    }
}

impl OsmNominatimProvider {
    async fn query_photon(&self, query: &str, limit: usize) -> Result<Vec<PhotonFeature>> {
        let fut = async {
            let resp = self
                .client
                .get("https://photon.komoot.io/api/")
                .query(&[("q", query), ("limit", &limit.to_string())])
                .send()
                .await
                .map_err(|e| KrillError::Provider {
                    provider: "osm".into(),
                    message: e.to_string(),
                })?;

            if !resp.status().is_success() {
                return Err(KrillError::Provider {
                    provider: "osm".into(),
                    message: format!("photon HTTP {}", resp.status()),
                });
            }
            let body: PhotonResp = resp.json().await.map_err(|e| KrillError::Provider {
                provider: "osm".into(),
                message: format!("photon decode: {e}"),
            })?;
            Ok(body.features)
        };

        tokio::time::timeout(Duration::from_millis(650), fut)
            .await
            .map_err(|_| KrillError::Provider {
                provider: "osm".into(),
                message: "photon timeout".into(),
            })?
    }

    async fn fetch_osm_tags(&self, props: &PhotonProps) -> Option<HashMap<String, String>> {
        let osm_type = match props.osm_type.as_deref()? {
            "N" | "node" => "node",
            "W" | "way" => "way",
            "R" | "relation" => "relation",
            _ => return None,
        };
        let id = props.osm_id?;
        let url = format!("https://api.openstreetmap.org/api/0.6/{osm_type}/{id}.json");
        let fut = async {
            let resp = self.client.get(&url).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let body: OsmElementResp = resp.json().await.ok()?;
            body.elements.into_iter().next().map(|e| e.tags)
        };
        tokio::time::timeout(Duration::from_millis(550), fut)
            .await
            .ok()
            .flatten()
    }

    async fn query_nominatim(
        &self,
        query: &str,
        lang: &str,
        limit: usize,
    ) -> Result<Vec<RawHit>> {
        let limit_s = limit.to_string();
        let fut = async {
            let resp = self
                .client
                .get("https://nominatim.openstreetmap.org/search")
                .header("Accept-Language", lang)
                .query(&[
                    ("q", query),
                    ("format", "jsonv2"),
                    ("extratags", "1"),
                    ("addressdetails", "1"),
                    ("limit", limit_s.as_str()),
                ])
                .send()
                .await
                .map_err(|e| KrillError::Provider {
                    provider: "osm".into(),
                    message: e.to_string(),
                })?;

            if !resp.status().is_success() {
                return Err(KrillError::Provider {
                    provider: "osm".into(),
                    message: format!("nominatim HTTP {}", resp.status()),
                });
            }

            let places: Vec<NominatimPlace> =
                resp.json().await.map_err(|e| KrillError::Provider {
                    provider: "osm".into(),
                    message: format!("nominatim decode: {e}"),
                })?;
            Ok(places)
        };

        let places = tokio::time::timeout(Duration::from_millis(650), fut)
            .await
            .map_err(|_| KrillError::Provider {
                provider: "osm".into(),
                message: "nominatim timeout".into(),
            })??;

        let mut hits = Vec::new();
        for p in places {
            let tags = p.extratags.unwrap_or_default();
            let official_web = extract_website(&tags);
            let osm_url = match (p.osm_type.as_deref(), p.osm_id) {
                (Some(t), Some(id)) => format!("https://www.openstreetmap.org/{t}/{id}"),
                _ => continue,
            };
            let title = p.name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| {
                p.display_name
                    .split(',')
                    .next()
                    .unwrap_or(&p.display_name)
                    .trim()
                    .to_string()
            });
            let mut details = vec![p.display_name];
            append_tag_details(&tags, &mut details);
            if let (Some(cat), Some(pt)) = (&p.category, &p.place_type) {
                details.push(format!("Type: {cat}/{pt}"));
            }
            if let (Some(lat), Some(lon)) = (&p.lat, &p.lon) {
                details.push(format!("Coords: {lat}, {lon}"));
            }
            let snippet = details.join(" | ");
            hits.push(RawHit {
                url: official_web.unwrap_or(osm_url),
                title: title.clone(),
                snippet: snippet.clone(),
                published_at: None,
            });
            if let Some(wiki_hit) = maybe_wikipedia_hit(&tags, &title, &snippet) {
                hits.push(wiki_hit);
            }
        }
        Ok(hits)
    }
}

fn photon_feature_to_hits(feat: PhotonFeature, tags: HashMap<String, String>) -> Vec<RawHit> {
    let p = feat.properties;
    let osm_type_full = match p.osm_type.as_deref() {
        Some("N") | Some("node") => Some("node"),
        Some("W") | Some("way") => Some("way"),
        Some("R") | Some("relation") => Some("relation"),
        _ => None,
    };
    let osm_url = match (osm_type_full, p.osm_id) {
        (Some(t), Some(id)) => format!("https://www.openstreetmap.org/{t}/{id}"),
        _ => return Vec::new(),
    };

    let title = tags
        .get("name")
        .cloned()
        .or(p.name)
        .unwrap_or_else(|| "Unnamed place".to_string());

    let mut addr_parts = Vec::new();
    let street = tags.get("addr:street").cloned().or(p.street);
    let num = tags.get("addr:housenumber").cloned().or(p.housenumber);
    if let Some(st) = street {
        match num {
            Some(n) => addr_parts.push(format!("{st} {n}")),
            None => addr_parts.push(st),
        }
    }
    if let Some(pc) = tags.get("addr:postcode").cloned().or(p.postcode) {
        addr_parts.push(pc);
    }
    if let Some(city) = tags.get("addr:city").cloned().or(p.city).or(p.county) {
        addr_parts.push(city);
    }
    if let Some(state) = p.state {
        addr_parts.push(state);
    }
    if let Some(country) = p.country {
        addr_parts.push(country);
    }

    let mut details = Vec::new();
    if !addr_parts.is_empty() {
        details.push(addr_parts.join(", "));
    }
    if let (Some(k), Some(v)) = (&p.osm_key, &p.osm_value) {
        details.push(format!("Type: {k}/{v}"));
    }
    append_tag_details(&tags, &mut details);
    if let Some(geom) = &feat.geometry {
        if geom.coordinates.len() >= 2 {
            details.push(format!(
                "Coords: {:.6}, {:.6}",
                geom.coordinates[1], geom.coordinates[0]
            ));
        }
    }

    let official_web = extract_website(&tags);
    if let Some(web) = &official_web {
        details.push(format!("Official website: {web}"));
    }

    let snippet = details.join(" | ");
    let mut out = vec![RawHit {
        url: official_web.unwrap_or(osm_url),
        title: title.clone(),
        snippet: snippet.clone(),
        published_at: None,
    }];

    if let Some(wiki_hit) = maybe_wikipedia_hit(&tags, &title, &snippet) {
        out.push(wiki_hit);
    }

    out
}

fn maybe_wikipedia_hit(
    tags: &HashMap<String, String>,
    title: &str,
    snippet: &str,
) -> Option<RawHit> {
    let wiki_tag = tags.get("wikipedia")?;
    let (wlang, wtitle) = wiki_tag.split_once(':')?;
    let wlang = wlang.trim().to_ascii_lowercase();
    let wtitle = wtitle.trim();
    if wlang.is_empty() || wtitle.is_empty() {
        return None;
    }
    let slug = utf8_percent_encode(&wtitle.replace(' ', "_"), PATH_SET).to_string();
    Some(RawHit {
        url: format!("https://{wlang}.wikipedia.org/wiki/{slug}"),
        title: wtitle.to_string(),
        snippet: format!("OSM-verified Wikipedia link for {title} | {snippet}"),
        published_at: None,
    })
}

fn extract_website(tags: &HashMap<String, String>) -> Option<String> {
    tags.get("website")
        .or_else(|| tags.get("contact:website"))
        .or_else(|| tags.get("url"))
        .and_then(|u| normalize_web_tag(u))
}

fn append_tag_details(tags: &HashMap<String, String>, details: &mut Vec<String>) {
    if let Some(hours) = tags.get("opening_hours") {
        details.push(format!("Hours: {hours}"));
    }
    if let Some(phone) = tags.get("phone").or_else(|| tags.get("contact:phone")) {
        details.push(format!("Phone: {phone}"));
    }
    if let Some(cuisine) = tags.get("cuisine") {
        details.push(format!("Cuisine: {cuisine}"));
    }
    if let Some(wc) = tags.get("wheelchair") {
        details.push(format!("Wheelchair: {wc}"));
    }
    if let Some(wd) = tags.get("wikidata") {
        details.push(format!("Wikidata: {wd}"));
    }
}

/// Build smart fallback query variants for POI geocoders:
/// 1) Strip redundant trailing country names ("Hola Coffee Roastery Madrid España" -> "Hola Coffee Roastery Madrid")
/// 2) Drop generic descriptors ("Roastery", "di tutte le guerre") -> "Hola Coffee Madrid"
fn build_poi_query_variants(raw: &str) -> Vec<String> {
    let mut variants = Vec::new();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return variants;
    }

    let words: Vec<&str> = trimmed.split_whitespace().collect();
    // Variant 1: strip trailing country token if present
    let without_country: Vec<&str> = if words.len() >= 3
        && COUNTRY_SUFFIXES
            .iter()
            .any(|c| words.last().unwrap().eq_ignore_ascii_case(c))
    {
        words[..words.len() - 1].to_vec()
    } else {
        words.clone()
    };

    let v1 = without_country.join(" ");
    variants.push(v1.clone());

    // Variant 2: drop descriptor/slash noise (e.g. "Roastery", "l'Alguer/Alghero" -> "Alghero")
    // and deduplicate repeated tokens case-insensitively.
    let mut cleaned_words: Vec<String> = Vec::new();
    for w in &without_country {
        if matches!(
            w.to_ascii_lowercase().as_str(),
            "roastery" | "roasters" | "oficial" | "official" | "specialty" | "speciality"
        ) {
            continue;
        }
        let token = w.split('/').last().unwrap_or(w).to_string();
        if !cleaned_words
            .iter()
            .any(|prev| prev.eq_ignore_ascii_case(&token))
        {
            cleaned_words.push(token);
        }
    }
    let v2 = cleaned_words.join(" ");
    if !v2.is_empty() && v2 != v1 {
        variants.push(v2);
    }

    // Variant 3: first 2 content words (len >= 3) + last word (city) for long multi-word names
    if without_country.len() >= 4 {
        let city = *without_country.last().unwrap();
        let head: Vec<&str> = without_country[..without_country.len() - 1]
            .iter()
            .copied()
            .filter(|w| w.chars().count() >= 3)
            .take(2)
            .collect();
        if !head.is_empty() {
            let v3 = format!("{} {}", head.join(" "), city);
            if !variants.contains(&v3) {
                variants.push(v3);
            }
        }
    }

    variants
}

fn fold_ascii(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            'ß' => 's',
            other => other,
        })
        .collect()
}

fn tokenize_folded(s: &str) -> Vec<String> {
    fold_ascii(s)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3)
        .filter(|w| {
            !matches!(
                *w,
                "del" | "las" | "los" | "una" | "uno" | "con" | "por" | "para" | "the" | "and"
                    | "for" | "della" | "delle" | "degli" | "dei" | "nel" | "nella" | "tutte"
                    | "des" | "les" | "aux" | "und" | "der" | "die" | "das"
            )
        })
        .map(String::from)
        .collect()
}

/// Filter and rank Photon geocoder candidates by POI name + locality coherence so
/// fuzzy geocoder drift (wrong city or unrelated landmark in the right city) is dropped.
fn filter_and_rank_photon(raw_query: &str, features: Vec<PhotonFeature>) -> Vec<PhotonFeature> {
    let words: Vec<&str> = raw_query.split_whitespace().collect();
    if words.is_empty() || features.is_empty() {
        return features;
    }

    let has_country_suffix = words.len() >= 3
        && COUNTRY_SUFFIXES
            .iter()
            .any(|c| words.last().unwrap().eq_ignore_ascii_case(c));
    let country_folded = if has_country_suffix {
        Some(fold_ascii(words.last().unwrap()))
    } else {
        None
    };

    let without_country = if has_country_suffix {
        &words[..words.len() - 1]
    } else {
        &words[..]
    };

    let locality_hint: Option<String> = if without_country.len() >= 2 {
        let last = without_country.last().unwrap();
        let piece = last.split('/').last().unwrap_or(last);
        let folded = fold_ascii(piece);
        if folded.len() >= 3 {
            Some(folded)
        } else {
            None
        }
    } else {
        None
    };

    let any_matches_locality = locality_hint.as_deref().is_some_and(|loc| {
        features.iter().any(|f| {
            let loc_text = feature_loc_text(&f.properties);
            loc_text.contains(loc)
        })
    });
    let enforce_locality = has_country_suffix || any_matches_locality;

    let name_query_str = if enforce_locality && without_country.len() >= 2 {
        without_country[..without_country.len() - 1].join(" ")
    } else {
        without_country.join(" ")
    };
    let name_tokens = tokenize_folded(&name_query_str);

    let mut scored: Vec<(i32, usize, PhotonFeature)> = Vec::new();
    for (orig_idx, feat) in features.into_iter().enumerate() {
        let name_text = feature_name_text(&feat.properties);
        let loc_text = feature_loc_text(&feat.properties);

        let name_hits = name_tokens
            .iter()
            .filter(|t| name_text.contains(t.as_str()))
            .count();

        // Must match at least one distinctive POI name token (prevents unrelated landmarks
        // in the same city, e.g. "Duomo di Milano" for "Small Caffe Milano").
        if !name_tokens.is_empty() && name_hits == 0 {
            continue;
        }

        let loc_match = locality_hint
            .as_deref()
            .map(|loc| loc_text.contains(loc) || name_text.contains(loc))
            .unwrap_or(true);

        // When the query explicitly names a city+country (e.g. "... Bellagio Italia" or
        // "... Madrid España"), reject candidates from completely different cities/countries.
        if enforce_locality && !loc_match {
            continue;
        }

        // Also reject explicit country mismatch when country was specified.
        if let Some(ref c) = country_folded {
            if let Some(fc) = feat.properties.country.as_deref() {
                let fc_f = fold_ascii(fc);
                let same_country = fc_f.contains(c)
                    || (c == "espana" && fc_f.contains("spain"))
                    || (c == "spain" && fc_f.contains("espana"))
                    || (c == "italia" && fc_f.contains("italy"))
                    || (c == "italy" && fc_f.contains("italia"));
                if !same_country && !loc_match {
                    continue;
                }
            }
        }

        let score = (name_hits as i32) * 10 + if loc_match { 5 } else { 0 };
        scored.push((score, orig_idx, feat));
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, f)| f).collect()
}

fn feature_name_text(p: &PhotonProps) -> String {
    let mut parts = Vec::new();
    if let Some(n) = &p.name {
        parts.push(fold_ascii(n));
    }
    if let Some(s) = &p.street {
        parts.push(fold_ascii(s));
    }
    parts.join(" ")
}

fn feature_loc_text(p: &PhotonProps) -> String {
    let mut parts = Vec::new();
    for field in [&p.city, &p.county, &p.state, &p.country] {
        if let Some(v) = field {
            parts.push(fold_ascii(v));
        }
    }
    parts.join(" ")
}

fn normalize_web_tag(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        Some(s.to_string())
    } else if s.contains('.') && !s.contains(' ') {
        Some(format!("https://{s}"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_clean_poi_fallback_variants() {
        let vars = build_poi_query_variants("Hola Coffee Roastery Madrid España");
        assert_eq!(vars[0], "Hola Coffee Roastery Madrid");
        assert!(vars.contains(&"Hola Coffee Madrid".to_string()));
    }

    #[test]
    fn filters_photon_wrong_city_and_unrelated_landmark() {
        let make = |name: &str, city: &str, country: &str| PhotonFeature {
            geometry: None,
            properties: PhotonProps {
                name: Some(name.into()),
                city: Some(city.into()),
                country: Some(country.into()),
                ..Default::default()
            },
        };

        let madrid = filter_and_rank_photon(
            "Hola Coffee Roastery Madrid España",
            vec![
                make("Mr. Hoban's Coffee Roastery", "Hamburg", "Deutschland"),
                make("Hola Coffee", "Madrid", "España"),
            ],
        );
        assert_eq!(madrid.len(), 1);
        assert_eq!(madrid[0].properties.name.as_deref(), Some("Hola Coffee"));

        let milano = filter_and_rank_photon(
            "Small Caffe Milano Italia",
            vec![make("Grande Museo del Duomo di Milano", "Milano", "Italia")],
        );
        assert!(milano.is_empty());

        let mirano = filter_and_rank_photon(
            "Parrocchia di Zianigo Mirano Italia",
            vec![
                make("Parco Giochi Parrocchiale", "Mirano", "Italia"),
                make("Parrocchia di Zianigo", "Mirano", "Italia"),
            ],
        );
        assert_eq!(
            mirano[0].properties.name.as_deref(),
            Some("Parrocchia di Zianigo")
        );
    }
}
