use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use futures::FutureExt;
use futures::stream::{self, StreamExt};
use governor::clock::DefaultClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use pirgano_core::{GeoNear, PirganoError, PlaceMetadata, Result};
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
    "españa",
    "espana",
    "spain",
    "italia",
    "italy",
    "france",
    "francia",
    "germany",
    "alemania",
    "portugal",
    "japan",
    "japón",
    "japon",
    "uk",
    "united kingdom",
    "usa",
    "united states",
];

/// OpenStreetMap POI provider powered by **Photon** (Komoot's open-source fuzzy OSM search, ~150ms,
/// zero keys) + **OSM 0.6 element tag hydration** (`website`, `opening_hours`, `phone`, `addr:*`,
/// linked `wikipedia` article & `wikidata`) + non-blocking Nominatim fallback.
pub struct OsmNominatimProvider {
    client: Client,
    nominatim_limiter: Arc<RateLimiter<NotKeyed, InMemoryState, DefaultClock>>,
    /// photon.komoot.io is a shared public instance: it refused all connections from the bench
    /// host after a 1-4 searches/s ramp at 2 requests per search (2026-12-10). At most 1
    /// request per second; a search without a slot goes without Photon.
    photon_limiter: RateLimiter<NotKeyed, InMemoryState, DefaultClock>,
}

impl OsmNominatimProvider {
    pub fn new(client: Client) -> Self {
        let quota = Quota::with_period(Duration::from_millis(1_100))
            .expect("valid period")
            .allow_burst(NonZeroU32::new(1).unwrap());
        Self::with_nominatim_limiter(client, Arc::new(RateLimiter::direct(quota)))
    }

    /// Shares the Nominatim 1 req/s limit with other Nominatim callers (reverse geocoding).
    pub fn with_nominatim_limiter(
        client: Client,
        nominatim_limiter: Arc<RateLimiter<NotKeyed, InMemoryState, DefaultClock>>,
    ) -> Self {
        Self {
            client,
            nominatim_limiter,
            photon_limiter: RateLimiter::direct(
                Quota::with_period(Duration::from_millis(1_000))
                    .expect("valid period")
                    .allow_burst(NonZeroU32::new(1).unwrap()),
            ),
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

/// Half side of the OSM 0.6 tiny bbox around `near` (~60 m).
const BBOX_HALF_DEG: f64 = 0.000_55;

/// The tiny-bbox lookup: matching hits, plus every tagged element by (type, id) so Photon
/// features inside the box need no tag request of their own.
#[derive(Default)]
struct BboxResult {
    hits: Vec<RawHit>,
    tags: HashMap<(&'static str, u64), HashMap<String, String>>,
}

/// OSM element type and id of a Photon feature (`N`/`W`/`R` or full names).
fn element_key(props: &PhotonProps) -> Option<(&'static str, u64)> {
    let t = match props.osm_type.as_deref()? {
        "N" | "node" => "node",
        "W" | "way" => "way",
        "R" | "relation" => "relation",
        _ => return None,
    };
    Some((t, props.osm_id?))
}

/// Photon geometry is `[lon, lat]`.
fn feature_lat_lon(feat: &PhotonFeature) -> Option<(f64, f64)> {
    match feat.geometry.as_ref()?.coordinates.as_slice() {
        [lon, lat, ..] => Some((*lat, *lon)),
        _ => None,
    }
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
struct OsmMapResp {
    #[serde(default)]
    elements: Vec<OsmMapElement>,
}

#[derive(Deserialize)]
struct OsmMapElement {
    #[serde(rename = "type", default)]
    elem_type: String,
    #[serde(default)]
    id: u64,
    #[serde(default)]
    lat: Option<f64>,
    #[serde(default)]
    lon: Option<f64>,
    #[serde(default)]
    nodes: Vec<u64>,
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
        // When `near` is supplied, bias Photon to `(lat, lon)` and reject anything outside `radius_km`.
        let near = q.near;
        // 1b. Exact OSM 0.6 tiny-bbox (±60 m) spatial lookup. It is needed whenever Photon finds
        // nothing or nothing with a website/opening_hours (most searches), so it runs alongside
        // Photon instead of after it (saves up to 1.4 s). Its elements also carry full tags, so
        // a Photon feature inside the box takes its tags from there instead of its own request.
        let bbox = async {
            Arc::new(match near {
                Some(n) => self.query_osm_bbox(&q.query, n).await,
                None => BboxResult::default(),
            })
        }
        .shared();
        // With `near` only the bbox is asked: on 150-place benches at 1 search/s Photon (the
        // shared public instance) added no place with a good URL, yet it slowed to its 650 ms
        // timeout under that load and then refused connections; the bbox answers in ~100 ms.
        let photon = async {
            if near.is_some() {
                return Vec::new();
            }
            let variant_results: Vec<Vec<PhotonFeature>> =
                stream::iter(variants.iter().take(1).cloned())
                    .filter(|_| std::future::ready(self.photon_limiter.check().is_ok()))
                    .map(|v| async move {
                        self.query_photon(&v, 10, near)
                            .await
                            .map(|found| filter_and_rank_photon(&q.query, found, near))
                            .unwrap_or_default()
                    })
                    .buffered(2)
                    .collect()
                    .await;
            let features: Vec<PhotonFeature> = variant_results
                .into_iter()
                .find(|v| !v.is_empty())
                .unwrap_or_default();
            // Hydrate top 3 OSM elements in parallel via official OSM 0.6 REST API to get
            // verified `website`, `opening_hours`, `phone`, `wikipedia`, `wikidata`, `addr:*`.
            // Use `buffered(3)` to preserve relevance ranking order.
            let top: Vec<PhotonFeature> = features.into_iter().take(limit.min(4)).collect();
            let hydrated: Vec<Vec<RawHit>> = stream::iter(top.into_iter().enumerate())
                .map(|(idx, feat)| {
                    let bbox = bbox.clone();
                    async move {
                        let tags = if idx < 3 {
                            let in_box =
                                near.zip(feature_lat_lon(&feat))
                                    .is_some_and(|(n, (lat, lon))| {
                                        (lat - n.lat).abs() <= BBOX_HALF_DEG
                                            && (lon - n.lon).abs() <= BBOX_HALF_DEG
                                    });
                            let boxed = match (in_box, element_key(&feat.properties)) {
                                (true, Some(key)) => bbox.await.tags.get(&key).cloned(),
                                _ => None,
                            };
                            match boxed {
                                Some(tags) => tags,
                                None => self
                                    .fetch_osm_tags(&feat.properties)
                                    .await
                                    .unwrap_or_default(),
                            }
                        } else {
                            HashMap::new()
                        };
                        photon_feature_to_hits(feat, tags, near)
                    }
                })
                .buffered(3)
                .collect()
                .await;
            hydrated
                .into_iter()
                .flatten()
                .take(limit + 2)
                .collect::<Vec<RawHit>>()
        };
        let (mut hits, bbox_out) = tokio::join!(photon, bbox.clone());
        let bbox_hits = bbox_out.hits.clone();

        // Even if Photon returned hits, if none carries a website or opening_hours, supplement
        // with the bbox hits to catch name variants (e.g. "Chiesa di Zianigo" for "Parrocchia di
        // Zianigo", "George Hotel" for "The George").
        let has_rich_tag = hits.iter().any(|h| {
            h.place
                .as_ref()
                .is_some_and(|p| p.website.is_some() || p.opening_hours.is_some())
        });
        if !has_rich_tag {
            let mut seen_urls: std::collections::HashSet<String> =
                hits.iter().map(|h| h.url.clone()).collect();
            for bh in bbox_hits {
                if seen_urls.insert(bh.url.clone()) {
                    hits.push(bh);
                }
            }
        }
        if !hits.is_empty() {
            return Ok(hits);
        }

        // 2. Non-blocking, time-bounded fallback to Nominatim (if Photon & bbox missed). Not with
        // `near`: the bbox already looked at the exact spot, and Nominatim takes ~630 ms.
        if near.is_some() || self.nominatim_limiter.check().is_err() {
            return Ok(Vec::new());
        }
        let nom_q = variants.first().map(String::as_str).unwrap_or(&q.query);
        Ok(self
            .query_nominatim(nom_q, &q.lang, limit, near)
            .await
            .unwrap_or_default())
    }
}

impl OsmNominatimProvider {
    async fn query_photon(
        &self,
        query: &str,
        limit: usize,
        near: Option<GeoNear>,
    ) -> Result<Vec<PhotonFeature>> {
        let fut = async {
            let mut params: Vec<(&str, String)> =
                vec![("q", query.to_string()), ("limit", limit.to_string())];
            if let Some(n) = near {
                params.push(("lat", format!("{:.6}", n.lat)));
                params.push(("lon", format!("{:.6}", n.lon)));
                params.push(("location_bias_scale", "0.5".to_string()));
            }
            let resp = self
                .client
                .get("https://photon.komoot.io/api/")
                .query(&params)
                .send()
                .await
                .map_err(|e| PirganoError::Provider {
                    provider: "osm".into(),
                    message: e.to_string(),
                })?;

            if !resp.status().is_success() {
                return Err(PirganoError::Provider {
                    provider: "osm".into(),
                    message: format!("photon HTTP {}", resp.status()),
                });
            }
            let body: PhotonResp = resp.json().await.map_err(|e| PirganoError::Provider {
                provider: "osm".into(),
                message: format!("photon decode: {e}"),
            })?;
            Ok(body.features)
        };

        tokio::time::timeout(Duration::from_millis(650), fut)
            .await
            .map_err(|_| PirganoError::Provider {
                provider: "osm".into(),
                message: "photon timeout".into(),
            })?
    }

    async fn fetch_osm_tags(&self, props: &PhotonProps) -> Option<HashMap<String, String>> {
        let (osm_type, id) = element_key(props)?;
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

    /// Official OSM 0.6 tiny-bbox (`±0.00055°`, ~60 m) spatial lookup returning nodes/ways with
    /// full tags (`website`, `opening_hours`, `phone`, `wikipedia`, `wikidata`) whose `name` matches
    /// at least one distinctive token (or CJK 2-char stem) of `query`. Always non-fatal.
    async fn query_osm_bbox(&self, query: &str, near: GeoNear) -> BboxResult {
        let d = BBOX_HALF_DEG;
        let url = format!(
            "https://api.openstreetmap.org/api/0.6/map.json?bbox={:.6},{:.6},{:.6},{:.6}",
            near.lon - d,
            near.lat - d,
            near.lon + d,
            near.lat + d
        );
        let fut = async {
            let resp = self.client.get(&url).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let body: OsmMapResp = resp.json().await.ok()?;
            let tags = body
                .elements
                .iter()
                .filter(|e| !e.tags.is_empty())
                .filter_map(|e| {
                    let t = match e.elem_type.as_str() {
                        "node" => "node",
                        "way" => "way",
                        "relation" => "relation",
                        _ => return None,
                    };
                    Some(((t, e.id), e.tags.clone()))
                })
                .collect();
            Some(BboxResult {
                hits: parse_osm_bbox_elements(query, near, body.elements),
                tags,
            })
        };
        tokio::time::timeout(Duration::from_millis(1_400), fut)
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    async fn query_nominatim(
        &self,
        query: &str,
        lang: &str,
        limit: usize,
        near: Option<GeoNear>,
    ) -> Result<Vec<RawHit>> {
        let limit_s = limit.to_string();
        let fut = async {
            let mut params: Vec<(&str, String)> = vec![
                ("q", query.to_string()),
                ("format", "jsonv2".into()),
                ("extratags", "1".into()),
                ("addressdetails", "1".into()),
                ("limit", limit_s),
            ];
            if let Some(n) = near {
                // Bounded viewbox around `near` so Nominatim focuses strictly on the target area
                let d_lat = (n.clamped_radius_km() / 111.0).max(0.02);
                let cos_lat = n.lat.to_radians().cos().abs().max(0.2);
                let d_lon = d_lat / cos_lat;
                let viewbox = format!(
                    "{:.5},{:.5},{:.5},{:.5}",
                    n.lon - d_lon,
                    n.lat + d_lat,
                    n.lon + d_lon,
                    n.lat - d_lat
                );
                params.push(("viewbox", viewbox));
                params.push(("bounded", "1".into()));
            }
            let resp = self
                .client
                .get("https://nominatim.openstreetmap.org/search")
                .header("Accept-Language", lang)
                .query(&params)
                .send()
                .await
                .map_err(|e| PirganoError::Provider {
                    provider: "osm".into(),
                    message: e.to_string(),
                })?;

            if !resp.status().is_success() {
                return Err(PirganoError::Provider {
                    provider: "osm".into(),
                    message: format!("nominatim HTTP {}", resp.status()),
                });
            }

            let places: Vec<NominatimPlace> =
                resp.json().await.map_err(|e| PirganoError::Provider {
                    provider: "osm".into(),
                    message: format!("nominatim decode: {e}"),
                })?;
            Ok(places)
        };

        let places = tokio::time::timeout(Duration::from_millis(650), fut)
            .await
            .map_err(|_| PirganoError::Provider {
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
            let lat_f = p.lat.as_deref().and_then(|s| s.parse::<f64>().ok());
            let lon_f = p.lon.as_deref().and_then(|s| s.parse::<f64>().ok());
            let mut dist_km = None;
            if let (Some(n), Some(la), Some(lo)) = (near, lat_f, lon_f) {
                let d = n.distance_km(la, lo);
                if d > n.clamped_radius_km() {
                    continue;
                }
                dist_km = Some((d * 100.0).round() / 100.0);
            }

            let addr_str = p.display_name.clone();
            let mut details = vec![p.display_name];
            append_tag_details(&tags, &mut details);
            if let (Some(cat), Some(pt)) = (&p.category, &p.place_type) {
                details.push(format!("Type: {cat}/{pt}"));
            }
            if let (Some(lat), Some(lon)) = (&p.lat, &p.lon) {
                details.push(format!("Coords: {lat}, {lon}"));
            }
            let wiki_url = extract_wikipedia_url(&tags);
            let place_meta = build_place_metadata(
                &tags,
                official_web.clone(),
                Some(addr_str),
                wiki_url.clone(),
                osm_url.clone(),
                lat_f,
                lon_f,
                dist_km,
            );
            let snippet = details.join(" | ");
            hits.push(RawHit {
                url: official_web.unwrap_or(osm_url),
                title: title.clone(),
                snippet: snippet.clone(),
                published_at: None,
                social: None,
                place: Some(place_meta.clone()),
            });
            if let Some(wiki_hit) = maybe_wikipedia_hit(&tags, &title, &snippet, Some(place_meta)) {
                hits.push(wiki_hit);
            }
        }
        Ok(hits)
    }
}

fn photon_feature_to_hits(
    feat: PhotonFeature,
    tags: HashMap<String, String>,
    near: Option<GeoNear>,
) -> Vec<RawHit> {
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

    let address = (!addr_parts.is_empty()).then(|| addr_parts.join(", "));
    let mut details = Vec::new();
    if let Some(a) = &address {
        details.push(a.clone());
    }
    if let (Some(k), Some(v)) = (&p.osm_key, &p.osm_value) {
        details.push(format!("Type: {k}/{v}"));
    }
    append_tag_details(&tags, &mut details);
    let (lat_f, lon_f) = feat
        .geometry
        .as_ref()
        .and_then(|g| {
            if g.coordinates.len() >= 2 {
                Some((Some(g.coordinates[1]), Some(g.coordinates[0])))
            } else {
                None
            }
        })
        .unwrap_or((None, None));
    let dist_km = match (near, lat_f, lon_f) {
        (Some(n), Some(la), Some(lo)) => Some((n.distance_km(la, lo) * 100.0).round() / 100.0),
        _ => None,
    };
    if let (Some(la), Some(lo)) = (lat_f, lon_f) {
        details.push(format!("Coords: {la:.6}, {lo:.6}"));
    }

    let official_web = extract_website(&tags);
    if let Some(web) = &official_web {
        details.push(format!("Official website: {web}"));
    }
    let wiki_url = extract_wikipedia_url(&tags);
    let place_meta = build_place_metadata(
        &tags,
        official_web.clone(),
        address,
        wiki_url,
        osm_url.clone(),
        lat_f,
        lon_f,
        dist_km,
    );

    let snippet = details.join(" | ");
    let mut out = vec![RawHit {
        url: official_web.unwrap_or(osm_url),
        title: title.clone(),
        snippet: snippet.clone(),
        published_at: None,
        social: None,
        place: Some(place_meta.clone()),
    }];

    if let Some(wiki_hit) = maybe_wikipedia_hit(&tags, &title, &snippet, Some(place_meta)) {
        out.push(wiki_hit);
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn build_place_metadata(
    tags: &HashMap<String, String>,
    website: Option<String>,
    address: Option<String>,
    wikipedia: Option<String>,
    osm_url: String,
    lat: Option<f64>,
    lon: Option<f64>,
    distance_km: Option<f64>,
) -> PlaceMetadata {
    PlaceMetadata {
        website,
        opening_hours: tags.get("opening_hours").cloned(),
        phone: contact_phone(tags).map(str::to_owned),
        address,
        wikidata: tags.get("wikidata").cloned(),
        wikipedia,
        osm_url: Some(osm_url),
        lat,
        lon,
        distance_km,
        images: Vec::new(),
    }
}

fn extract_wikipedia_url(tags: &HashMap<String, String>) -> Option<String> {
    let wiki_tag = tags.get("wikipedia")?;
    let (wlang, wtitle) = wiki_tag.split_once(':')?;
    let wlang = wlang.trim().to_ascii_lowercase();
    let wtitle = wtitle.trim();
    if wlang.is_empty() || wtitle.is_empty() {
        return None;
    }
    let slug = utf8_percent_encode(&wtitle.replace(' ', "_"), PATH_SET).to_string();
    Some(format!("https://{wlang}.wikipedia.org/wiki/{slug}"))
}

fn maybe_wikipedia_hit(
    tags: &HashMap<String, String>,
    title: &str,
    snippet: &str,
    place: Option<PlaceMetadata>,
) -> Option<RawHit> {
    let wiki_tag = tags.get("wikipedia")?;
    let (_, wtitle) = wiki_tag.split_once(':')?;
    let wtitle = wtitle.trim();
    let url = extract_wikipedia_url(tags)?;
    Some(RawHit {
        url,
        title: wtitle.to_string(),
        snippet: format!("OSM-verified Wikipedia link for {title} | {snippet}"),
        published_at: None,
        social: None,
        place,
    })
}

fn extract_website(tags: &HashMap<String, String>) -> Option<String> {
    ["website", "contact:website", "url"]
        .into_iter()
        .filter_map(|k| tags.get(k))
        .find_map(|s| normalize_web_tag(s))
}

fn contact_phone(tags: &HashMap<String, String>) -> Option<&str> {
    ["phone", "contact:phone", "mobile", "contact:mobile"]
        .into_iter()
        .filter_map(|k| tags.get(k))
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
}

fn append_tag_details(tags: &HashMap<String, String>, details: &mut Vec<String>) {
    if let Some(hours) = tags.get("opening_hours") {
        details.push(format!("Hours: {hours}"));
    }
    if let Some(phone) = contact_phone(tags) {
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
                "del"
                    | "las"
                    | "los"
                    | "una"
                    | "uno"
                    | "con"
                    | "por"
                    | "para"
                    | "the"
                    | "and"
                    | "for"
                    | "della"
                    | "delle"
                    | "degli"
                    | "dei"
                    | "nel"
                    | "nella"
                    | "tutte"
                    | "des"
                    | "les"
                    | "aux"
                    | "und"
                    | "der"
                    | "die"
                    | "das"
            )
        })
        .map(String::from)
        .collect()
}

/// Filter and rank Photon geocoder candidates by POI name + locality/geo coherence so
/// fuzzy geocoder drift (wrong city or unrelated landmark in the right city) is dropped.
fn filter_and_rank_photon(
    raw_query: &str,
    features: Vec<PhotonFeature>,
    near: Option<GeoNear>,
) -> Vec<PhotonFeature> {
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
    // When `near` is given, Haversine distance is an authoritative geo check (stronger than
    // string matching city names across scripts like Japanese/Scottish Gaelic!).
    let enforce_locality = near.is_none() && (has_country_suffix || any_matches_locality);

    let name_query_str = if enforce_locality && without_country.len() >= 2 {
        without_country[..without_country.len() - 1].join(" ")
    } else {
        without_country.join(" ")
    };
    let name_tokens = tokenize_folded(&name_query_str);

    let mut scored: Vec<(i32, usize, PhotonFeature)> = Vec::new();
    for (orig_idx, feat) in features.into_iter().enumerate() {
        let dist_km: Option<f64> = match (near, &feat.geometry) {
            (Some(n), Some(g)) if g.coordinates.len() >= 2 => {
                let d = n.distance_km(g.coordinates[1], g.coordinates[0]);
                if d > n.clamped_radius_km() {
                    continue;
                }
                Some(d)
            }
            _ => None,
        };

        let name_text = feature_name_text(&feat.properties);
        let loc_text = feature_loc_text(&feat.properties);

        let name_hits = name_tokens
            .iter()
            .filter(|t| name_text.contains(t.as_str()))
            .count();

        // Must match at least one distinctive POI name token UNLESS coordinates are virtually
        // on top of the exact POI (<80 m), which handles transliteration/local-script names.
        let ultra_close = dist_km.is_some_and(|d| d <= 0.08);
        if !name_tokens.is_empty() && name_hits == 0 && !ultra_close {
            continue;
        }
        // Reject obvious OSM type mismatches when query does not ask for them (e.g. fire_station
        // "Parque de Bomberos" for "Parque de Baena", or hotel/hostel for a restaurant/palace).
        let q_lc = raw_query.to_lowercase();
        let osm_val = feat.properties.osm_value.as_deref().unwrap_or("");
        if osm_val == "fire_station" && !q_lc.contains("bombero") && !q_lc.contains("fire") {
            continue;
        }
        if matches!(
            osm_val,
            "hotel" | "hostel" | "motel" | "guest_house" | "apartment"
        ) && ![
            "hotel",
            "hostal",
            "hostel",
            "inn",
            "resort",
            "alojamiento",
            "apartamento",
        ]
        .iter()
        .any(|w| q_lc.contains(w))
        {
            continue;
        }

        let loc_match = locality_hint
            .as_deref()
            .map(|loc| loc_text.contains(loc) || name_text.contains(loc))
            .unwrap_or(true);

        if enforce_locality && !loc_match {
            continue;
        }

        if near.is_none() {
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
        }

        let dist_bonus = dist_km
            .map(|d| (30.0 / (1.0 + d)).round() as i32)
            .unwrap_or(0);
        let score = (name_hits as i32) * 10 + if loc_match { 5 } else { 0 } + dist_bonus;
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

/// Strictly filters OSM 0.6 tiny-bbox (`±60 m`) elements so only elements matching at least one
/// distinctive entity token (or 2-char CJK stem) of `query` are emitted, preserving verified
/// `website`, `opening_hours`, `phone`, `wikidata`, and `wikipedia` tags.
fn parse_osm_bbox_elements(
    query: &str,
    near: GeoNear,
    elements: Vec<OsmMapElement>,
) -> Vec<RawHit> {
    let mut node_coords: HashMap<u64, (f64, f64)> = HashMap::new();
    for el in &elements {
        if el.elem_type == "node" {
            if let (Some(la), Some(lo)) = (el.lat, el.lon) {
                node_coords.insert(el.id, (la, lo));
            }
        }
    }

    const GENERIC_BBOX_WORDS: &[&str] = &[
        "casa",
        "palacio",
        "palazzo",
        "calle",
        "via",
        "plaza",
        "piazza",
        "parque",
        "parco",
        "park",
        "church",
        "iglesia",
        "chiesa",
        "esglesia",
        "igreja",
        "parrocchia",
        "parroquia",
        "cafe",
        "caffe",
        "coffee",
        "bar",
        "pub",
        "hotel",
        "hostal",
        "hostel",
        "praia",
        "playa",
        "beach",
        "mount",
        "pico",
        "torre",
        "rocca",
        "santa",
        "san",
        "santo",
        "saint",
        "the",
        "del",
        "las",
        "los",
        "una",
        "della",
        "espana",
        "spain",
        "italia",
        "italy",
        "portugal",
        "scotland",
        "united",
        "kingdom",
        "japan",
        "japon",
        "roastery",
        "old",
        "town",
        "memorial",
    ];

    let q_low = query.to_lowercase();
    let mut tok_counts: HashMap<String, usize> = HashMap::new();
    let mut ordered_tokens: Vec<String> = Vec::new();
    for tok in fold_osm(&q_low).split(|c: char| !c.is_alphanumeric()) {
        let non_latin = tok.chars().any(|c| c as u32 > 0x024F);
        if tok.chars().count() < if non_latin { 2 } else { 3 } {
            continue;
        }
        *tok_counts.entry(tok.to_string()).or_insert(0) += 1;
        if !ordered_tokens.iter().any(|t| t == tok) {
            ordered_tokens.push(tok.to_string());
        }
    }
    let last_tok = (ordered_tokens.len() >= 2)
        .then(|| ordered_tokens.last().cloned())
        .flatten();
    let mut dist_tokens: Vec<String> = ordered_tokens
        .iter()
        .filter(|t| {
            !GENERIC_BBOX_WORDS.contains(&t.as_str())
                && last_tok.as_deref() != Some(t.as_str())
                && tok_counts.get(*t).copied().unwrap_or(0) < 2
        })
        .cloned()
        .collect();
    if dist_tokens.is_empty() {
        dist_tokens = ordered_tokens
            .iter()
            .filter(|t| !GENERIC_BBOX_WORDS.contains(&t.as_str()))
            .cloned()
            .collect();
    }
    if dist_tokens.is_empty() {
        return Vec::new();
    }

    let wants_lodging = [
        "hotel",
        "hostel",
        "hostal",
        "albergue",
        "ryokan",
        "b&b",
        "apartamento",
        "inn",
    ]
    .iter()
    .any(|w| q_low.contains(w));

    let mut scored: Vec<(i32, Vec<RawHit>)> = Vec::new();
    for el in elements {
        if !matches!(el.elem_type.as_str(), "node" | "way") || el.tags.is_empty() {
            continue;
        }
        let Some(name) = el
            .tags
            .get("name")
            .or_else(|| el.tags.get("official_name"))
            .or_else(|| el.tags.get("name:en"))
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        // Exclude fire stations and unrelated vacation rentals/hostels
        if el.tags.get("amenity").map(String::as_str) == Some("fire_station") {
            continue;
        }
        if !wants_lodging
            && matches!(
                el.tags.get("tourism").map(String::as_str),
                Some("apartment" | "guest_house" | "hostel" | "motel")
            )
        {
            continue;
        }

        let name_hay = fold_osm(&format!(
            "{} {} {}",
            name,
            el.tags.get("alt_name").map(String::as_str).unwrap_or(""),
            el.tags.get("name:en").map(String::as_str).unwrap_or("")
        ));
        let matched = dist_tokens
            .iter()
            .filter(|t| {
                if name_hay.contains(t.as_str()) {
                    return true;
                }
                let chars: Vec<char> = t.chars().collect();
                if chars.len() >= 3 && chars[0] as u32 > 0x024F && chars[1] as u32 > 0x024F {
                    let stem: String = chars[..2].iter().collect();
                    return name_hay.contains(&stem);
                }
                false
            })
            .count();
        if matched == 0 {
            continue;
        }

        let coords = match (el.lat, el.lon) {
            (Some(la), Some(lo)) => Some((la, lo)),
            _ => el
                .nodes
                .iter()
                .find_map(|nid| node_coords.get(nid).copied()),
        };
        let dist_km = coords.map(|(la, lo)| (near.distance_km(la, lo) * 100.0).round() / 100.0);
        let osm_url = format!("https://www.openstreetmap.org/{}/{}", el.elem_type, el.id);
        let official_web = extract_website(&el.tags);
        let wiki_url = extract_wikipedia_url(&el.tags);
        let addr_parts: Vec<&str> = [
            el.tags.get("addr:street").map(String::as_str),
            el.tags.get("addr:housenumber").map(String::as_str),
            el.tags.get("addr:city").map(String::as_str),
        ]
        .into_iter()
        .flatten()
        .collect();
        let address = (!addr_parts.is_empty()).then(|| addr_parts.join(", "));

        let mut details = Vec::new();
        if let Some(a) = &address {
            details.push(format!("Address: {a}"));
        }
        if let Some(oh) = el.tags.get("opening_hours") {
            details.push(format!("Hours: {oh}"));
        }
        if let Some(ph) = contact_phone(&el.tags) {
            details.push(format!("Phone: {ph}"));
        }
        if let Some(w) = &official_web {
            details.push(format!("Official website: {w}"));
        }
        if let Some(wd) = el.tags.get("wikidata") {
            details.push(format!("Wikidata: {wd}"));
        }
        if let Some((la, lo)) = coords {
            details.push(format!("Coords: {la:.6}, {lo:.6}"));
        }

        let place_meta = build_place_metadata(
            &el.tags,
            official_web.clone(),
            address,
            wiki_url,
            osm_url.clone(),
            coords.map(|(la, _)| la),
            coords.map(|(_, lo)| lo),
            dist_km,
        );
        let snippet = details.join(" | ");
        let mut group = vec![RawHit {
            url: official_web.clone().unwrap_or(osm_url),
            title: name.to_string(),
            snippet: snippet.clone(),
            published_at: None,
            social: None,
            place: Some(place_meta.clone()),
        }];
        if let Some(wh) = maybe_wikipedia_hit(&el.tags, name, &snippet, Some(place_meta)) {
            group.push(wh);
        }

        let richness = (matched as i32) * 10
            + if official_web.is_some() { 8 } else { 0 }
            + if el.tags.contains_key("opening_hours") {
                8
            } else {
                0
            }
            + if el.tags.contains_key("wikidata") || el.tags.contains_key("wikipedia") {
                4
            } else {
                0
            };
        scored.push((richness, group));
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().take(3).flat_map(|(_, g)| g).collect()
}

fn fold_osm(s: &str) -> String {
    s.chars()
        .map(|c| match c.to_lowercase().next().unwrap_or(c) {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_fallback_ignores_blank_tags() {
        let tags = HashMap::from([
            ("phone".into(), "  ".into()),
            ("contact:mobile".into(), "+34 123".into()),
            ("website".into(), "".into()),
            ("contact:website".into(), "cafe.example".into()),
        ]);
        assert_eq!(contact_phone(&tags), Some("+34 123"));
        assert_eq!(
            extract_website(&tags).as_deref(),
            Some("https://cafe.example")
        );
    }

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
            None,
        );
        assert_eq!(madrid.len(), 1);
        assert_eq!(madrid[0].properties.name.as_deref(), Some("Hola Coffee"));

        let milano = filter_and_rank_photon(
            "Small Caffe Milano Italia",
            vec![make("Grande Museo del Duomo di Milano", "Milano", "Italia")],
            None,
        );
        assert!(milano.is_empty());

        let mirano = filter_and_rank_photon(
            "Parrocchia di Zianigo Mirano Italia",
            vec![
                make("Parco Giochi Parrocchiale", "Mirano", "Italia"),
                make("Parrocchia di Zianigo", "Mirano", "Italia"),
            ],
            None,
        );
        assert_eq!(
            mirano[0].properties.name.as_deref(),
            Some("Parrocchia di Zianigo")
        );

        // Geo `near` rejects distant homonyms (e.g. Orkney vs Edinburgh Grassmarket)
        let edinburgh_near = Some(GeoNear {
            lat: 55.9475,
            lon: -3.1960,
            radius_km: 5.0,
        });
        let scotland = filter_and_rank_photon(
            "Covenanters Memorial Edinburgh",
            vec![
                PhotonFeature {
                    geometry: Some(PhotonGeom {
                        coordinates: vec![-2.74, 58.95], // Orkney (~335 km away)
                    }),
                    properties: PhotonProps {
                        name: Some("Covenanters' Memorial".into()),
                        city: Some("Deerness".into()),
                        ..Default::default()
                    },
                },
                PhotonFeature {
                    geometry: Some(PhotonGeom {
                        coordinates: vec![-3.1961, 55.9476], // Grassmarket Edinburgh
                    }),
                    properties: PhotonProps {
                        name: Some("Covenanters' Memorial".into()),
                        city: Some("Edinburgh".into()),
                        ..Default::default()
                    },
                },
            ],
            edinburgh_near,
        );
        assert_eq!(scotland.len(), 1);
        assert_eq!(scotland[0].properties.city.as_deref(), Some("Edinburgh"));
    }
}
