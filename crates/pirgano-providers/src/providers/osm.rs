use super::budget::RequestBudget;
use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use futures::stream::{self, StreamExt};
use governor::clock::DefaultClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use pirgano_core::document_geography::{Locality, LocalityMatch};
use pirgano_core::{
    DocumentPlace, DocumentPlaceLookup, GeoNear, PirganoError, PlaceMetadata,
    PlaceVerificationReason, Result, UnverifiedDocumentPlace,
};
use reqwest::Client;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};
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
    nominatim: Arc<RequestBudget>,
    photon: RequestBudget,
    elements: RequestBudget,
    document_client: OnceLock<Client>,
    document_blocked: AtomicBool,
    document_slot: tokio::sync::Semaphore,
}

impl OsmNominatimProvider {
    pub fn new(client: Client) -> Self {
        Self::with_nominatim_limiter(client, crate::geocode::new_nominatim_limiter())
    }

    pub fn with_nominatim_limiter(
        client: Client,
        limiter: Arc<RateLimiter<NotKeyed, InMemoryState, DefaultClock>>,
    ) -> Self {
        Self::with_nominatim_budget(
            client,
            Arc::new(RequestBudget::with_limiter("osm", limiter)),
        )
    }

    pub(crate) fn with_nominatim_budget(client: Client, nominatim: Arc<RequestBudget>) -> Self {
        Self {
            client,
            nominatim,
            // A single search can hydrate the first three distinct elements.
            // Separate origins must not share a cooldown.
            elements: RequestBudget::with_quota(
                "osm",
                Quota::per_second(NonZeroU32::new(3).unwrap()),
            ),
            photon: RequestBudget::with_quota("osm", Quota::per_second(NonZeroU32::MIN)),
            document_client: OnceLock::new(),
            document_blocked: AtomicBool::new(false),
            document_slot: tokio::sync::Semaphore::new(1),
        }
    }
}

fn provider_error(reason: &'static str) -> PirganoError {
    PirganoError::Provider {
        provider: "osm".into(),
        message: reason.into(),
    }
}

#[derive(Deserialize)]
struct PhotonResp {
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
    district: Option<String>,
    #[serde(default)]
    locality: Option<String>,
    #[serde(default)]
    county: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    country: Option<String>,
    #[serde(default)]
    countrycode: Option<String>,
}

/// Half side of the OSM 0.6 tiny bbox around `near` (~60 m).
const BBOX_HALF_DEG: f64 = 0.000_55;

/// OSM element type and id of a Photon feature (`N`/`W`/`R` or full names).
fn element_key(props: &PhotonProps) -> Option<(&'static str, u64)> {
    let t = match props.osm_type.as_deref()? {
        "N" | "node" => "node",
        "W" | "way" => "way",
        "R" | "relation" => "relation",
        _ => return None,
    };
    Some((t, props.osm_id.filter(|id| *id != 0)?))
}

#[derive(Deserialize)]
struct OsmMapResp {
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
        let subject = venue_subject(&q.query);
        if q.limit == 0 || subject.is_empty() {
            return Ok(vec![]);
        }
        // With coordinates, use just the map around the point. Do not send the name
        // to Photon or Nominatim, even when the box is empty or unavailable.
        if let Some(near) = q.near {
            return self.query_osm_bbox(subject, near).await;
        }
        let limit = q.limit.min(6);
        let query = primary_poi_query(subject);
        let (top, primary_error) = match self.query_photon(&query).await {
            Ok(features) => (filter_and_rank_photon(subject, features, None), None),
            Err(error) => (vec![], Some(error)),
        };
        let mut seen = HashSet::new();
        let hydrated: Vec<Vec<RawHit>> = stream::iter(
            top.into_iter()
                .filter(|f| element_key(&f.properties).is_some_and(|key| seen.insert(key)))
                .take(limit.min(4))
                .enumerate(),
        )
        .map(|(index, feat)| async move {
            let tags = if index < 3 {
                self.fetch_osm_tags(&feat.properties)
                    .await
                    .unwrap_or_default()
            } else {
                HashMap::new()
            };
            photon_feature_to_hits(feat, tags, None)
        })
        .buffered(3)
        .collect()
        .await;
        let hits: Vec<_> = hydrated.into_iter().flatten().take(limit + 2).collect();
        if !hits.is_empty() {
            return Ok(hits);
        }
        // The independent Nominatim fallback is non-blocking. If neither source
        // replied, expose the failure rather than caching a fictitious empty set.
        choose_answer(
            primary_error,
            self.query_nominatim(&query, &q.lang, limit).await,
        )
    }
}

fn choose_answer(
    primary_error: Option<PirganoError>,
    fallback: Result<Vec<RawHit>>,
) -> Result<Vec<RawHit>> {
    match (primary_error, fallback) {
        (_, Ok(hits)) => Ok(hits),
        (Some(error), Err(_)) => Err(error),
        // Photon did complete without matching any names. A skipped optional
        // fallback cannot turn that response into a search outage.
        (None, Err(_)) => Ok(vec![]),
    }
}

impl OsmNominatimProvider {
    /// Single fixed public Photon lookup, no fallback, hydration or visits to returned URLs.
    pub(crate) async fn document_place(
        &self,
        entity: &str,
        locality: &str,
    ) -> Result<DocumentPlaceLookup> {
        let _slot = self
            .document_slot
            .try_acquire()
            .map_err(|_| provider_error("paced: structured lookup busy"))?;
        if self.document_blocked.load(Ordering::Acquire) {
            return Err(provider_error("access_restricted: previous Photon refusal"));
        }
        let client = if let Some(client) = self.document_client.get() {
            client
        } else {
            let client = Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .timeout(Duration::from_secs(2))
                .user_agent(concat!(
                    "Pirgano/",
                    env!("CARGO_PKG_VERSION"),
                    " (https://github.com/Adrihp06/pirgano)"
                ))
                .build()
                .map_err(|_| provider_error("structured client unavailable"))?;
            self.document_client.get_or_init(|| client)
        };
        let query = format!("{} {}", entity.trim(), locality.trim());
        let features = match self.query_photon_with(client, &query, true).await {
            Err(error) => {
                if matches!(&error, PirganoError::Provider { message, .. } if message.starts_with("HTTP 401") || message.starts_with("HTTP 403") || message.starts_with("HTTP 451"))
                {
                    self.document_blocked.store(true, Ordering::Release);
                }
                return Err(error);
            }
            Ok(features) => features,
        };
        Ok(matched_document_place(entity, locality, features))
    }

    async fn query_photon(&self, query: &str) -> Result<Vec<PhotonFeature>> {
        self.query_photon_with(&self.client, query, false).await
    }

    async fn query_photon_with(
        &self,
        client: &Client,
        query: &str,
        structured: bool,
    ) -> Result<Vec<PhotonFeature>> {
        let fut = async {
            let request = client
                .get("https://photon.komoot.io/api/")
                .query(&[("q", query), ("limit", "10")]);
            let response = self.photon.send(request, false).await?;
            let bytes = self.photon.body(response, 1024 * 1024).await?;
            let body: PhotonResp = serde_json::from_slice(&bytes)
                .map_err(|_| provider_error("invalid photon response"))?;
            Ok(body.features)
        };
        tokio::time::timeout(
            Duration::from_millis(if structured { 1200 } else { 650 }),
            fut,
        )
        .await
        .map_err(|_| provider_error("photon timeout"))?
    }

    async fn fetch_osm_tags(&self, props: &PhotonProps) -> Option<HashMap<String, String>> {
        let (osm_type, id) = element_key(props)?;
        let url = format!("https://api.openstreetmap.org/api/0.6/{osm_type}/{id}.json");
        let fut = async {
            let response = self.elements.send(self.client.get(url), false).await.ok()?;
            let bytes = self.elements.body(response, 1024 * 1024).await.ok()?;
            tags_for_element(&bytes, osm_type, id)
        };
        tokio::time::timeout(Duration::from_millis(550), fut)
            .await
            .ok()
            .flatten()
    }

    async fn query_osm_bbox(&self, query: &str, near: GeoNear) -> Result<Vec<RawHit>> {
        let d = BBOX_HALF_DEG;
        let url = format!(
            "https://api.openstreetmap.org/api/0.6/map.json?bbox={:.6},{:.6},{:.6},{:.6}",
            near.lon - d,
            near.lat - d,
            near.lon + d,
            near.lat + d
        );
        let fut = async {
            let response = self.elements.send(self.client.get(url), false).await?;
            let bytes = self.elements.body(response, 4 * 1024 * 1024).await?;
            let body: OsmMapResp = serde_json::from_slice(&bytes)
                .map_err(|_| provider_error("invalid map response"))?;
            Ok(parse_osm_bbox_elements(query, near, body.elements))
        };
        tokio::time::timeout(Duration::from_millis(1400), fut)
            .await
            .map_err(|_| provider_error("map timeout"))?
    }

    async fn query_nominatim(&self, query: &str, lang: &str, limit: usize) -> Result<Vec<RawHit>> {
        let fut = async {
            let limit = limit.to_string();
            let request = self
                .client
                .get("https://nominatim.openstreetmap.org/search")
                .header("Accept-Language", lang)
                .query(&[
                    ("q", query),
                    ("format", "jsonv2"),
                    ("extratags", "1"),
                    ("addressdetails", "1"),
                    ("limit", limit.as_str()),
                ]);
            let response = self.nominatim.send(request, false).await?;
            let bytes = self.nominatim.body(response, 1024 * 1024).await?;
            serde_json::from_slice::<Vec<NominatimPlace>>(&bytes)
                .map_err(|_| provider_error("invalid nominatim response"))
        };
        let places = tokio::time::timeout(Duration::from_millis(650), fut)
            .await
            .map_err(|_| provider_error("nominatim timeout"))??;
        let mut hits = Vec::new();
        for p in places {
            let tags = p.extratags.unwrap_or_default();
            let official_web = extract_website(&tags);
            let osm_url = match (p.osm_type.as_deref(), p.osm_id) {
                (Some(t @ ("node" | "way" | "relation")), Some(id)) if id != 0 => {
                    format!("https://www.openstreetmap.org/{t}/{id}")
                }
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
                None,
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

fn tags_for_element(bytes: &[u8], kind: &str, id: u64) -> Option<HashMap<String, String>> {
    let body: OsmMapResp = serde_json::from_slice(bytes).ok()?;
    let mut matching = body
        .elements
        .into_iter()
        .filter(|e| e.elem_type == kind && e.id == id);
    let element = matching.next()?;
    matching.next().is_none().then_some(element.tags)
}

fn matched_document_place(
    entity: &str,
    locality: &str,
    features: Vec<PhotonFeature>,
) -> DocumentPlaceLookup {
    let normalized = |s: &str| {
        fold_ascii(s)
            .split(|c: char| !c.is_alphanumeric())
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let entity = normalized(entity);
    let Some(locality) = Locality::parse(locality) else {
        return DocumentPlaceLookup::default();
    };
    if entity.is_empty() {
        return DocumentPlaceLookup::default();
    }
    let clean = |value: &str| {
        value.len() <= 240 && !value.is_empty() && !value.chars().any(char::is_control)
    };
    let mut objects = std::collections::BTreeMap::<
        String,
        (UnverifiedDocumentPlace, Option<DocumentPlace>),
    >::new();
    for feature in features.into_iter().take(10) {
        let p = feature.properties;
        let Some((kind, id)) = element_key(&p) else {
            continue;
        };
        if !matches!(
            p.osm_key.as_deref(),
            Some(
                "tourism"
                    | "historic"
                    | "amenity"
                    | "leisure"
                    | "natural"
                    | "man_made"
                    | "shop"
                    | "office"
            )
        ) {
            continue;
        }
        let Some(name) = p
            .name
            .filter(|name| clean(name) && normalized(name) == entity)
        else {
            continue;
        };
        let city = p.city.filter(|v| clean(v));
        let district = p.district.filter(|v| clean(v));
        let reported_locality = p.locality.filter(|v| clean(v));
        let code = p
            .countrycode
            .filter(|v| v.len() == 2 && v.bytes().all(|b| b.is_ascii_alphabetic()))
            .map(|v| v.to_ascii_uppercase());
        let label = p.country.filter(|v| clean(v));
        let country_path = if label.is_some() {
            "properties.country"
        } else {
            "properties.countrycode"
        };
        let country = label.or_else(|| code.clone());
        let source = format!("https://www.openstreetmap.org/{kind}/{id}");
        let attribution = "© OpenStreetMap contributors (via Photon)";
        let position = feature.geometry.as_ref().and_then(|geo| {
            let [lon, lat, ..] = geo.coordinates.as_slice() else {
                return None;
            };
            ((-90.0..=90.0).contains(lat) && (-180.0..=180.0).contains(lon)).then_some((*lat, *lon))
        });
        let location = city.as_ref().and_then(|city| {
            let label = country
                .as_ref()
                .map_or_else(|| city.clone(), |country| format!("{city}, {country}"));
            Locality::parse(&label)
        });
        let (reason, place) = match (&city, location.as_ref(), position) {
            (_, None, _) => (PlaceVerificationReason::CityUnconfirmed, None),
            (_, Some(place), _) if place.municipality() != locality.municipality() => {
                (PlaceVerificationReason::CityConflict, None)
            }
            (_, Some(place), _)
                if code.as_deref().is_some_and(|iso| {
                    [locality.country_code(), place.country_code()]
                        .into_iter()
                        .flatten()
                        .any(|c| c != iso)
                }) =>
            {
                (PlaceVerificationReason::CountryConflict, None)
            }
            (_, Some(place), _) if locality.compare(place) == LocalityMatch::Conflict => {
                (PlaceVerificationReason::CountryConflict, None)
            }
            (_, Some(place), _) if locality.compare(place) == LocalityMatch::Unconfirmed => {
                (PlaceVerificationReason::CountryUnconfirmed, None)
            }
            (_, _, None) => (PlaceVerificationReason::InvalidCoordinates, None),
            (Some(city), Some(_), Some((lat, lon))) => {
                let mut field_sources = std::collections::BTreeMap::from([
                    ("name".into(), "properties.name".into()),
                    ("locality".into(), "properties.city".into()),
                    ("lat".into(), "geometry.coordinates[1]".into()),
                    ("lon".into(), "geometry.coordinates[0]".into()),
                ]);
                if district.is_some() {
                    field_sources.insert("district".into(), "properties.district".into());
                }
                if country.is_some() {
                    field_sources.insert("country".into(), country_path.into());
                }
                let postal_code = p.postcode.filter(|v| clean(v) && v.len() <= 24);
                if postal_code.is_some() {
                    field_sources.insert("postal_code".into(), "properties.postcode".into());
                }
                let street_address = p.street.filter(|v| clean(v)).map(|street| {
                    let mut fields = vec![street];
                    let mut path = "properties.street".to_string();
                    if let Some(number) = p.housenumber.filter(|v| clean(v) && v.len() <= 32) {
                        fields.push(number);
                        path.push_str(" + properties.housenumber");
                    }
                    field_sources.insert("street_address".into(), path);
                    fields.join(" ")
                });
                (
                    PlaceVerificationReason::AmbiguousMatch,
                    Some(DocumentPlace {
                        name: name.clone(),
                        locality: city.clone(),
                        district: district.clone(),
                        country: country.clone(),
                        osm_source_url: source.clone(),
                        attribution: attribution.into(),
                        lat,
                        lon,
                        street_address,
                        postal_code,
                        field_sources,
                    }),
                )
            }
            (None, _, _) => (PlaceVerificationReason::CityUnconfirmed, None),
        };
        let candidate = UnverifiedDocumentPlace {
            name,
            osm_source_url: source.clone(),
            attribution: attribution.into(),
            reported_city: city,
            reported_district: district,
            reported_locality,
            reported_country: country,
            reason,
        };
        match objects.entry(source) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert((candidate, place));
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                let (previous, previous_place) = slot.get_mut();
                if previous_place != &place
                    || previous.reported_city != candidate.reported_city
                    || previous.reported_district != candidate.reported_district
                    || previous.reported_locality != candidate.reported_locality
                    || previous.reported_country != candidate.reported_country
                    || previous.reason != candidate.reason
                {
                    previous.reason = PlaceVerificationReason::ConflictingObject;
                    *previous_place = None;
                }
            }
        }
    }
    // A named object in a demonstrably different city is a disambiguated
    // homonym. An unresolved municipality can still be the requested venue.
    let plausible = objects
        .values()
        .filter(|(candidate, _)| {
            !matches!(
                candidate.reason,
                PlaceVerificationReason::CityConflict | PlaceVerificationReason::CountryConflict
            )
        })
        .count();
    let mut result = DocumentPlaceLookup::default();
    for (candidate, place) in objects.into_values() {
        if plausible == 1 && place.is_some() {
            result.place = place;
        } else {
            result.unverified.push(candidate);
        }
    }
    result
}

fn photon_feature_to_hits(
    feat: PhotonFeature,
    tags: HashMap<String, String>,
    near: Option<GeoNear>,
) -> Vec<RawHit> {
    let p = feat.properties;
    let Some((kind, id)) = element_key(&p) else {
        return Vec::new();
    };
    let osm_url = format!("https://www.openstreetmap.org/{kind}/{id}");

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

/// Strip only unambiguous requests for a venue attribute. Keep the
/// original spelling, locality and articles inside the place name.
fn venue_subject(raw: &str) -> &str {
    let query = raw.trim();
    if query.contains(['"', ':', '|'])
        || query.split_whitespace().any(|w| w.starts_with(['-', '+']))
    {
        return query;
    }
    let text = query.trim_matches(['¿', '?']).trim();
    // Count original words when slicing: folding can change their byte length.
    let words: Vec<_> = text.split_whitespace().collect();
    let folded: Vec<_> = words.iter().map(|w| fold_ascii(w)).collect();
    let parts: Vec<_> = folded.iter().map(String::as_str).collect();
    let start = match parts.as_slice() {
        ["opening" | "visiting", "hours", "of" | "for" | "at", ..]
        | ["phone", "number", "of" | "for" | "at", ..]
        | ["site", "officiel", "de" | "du", ..] => 3,
        [
            "horario" | "horarios" | "telefono" | "direccion",
            "de" | "del",
            ..,
        ]
        | ["horaires" | "adresse", "du" | "de", ..]
        | ["orari" | "indirizzo", "di" | "del", ..]
        | ["horario" | "telefone", "do" | "da", ..]
        | ["offnungszeiten", "von", ..]
        | ["hours" | "address" | "website", "of" | "for" | "at", ..] => 2,
        _ => 0,
    };
    if start > 0 && words.len() > start {
        return words[..start].iter().fold(text, |rest, word| {
            rest.strip_prefix(*word).unwrap_or(rest).trim_start()
        });
    }
    if let [.., "opening" | "visiting", "hours"] | [.., "phone", "number"] = parts.as_slice()
        && words.len() > 2
    {
        return words[words.len() - 2..]
            .iter()
            .rev()
            .fold(text, |rest, word| {
                rest.strip_suffix(*word).unwrap_or(rest).trim_end()
            });
    }
    query
}

fn primary_poi_query(subject: &str) -> String {
    let mut words: Vec<_> = subject.split_whitespace().collect();
    if words.len() >= 3
        && COUNTRY_SUFFIXES
            .iter()
            .any(|c| words.last().unwrap().eq_ignore_ascii_case(c))
    {
        words.pop();
    }
    words.join(" ")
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
    if s.contains(char::is_whitespace) || s.contains([';', '\\']) || s.chars().any(char::is_control)
    {
        return None;
    }
    let value = if s.starts_with("http://") || s.starts_with("https://") {
        s.to_owned()
    } else if s.contains('.') && !s.contains("://") && !s.starts_with('/') {
        format!("https://{s}")
    } else {
        return None;
    };
    let parsed = url::Url::parse(&value).ok()?;
    (parsed.has_host() && parsed.username().is_empty() && parsed.password().is_none())
        .then_some(value)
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
    fn structured_places_require_a_matching_municipality_and_unambiguous_object() {
        let point = |name: &str,
                     city: Option<&str>,
                     district: Option<&str>,
                     id: u64|
         -> PhotonFeature {
            serde_json::from_value(
                serde_json::json!({"geometry":{"coordinates":[-3.68,40.40]},"properties":{
                    "name": name, "city": city, "district": district, "osm_id": id, "osm_type": "W", "osm_key": "tourism",
                    "osm_value":"museum", "street":"Calle Mayor", "housenumber":"3", "postcode":"28007"
                }}),
            ).unwrap()
        };
        let matching = || point("Museo Ejemplo", Some("Madrid"), Some("Centro"), 23);
        let conflict = || point("Museo Ejemplo", Some("Cuenca"), Some("Madrid"), 2);
        let search = |features| matched_document_place("Museo Ejemplo", "Madrid", features);
        let result = search(vec![conflict(), matching(), matching()]);
        let facts = result.place.unwrap();
        assert_eq!(facts.osm_source_url, "https://www.openstreetmap.org/way/23");
        assert_eq!(facts.locality, "Madrid");
        assert_eq!(facts.district.as_deref(), Some("Centro"));
        assert_eq!(facts.street_address.as_deref(), Some("Calle Mayor 3"));
        assert_eq!(facts.postal_code.as_deref(), Some("28007"));
        assert_eq!(
            result.unverified[0].reason,
            PlaceVerificationReason::CityConflict
        );
        assert_eq!(
            result.unverified[0].reported_city.as_deref(),
            Some("Cuenca")
        );
        assert_eq!(
            result.unverified[0].reported_district.as_deref(),
            Some("Madrid")
        );

        let district_only = search(vec![conflict()]);
        assert!(district_only.place.is_none());
        assert_eq!(
            district_only.unverified[0].reason,
            PlaceVerificationReason::CityConflict
        );
        let missing_city = search(vec![point("Museo Ejemplo", None, Some("Madrid"), 2)]);
        assert!(missing_city.place.is_none());
        assert_eq!(
            missing_city.unverified[0].reason,
            PlaceVerificationReason::CityUnconfirmed
        );
        let competitors = search(vec![
            matching(),
            point("Museo Ejemplo", Some("Madrid"), Some("Centro"), 26),
        ]);
        assert!(competitors.place.is_none());
        assert!(
            competitors
                .unverified
                .iter()
                .all(|c| c.reason == PlaceVerificationReason::AmbiguousMatch)
        );
        let duplicate_conflict = search(vec![
            matching(),
            point("Museo Ejemplo", Some("Cuenca"), Some("Madrid"), 23),
        ]);
        assert!(duplicate_conflict.place.is_none());
        assert_eq!(
            duplicate_conflict.unverified[0].reason,
            PlaceVerificationReason::ConflictingObject
        );
        let wrong_entity = search(vec![point(
            "Tienda del Museo Ejemplo",
            Some("Madrid"),
            None,
            25,
        )]);
        assert!(wrong_entity.place.is_none());
        assert!(wrong_entity.unverified.is_empty());
    }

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
    fn primary_query_removes_attribute_phrases_but_preserves_names() {
        assert_eq!(
            primary_poi_query("Hola Coffee Roastery Madrid España"),
            "Hola Coffee Roastery Madrid"
        );
        for (raw, expected) in [
            ("¿Horario del Museo del Vino?", "Museo del Vino"),
            ("Teléfono  de La Bodega", "La Bodega"),
            ("Opening hours of The Opera House", "The Opera House"),
            ("École Lumière visiting hours", "École Lumière"),
            ("Öffnungszeiten von Café Stern", "Café Stern"),
            ("Telefone do Museu Nacional", "Museu Nacional"),
            ("orari del Museo della Carta", "Museo della Carta"),
            ("Adresse du Café des Arts", "Café des Arts"),
            ("Opening Hours", "Opening Hours"),
            ("The Hours Hotel", "The Hours Hotel"),
            ("address of", "address of"),
            (
                "phone number for \"The Shop\"",
                "phone number for \"The Shop\"",
            ),
        ] {
            assert_eq!(venue_subject(raw), expected, "{raw}");
        }
    }

    #[test]
    fn confirms_tags_belong_to_the_requested_osm_element() {
        let body = br#"{"elements":[
            {"type":"node","id":9,"tags":{"phone":"wrong type"}},
            {"type":"way","id":3,"tags":{"phone":"wrong id"}},
            {"type":"way","id":9,"tags":{"phone":"correct"}}
        ]}"#;
        assert_eq!(
            tags_for_element(body, "way", 9).unwrap()["phone"],
            "correct"
        );
        assert!(tags_for_element(body, "way", 11).is_none());
        let ambiguous = br#"{"elements":[{"type":"way","id":9},{"type":"way","id":9}]}"#;
        assert!(tags_for_element(ambiguous, "way", 9).is_none());
        for tag in [
            "https://me:pass@foo.example",
            "https://",
            "ftp://foo.example",
            "name@host.example",
            "x.example;y.example",
        ] {
            assert!(normalize_web_tag(tag).is_none(), "{tag}");
        }
    }

    #[test]
    fn distinguishes_no_answer_from_an_answer_with_no_matches() {
        let error = || provider_error("paced: no slot");
        assert!(choose_answer(Some(error()), Err(error())).is_err());
        assert!(choose_answer(Some(error()), Ok(vec![])).unwrap().is_empty());
        assert!(choose_answer(None, Err(error())).unwrap().is_empty());
        assert!(serde_json::from_str::<PhotonResp>("{}").is_err());
        assert!(serde_json::from_str::<OsmMapResp>(r#"{"error":"unavailable"}"#).is_err());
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
