use crate::providers::{ProviderQuery, RawHit, SearchProvider, until_deadline};
use async_trait::async_trait;
use governor::clock::DefaultClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use pirgano_core::{GeoNear, PirganoError, PlaceMetadata, Result, SearchCategory};
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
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
    "portugal", "japan", "japón", "japon", "scotland", "escocia", "england", "wales", "uk", "usa",
];

const MULTI_WORD_COUNTRIES: &[(&str, &str)] = &[
    ("united", "kingdom"),
    ("reino", "unido"),
    ("united", "states"),
    ("estados", "unidos"),
    ("northern", "ireland"),
    ("gran", "bretaña"),
    ("great", "britain"),
];

/// Wikidata CC0 open entity search (`wbsearchentities` + `wbgetentities`).
/// Extracts verified official websites (`P856`), coordinates (`P625`), multilingual descriptions,
/// and exact Wikipedia sitelinks for municipalities, museums, monuments, companies, and projects.
pub struct WikidataProvider {
    client: Client,
    limiter: Arc<RateLimiter<NotKeyed, InMemoryState, DefaultClock>>,
}

impl WikidataProvider {
    /// Waits up to 650 ms for a `www.wikidata.org` request slot.
    async fn slot(&self) -> bool {
        tokio::time::timeout(Duration::from_millis(650), self.limiter.until_ready())
            .await
            .is_ok()
    }

    pub fn new(client: Client) -> Self {
        // Polite pacing (~1.6 req/s, burst 2) so 50-place batch runs never trigger Wikimedia HTTP 429.
        let quota = Quota::with_period(Duration::from_millis(600))
            .expect("valid period")
            .allow_burst(NonZeroU32::new(2).unwrap());
        Self {
            client,
            limiter: Arc::new(RateLimiter::direct(quota)),
        }
    }
}

#[derive(Deserialize)]
struct WbSearchResp {
    #[serde(default)]
    search: Vec<WbSearchItem>,
}

#[derive(Deserialize)]
struct WbSearchItem {
    id: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
struct WbEntitiesResp {
    #[serde(default)]
    entities: HashMap<String, Value>,
}

#[async_trait]
impl SearchProvider for WikidataProvider {
    fn name(&self) -> &'static str {
        "wikidata"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let cleaned =
            strip_trailing_country(&crate::query_utils::normalize_place_abbreviations(&q.query));
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }

        let lang = normalize_lang(&q.lang);
        let geo_fut = async {
            if let Some(near) = q.near {
                self.query_geo_sparql(near, &cleaned, &lang, q.category)
                    .await
            } else {
                Vec::new()
            }
        };

        let text_fut = async {
            // Polite bounded pacing (~600ms interval): wait briefly for a slot instead of
            // silently dropping text search on back-to-back batch queries, while still avoiding
            // HTTP 429 bursts. Only the text search waits: the Geo-SPARQL query (another
            // service) runs meanwhile.
            // Every `www.wikidata.org` request takes its own slot: one slot per search let a
            // 0.8 searches/s bench send ~2.4 requests/s and drew HTTP 429 on 1 search in 5.
            if !self.slot().await {
                return Ok(Vec::new());
            }
            let mut items = self.wb_search(&cleaned, &lang, 5).await?;
            // With `near` the Geo-SPARQL query already covers the surroundings: skip the
            // CirrusSearch retry (one more sequential request) there.
            if items.is_empty() && q.near.is_none() && self.slot().await {
                let cirrus_q = build_cirrus_fallback_query(&cleaned);
                items = self.wb_cirrus_search(&cirrus_q, 5).await;
            }
            if items.is_empty() {
                return Ok(Vec::new());
            }

            // Filter out obvious disambiguation/surname/unrelated noise unless explicitly requested
            let filtered: Vec<WbSearchItem> = items
                .into_iter()
                .filter(|item| {
                    let desc = item
                        .description
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    !is_noisy_wikidata_desc(&desc, q.category)
                })
                .take(q.limit.clamp(1, 4))
                .collect();

            if filtered.is_empty() {
                return Ok(Vec::new());
            }

            let ids: Vec<String> = filtered.iter().map(|i| i.id.clone()).collect();
            // No slot: keep the search hits, without the entity details.
            let entities = if self.slot().await {
                self.wb_get_entities(&ids, &lang).await.unwrap_or_default()
            } else {
                HashMap::new()
            };

            let mut hits = Vec::new();
            for item in filtered {
                let entity = entities.get(&item.id);
                let title = item
                    .label
                    .filter(|l| !l.is_empty() && l != &item.id)
                    .or_else(|| entity.and_then(|e| extract_entity_label(e, &lang)))
                    .unwrap_or_else(|| item.id.clone());
                let official_web = entity
                    .and_then(extract_p856)
                    .filter(|w| !is_generic_municipal_homepage(w, &cleaned));
                let coords = entity.and_then(extract_p625);
                let mut dist_km = None;
                if let (Some(near), Some((lat, lon))) = (q.near, coords) {
                    let d = near.distance_km(lat, lon);
                    if d > near.clamped_radius_km() {
                        continue;
                    }
                    dist_km = Some((d * 100.0).round() / 100.0);
                }
                let mut wiki_urls = entity
                    .map(|e| extract_sitelink_urls_for_near(e, &lang, q.near))
                    .unwrap_or_default();
                let wiki_url = if wiki_urls.is_empty() {
                    None
                } else {
                    Some(wiki_urls.remove(0))
                };
                let mut extra_urls = entity.map(extract_heritage_urls).unwrap_or_default();
                extra_urls.extend(wiki_urls);
                let images = entity.and_then(extract_p18_image).into_iter().collect();
                push_entity_hits(
                    &mut hits,
                    &item.id,
                    &title,
                    item.description.as_deref(),
                    official_web,
                    wiki_url,
                    extra_urls,
                    images,
                    coords,
                    dist_km,
                );
            }
            Ok(hits)
        };

        // Each half stops at the caller's deadline with what it has: a slow Geo-SPARQL answer
        // never costs the text hits, nor the other way round.
        let (text_res, geo_hits) = tokio::join!(
            until_deadline(q.deadline, async { Some(text_fut.await) }),
            until_deadline(q.deadline, geo_fut)
        );
        let text_res = text_res.unwrap_or_else(|| Ok(Vec::new()));

        let mut combined = Vec::new();
        let mut seen_urls: HashSet<String> = HashSet::new();

        // Geo-SPARQL hits (physically verified within ~450m) go first when present
        for h in geo_hits {
            if seen_urls.insert(h.url.clone()) {
                combined.push(h);
            }
        }

        match text_res {
            Ok(text_hits) => {
                for h in text_hits {
                    if seen_urls.insert(h.url.clone()) {
                        combined.push(h);
                    }
                }
                Ok(combined)
            }
            Err(e) => {
                if !combined.is_empty() {
                    Ok(combined)
                } else {
                    Err(e)
                }
            }
        }
    }
}

impl WikidataProvider {
    async fn wb_search(&self, query: &str, lang: &str, limit: usize) -> Result<Vec<WbSearchItem>> {
        let fut = async {
            let resp = self
                .client
                .get("https://www.wikidata.org/w/api.php")
                .query(&[
                    ("action", "wbsearchentities"),
                    ("search", query),
                    ("language", lang),
                    ("uselang", lang),
                    ("format", "json"),
                    ("limit", &limit.to_string()),
                ])
                .send()
                .await
                .map_err(|e| PirganoError::Provider {
                    provider: "wikidata".into(),
                    message: e.to_string(),
                })?;

            if !resp.status().is_success() {
                return Err(PirganoError::Provider {
                    provider: "wikidata".into(),
                    message: format!("HTTP {}", resp.status()),
                });
            }
            let body: WbSearchResp = resp.json().await.map_err(|e| PirganoError::Provider {
                provider: "wikidata".into(),
                message: format!("decode: {e}"),
            })?;
            Ok(body.search)
        };

        tokio::time::timeout(Duration::from_millis(1_200), fut)
            .await
            .map_err(|_| PirganoError::Provider {
                provider: "wikidata".into(),
                message: "timeout".into(),
            })?
    }

    /// Full-text CirrusSearch fallback (`action=query&list=search&srnamespace=0`) that finds
    /// Wikidata entities even when prefix-only `wbsearchentities` returns empty.
    async fn wb_cirrus_search(&self, query: &str, limit: usize) -> Vec<WbSearchItem> {
        #[derive(Deserialize)]
        struct CirrusResp {
            #[serde(default)]
            query: Option<CirrusQuery>,
        }
        #[derive(Deserialize)]
        struct CirrusQuery {
            #[serde(default)]
            search: Vec<CirrusItem>,
        }
        #[derive(Deserialize)]
        struct CirrusItem {
            title: String,
            #[serde(default)]
            snippet: String,
        }

        let fut = async {
            let resp = self
                .client
                .get("https://www.wikidata.org/w/api.php")
                .query(&[
                    ("action", "query"),
                    ("list", "search"),
                    ("srsearch", query),
                    ("srnamespace", "0"),
                    ("srlimit", &limit.to_string()),
                    ("format", "json"),
                ])
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let body: CirrusResp = resp.json().await.ok()?;
            Some(
                body.query
                    .map(|q| q.search)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|i| i.title.starts_with('Q'))
                    .map(|i| WbSearchItem {
                        id: i.title,
                        label: None,
                        description: (!i.snippet.trim().is_empty()).then(|| i.snippet),
                    })
                    .collect::<Vec<_>>(),
            )
        };

        tokio::time::timeout(Duration::from_millis(1_200), fut)
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    async fn wb_get_entities(&self, ids: &[String], lang: &str) -> Option<HashMap<String, Value>> {
        let joined = ids.join("|");
        let langs = if lang == "en" {
            "en|es|ca|gl|eu|pt|it|de|fr|ja".to_string()
        } else {
            format!("{lang}|en|es|ca|gl|eu|pt|it|de|fr|ja")
        };
        let fut = async {
            let resp = self
                .client
                .get("https://www.wikidata.org/w/api.php")
                .query(&[
                    ("action", "wbgetentities"),
                    ("ids", joined.as_str()),
                    ("props", "claims|sitelinks|labels|descriptions"),
                    ("languages", langs.as_str()),
                    ("format", "json"),
                ])
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let body: WbEntitiesResp = resp.json().await.ok()?;
            Some(body.entities)
        };
        tokio::time::timeout(Duration::from_millis(1_300), fut)
            .await
            .ok()
            .flatten()
    }

    /// Direct fast JSON rescue for known Wikidata QIDs (e.g. discovered from OSM `wikidata=Q...`
    /// tags when SPARQL suffers a transient HTTP 429/503 or misses the entity). Uses `wbgetentities`
    /// (~150ms) and extracts official website (`P856`), native/regional Wikipedia sitelinks,
    /// national heritage registers (`P1702` SIPA, `P1700` DGPC, `P709` HES, `P718` Canmore,
    /// `P1216` NHLE, `P380` Mérimée, `P1600` IPAC, `P973` described-at), Commons Category (`P373`),
    /// and image (`P18`).
    pub async fn fetch_by_qids(
        &self,
        qids: &[String],
        lang: &str,
        query: &str,
        near: Option<GeoNear>,
    ) -> Vec<RawHit> {
        let clean_ids: Vec<String> = qids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| {
                s.starts_with('Q') && s.len() >= 2 && s[1..].chars().all(|c| c.is_ascii_digit())
            })
            .take(4)
            .collect();
        if clean_ids.is_empty() {
            return Vec::new();
        }
        let norm_lang = normalize_lang(lang);
        let pref_lang = near
            .map(|n| coarse_local_lang(n, &norm_lang))
            .unwrap_or_else(|| norm_lang.clone());
        let Some(entities) = self.wb_get_entities(&clean_ids, &pref_lang).await else {
            return Vec::new();
        };
        let cleaned_q =
            strip_trailing_country(&crate::query_utils::normalize_place_abbreviations(query));
        let mut hits = Vec::new();
        for qid in &clean_ids {
            let Some(entity) = entities.get(qid) else {
                continue;
            };
            let title = extract_entity_label(entity, &pref_lang)
                .or_else(|| extract_entity_label(entity, &norm_lang))
                .unwrap_or_else(|| qid.clone());
            let desc = extract_entity_description(entity, &pref_lang)
                .or_else(|| extract_entity_description(entity, &norm_lang));
            let official_web =
                extract_p856(entity).filter(|w| !is_generic_municipal_homepage(w, &cleaned_q));
            let coords = extract_p625(entity);
            let dist_km = match (near, coords) {
                (Some(n), Some((lat, lon))) => {
                    let d = n.distance_km(lat, lon);
                    if d > n.clamped_radius_km() {
                        continue;
                    }
                    Some((d * 100.0).round() / 100.0)
                }
                _ => None,
            };
            let mut wiki_urls = extract_sitelink_urls_for_near(entity, &pref_lang, near);
            let wiki_url = if wiki_urls.is_empty() {
                None
            } else {
                Some(wiki_urls.remove(0))
            };
            let mut extra_urls = extract_heritage_urls(entity);
            extra_urls.extend(wiki_urls);
            let images = extract_p18_image(entity).into_iter().collect();
            push_entity_hits(
                &mut hits,
                qid,
                &title,
                desc.as_deref(),
                official_web,
                wiki_url,
                extra_urls,
                images,
                coords,
                dist_km,
            );
        }
        hits
    }

    /// Spatial lookup via Wikidata Query Service (`SERVICE wikibase:around`, CC0, zero API key).
    /// Finds entities physically within <= 450 m of `(lat, lon)` regardless of name spelling or script,
    /// returning official website (`P856`), local/English Wikipedia sitelinks, and exact distance.
    /// Retries once politely (300 ms) on transient HTTP 429/500/502/503. Always non-fatal so
    /// Blazegraph slowness never breaks or trips the circuit breaker.
    async fn query_geo_sparql(
        &self,
        near: GeoNear,
        query: &str,
        lang: &str,
        category: SearchCategory,
    ) -> Vec<RawHit> {
        let radius_km = near.clamped_radius_km().min(0.45).max(0.15);
        let local_lang = coarse_local_lang(near, lang);
        let lang_list = build_label_lang_list(&local_lang);
        let extra_ca = is_catalonia_area(near) && local_lang != "ca";
        let extra_gl = is_galicia_area(near) && local_lang != "gl";
        let extra_eu = is_basque_area(near) && local_lang != "eu";
        let extra_de = is_south_tyrol_area(near) && local_lang != "de";

        let wiki_local_clause = if local_lang != "en" {
            format!(
                "OPTIONAL {{ ?wikiLocal schema:about ?item ; schema:isPartOf <https://{local_lang}.wikipedia.org/> . }}"
            )
        } else {
            String::new()
        };
        let wiki_ca_clause = if extra_ca {
            "OPTIONAL { ?wikiCa schema:about ?item ; schema:isPartOf <https://ca.wikipedia.org/> . }"
        } else {
            ""
        };
        let wiki_gl_clause = if extra_gl {
            "OPTIONAL { ?wikiGl schema:about ?item ; schema:isPartOf <https://gl.wikipedia.org/> . }"
        } else {
            ""
        };
        let wiki_eu_clause = if extra_eu {
            "OPTIONAL { ?wikiEu schema:about ?item ; schema:isPartOf <https://eu.wikipedia.org/> . }"
        } else {
            ""
        };
        let wiki_de_clause = if extra_de {
            "OPTIONAL { ?wikiDe schema:about ?item ; schema:isPartOf <https://de.wikipedia.org/> . }"
        } else {
            ""
        };
        let select_ca = if extra_ca { " ?wikiCa" } else { "" };
        let select_gl = if extra_gl { " ?wikiGl" } else { "" };
        let select_eu = if extra_eu { " ?wikiEu" } else { "" };
        let select_de = if extra_de { " ?wikiDe" } else { "" };

        let sparql = format!(
            "SELECT ?item ?itemLabel ?itemDesc ?dist ?loc ?web ?wikiLocal{select_ca}{select_gl}{select_eu}{select_de} ?wikiEn ?hes ?nhle ?sipa ?dgpc ?merimee ?described ?commonsCat ?img WHERE {{ \
               {{ SELECT ?item ?loc ?dist WHERE {{ \
                 SERVICE wikibase:around {{ \
                   ?item wdt:P625 ?loc . \
                   bd:serviceParam wikibase:center \"Point({lon:.6} {lat:.6})\"^^geo:wktLiteral . \
                   bd:serviceParam wikibase:radius \"{radius_km:.2}\" . \
                   bd:serviceParam wikibase:distance ?dist . \
                 }} \
               }} ORDER BY ?dist LIMIT 14 }} \
               OPTIONAL {{ ?item wdt:P856 ?web . }} \
               OPTIONAL {{ ?item wdt:P709 ?hes . }} \
               OPTIONAL {{ ?item wdt:P1216 ?nhle . }} \
               OPTIONAL {{ ?item wdt:P1702 ?sipa . }} \
               OPTIONAL {{ ?item wdt:P1700 ?dgpc . }} \
               OPTIONAL {{ ?item wdt:P380 ?merimee . }} \
               OPTIONAL {{ ?item wdt:P973 ?described . }} \
               OPTIONAL {{ ?item wdt:P373 ?commonsCat . }} \
               OPTIONAL {{ ?item wdt:P18 ?img . }} \
               {wiki_local_clause} \
               {wiki_ca_clause} \
               {wiki_gl_clause} \
               {wiki_eu_clause} \
               {wiki_de_clause} \
               OPTIONAL {{ ?wikiEn schema:about ?item ; schema:isPartOf <https://en.wikipedia.org/> . }} \
               SERVICE wikibase:label {{ \
                 bd:serviceParam wikibase:language \"{lang_list}\" . \
                 ?item rdfs:label ?itemLabel . \
                 ?item schema:description ?itemDesc . \
               }} \
             }} ORDER BY ?dist",
            lon = near.lon,
            lat = near.lat,
            radius_km = radius_km,
            wiki_local_clause = wiki_local_clause,
            wiki_ca_clause = wiki_ca_clause,
            wiki_gl_clause = wiki_gl_clause,
            wiki_eu_clause = wiki_eu_clause,
            wiki_de_clause = wiki_de_clause,
            select_ca = select_ca,
            select_gl = select_gl,
            select_eu = select_eu,
            select_de = select_de,
            lang_list = lang_list,
        );

        let fut = async {
            for attempt in 0..2u8 {
                let resp = match self
                    .client
                    .get("https://query.wikidata.org/sparql")
                    .header("Accept", "application/sparql-results+json")
                    .query(&[("query", sparql.as_str())])
                    .send()
                    .await
                {
                    Ok(r) => r,
                    Err(_) => {
                        if attempt == 0 {
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            continue;
                        }
                        return None;
                    }
                };
                let status = resp.status().as_u16();
                if matches!(status, 429 | 500 | 502 | 503) && attempt == 0 {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    continue;
                }
                if !resp.status().is_success() {
                    return None;
                }
                let val: Value = resp.json().await.ok()?;
                return Some(parse_geo_sparql_response(&val, near, query, category));
            }
            None
        };

        tokio::time::timeout(Duration::from_millis(3_200), fut)
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
    }
}

#[allow(clippy::too_many_arguments)]
fn push_entity_hits(
    hits: &mut Vec<RawHit>,
    qid: &str,
    title: &str,
    description: Option<&str>,
    official_web: Option<String>,
    wiki_url: Option<String>,
    extra_urls: Vec<String>,
    images: Vec<String>,
    coords: Option<(f64, f64)>,
    dist_km: Option<f64>,
) {
    let mut details = Vec::new();
    if let Some(desc) = description {
        let trimmed = desc.trim();
        if !trimmed.is_empty() {
            details.push(trimmed.to_string());
        }
    }
    details.push(format!("Wikidata: {qid}"));
    if let Some((lat, lon)) = coords {
        details.push(format!("Coords: {lat:.6}, {lon:.6}"));
    }
    if let Some(web) = &official_web {
        details.push(format!("Official website: {web}"));
    }
    let snippet = details.join(" | ");

    let place_meta = PlaceMetadata {
        website: official_web.clone(),
        opening_hours: None,
        phone: None,
        address: None,
        wikidata: Some(qid.to_string()),
        wikipedia: wiki_url.clone(),
        osm_url: None,
        lat: coords.map(|(la, _)| la),
        lon: coords.map(|(_, lo)| lo),
        distance_km: dist_km,
        images,
    };
    let meta_opt = (!place_meta.is_empty()).then_some(place_meta);

    let mut urls_to_emit: Vec<String> = Vec::new();
    if let Some(web) = official_web {
        urls_to_emit.push(web);
    }
    if let Some(wiki) = wiki_url {
        if !urls_to_emit.contains(&wiki) {
            urls_to_emit.push(wiki);
        }
    }
    for u in extra_urls {
        if !urls_to_emit.contains(&u) && urls_to_emit.len() < 4 {
            urls_to_emit.push(u);
        }
    }

    if urls_to_emit.is_empty() {
        hits.push(RawHit {
            url: format!("https://www.wikidata.org/wiki/{qid}"),
            title: title.to_string(),
            snippet,
            published_at: None,
            social: None,
            place: meta_opt,
        });
    } else {
        for url in urls_to_emit {
            hits.push(RawHit {
                url,
                title: title.to_string(),
                snippet: snippet.clone(),
                published_at: None,
                social: None,
                place: meta_opt.clone(),
            });
        }
    }
}

struct GeoCandidate {
    qid: String,
    label: String,
    desc: Option<String>,
    dist_km: f64,
    coords: Option<(f64, f64)>,
    web: Option<String>,
    wiki: Option<String>,
    extra_urls: Vec<String>,
    images: Vec<String>,
}

fn parse_geo_sparql_response(
    val: &Value,
    near: GeoNear,
    query: &str,
    category: SearchCategory,
) -> Vec<RawHit> {
    let Some(bindings) = val
        .get("results")
        .and_then(|r| r.get("bindings"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let mut order: Vec<String> = Vec::new();
    let mut by_qid: HashMap<String, GeoCandidate> = HashMap::new();

    for row in bindings {
        let Some(item_uri) = sparql_str(row, "item") else {
            continue;
        };
        let Some(qid) = item_uri.rsplit('/').next().filter(|s| s.starts_with('Q')) else {
            continue;
        };
        let label = sparql_str(row, "itemLabel")
            .unwrap_or(qid)
            .trim()
            .to_string();
        if label.is_empty() || label == qid {
            continue;
        }
        let desc = sparql_str(row, "itemDesc").map(|s| s.trim().to_string());
        let coords = sparql_str(row, "loc").and_then(parse_wkt_point);
        let dist_km = sparql_str(row, "dist")
            .and_then(|s| s.parse::<f64>().ok())
            .or_else(|| coords.map(|(la, lo)| near.distance_km(la, lo)))
            .unwrap_or(0.5);
        let web = sparql_str(row, "web")
            .map(str::trim)
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            .map(ToString::to_string);
        let wiki = sparql_str(row, "wikiLocal")
            .or_else(|| sparql_str(row, "wikiCa"))
            .or_else(|| sparql_str(row, "wikiGl"))
            .or_else(|| sparql_str(row, "wikiEu"))
            .or_else(|| sparql_str(row, "wikiDe"))
            .or_else(|| sparql_str(row, "wikiEn"))
            .map(ToString::to_string);

        let mut row_extras: Vec<String> = Vec::new();
        for extra_w in [
            sparql_str(row, "wikiCa"),
            sparql_str(row, "wikiGl"),
            sparql_str(row, "wikiEu"),
            sparql_str(row, "wikiDe"),
            sparql_str(row, "wikiEn"),
        ]
        .into_iter()
        .flatten()
        {
            if wiki.as_deref() != Some(extra_w) && !row_extras.iter().any(|x| x == extra_w) {
                row_extras.push(extra_w.to_string());
            }
        }
        if let Some(hes) = sparql_str(row, "hes")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            row_extras.push(format!(
                "https://portal.historicenvironment.scot/designation/{hes}"
            ));
        }
        if let Some(nhle) = sparql_str(row, "nhle")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            row_extras.push(format!(
                "https://historicengland.org.uk/listing/the-list/list-entry/{nhle}"
            ));
        }
        if let Some(sipa) = sparql_str(row, "sipa")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            row_extras.push(format!(
                "http://www.monumentos.gov.pt/Site/APP_PagesUser/SIPA.aspx?id={sipa}"
            ));
        }
        if let Some(dgpc) = sparql_str(row, "dgpc")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            row_extras.push(format!(
                "https://imovel.patrimoniocultural.gov.pt/detalhes.php?code={dgpc}"
            ));
        }
        if let Some(mer) = sparql_str(row, "merimee")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            row_extras.push(format!("https://pop.culture.gouv.fr/notice/merimee/{mer}"));
        }
        if let Some(desc_url) = sparql_str(row, "described")
            .map(str::trim)
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        {
            row_extras.push(desc_url.to_string());
        }
        if let Some(cat) = sparql_str(row, "commonsCat")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let slug = utf8_percent_encode(&cat.replace(' ', "_"), PATH_SET).to_string();
            row_extras.push(format!(
                "https://commons.wikimedia.org/wiki/Category:{slug}"
            ));
        }
        let img_url = sparql_str(row, "img")
            .map(str::trim)
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            .map(|u| format!("{u}?width=1200"));

        let entry = by_qid.entry(qid.to_string()).or_insert_with(|| {
            order.push(qid.to_string());
            GeoCandidate {
                qid: qid.to_string(),
                label: label.clone(),
                desc: desc.clone(),
                dist_km,
                coords,
                web: None,
                wiki: None,
                extra_urls: Vec::new(),
                images: Vec::new(),
            }
        });
        if entry.web.is_none() {
            entry.web = web;
        }
        if entry.wiki.is_none() {
            entry.wiki = wiki;
        }
        for u in row_extras {
            if !entry.extra_urls.contains(&u) {
                entry.extra_urls.push(u);
            }
        }
        if let Some(im) = img_url {
            if !entry.images.contains(&im) {
                entry.images.push(im);
            }
        }
        if entry.coords.is_none() {
            entry.coords = coords;
        }
        if dist_km < entry.dist_km {
            entry.dist_km = dist_km;
        }
    }

    let q_low = query.to_lowercase();
    let wants_lodging = [
        "hotel", "hostel", "hostal", "albergue", "ryokan", "inn", "resort", "lodge",
    ]
    .iter()
    .any(|w| q_low.contains(w));
    let q_tokens: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .map(|t| t.to_lowercase())
        .filter(|t| {
            let is_non_latin = t.chars().any(|c| c as u32 > 0x024F);
            t.chars().count() >= if is_non_latin { 2 } else { 3 }
        })
        .collect();

    let mut hits = Vec::new();
    let mut emitted = 0usize;

    for qid in order {
        let Some(cand) = by_qid.remove(&qid) else {
            continue;
        };
        let desc_low = cand.desc.as_deref().unwrap_or("").to_ascii_lowercase();
        if is_noisy_wikidata_desc(&desc_low, category) {
            continue;
        }
        if matches!(category, SearchCategory::Places)
            && !wants_lodging
            && (desc_low.contains("hotel")
                || desc_low.contains("hostel")
                || desc_low.contains("lodging"))
        {
            continue;
        }

        // Only emit entities that either sit right on top of the coordinates (<= 80 m)
        // OR share a query token/CJK stem within 450 m.
        let hay = format!(
            "{} {} {}",
            cand.label.to_lowercase(),
            desc_low,
            cand.wiki.as_deref().unwrap_or("").to_lowercase()
        );
        let token_matches = q_tokens.iter().any(|t| {
            if hay.contains(t.as_str()) {
                return true;
            }
            let chars: Vec<char> = t.chars().collect();
            if chars.len() >= 3 && chars[0] as u32 > 0x024F && chars[1] as u32 > 0x024F {
                let stem: String = chars[..2].iter().collect();
                return hay.contains(&stem);
            }
            false
        });

        let ultra_close = cand.dist_km <= 0.08;
        if !ultra_close && !token_matches {
            continue;
        }
        // Require at least a website, a Wikipedia article, a heritage register/Commons URL,
        // or a clear title/token match so empty stub QIDs without links don't pollute top results.
        if cand.web.is_none() && cand.wiki.is_none() && cand.extra_urls.is_empty() && !token_matches
        {
            continue;
        }

        let rounded_dist = (cand.dist_km * 100.0).round() / 100.0;
        // Avoid attaching generic town-hall/municipality homepages (e.g. comune.*.it/it-it/home)
        // to specific venues/churches/clubs unless the query asks for the town hall itself.
        let cleaned_web = cand
            .web
            .filter(|w| !is_generic_municipal_homepage(w, query));
        push_entity_hits(
            &mut hits,
            &cand.qid,
            &cand.label,
            cand.desc.as_deref(),
            cleaned_web,
            cand.wiki,
            cand.extra_urls,
            cand.images,
            cand.coords,
            Some(rounded_dist),
        );
        emitted += 1;
        if emitted >= 4 {
            break;
        }
    }

    hits
}

fn sparql_str<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key)?.get("value")?.as_str()
}

/// Returns true when `url` is a shallow municipal/city-hall root homepage (e.g.
/// `https://www.comune.fontaneto.no.it/it-it/home` or `http://www.comune.noale.ve.it`)
/// while the query is asking for a specific venue rather than the municipality itself.
/// Keeps deep venue-specific municipal pages (e.g. `.../mantokuji.html`).
fn is_generic_municipal_homepage(url: &str, query: &str) -> bool {
    let ql = query.to_lowercase();
    if [
        "comune",
        "ayuntamiento",
        "city hall",
        "town hall",
        "municipio",
        "câmara municipal",
        "mairie",
    ]
    .iter()
    .any(|w| ql.contains(w))
    {
        return false;
    }
    let u = url.to_ascii_lowercase();
    let is_muni_host = u.contains("://comune.")
        || u.contains("://www.comune.")
        || u.contains("ayuntamiento")
        || u.contains("munimadrid");
    if !is_muni_host {
        return false;
    }
    let path = u
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split_once('/').map(|(_, p)| p))
        .unwrap_or("")
        .trim_matches('/');
    path.is_empty()
        || path == "home"
        || path == "it-it/home"
        || path == "index.html"
        || path == "index.php"
        || path.contains("el-ayuntamiento/")
}

/// Parses GeoSPARQL WKT `"Point(lon lat)"` into `(lat, lon)`.
fn parse_wkt_point(wkt: &str) -> Option<(f64, f64)> {
    let trimmed = wkt.trim();
    let inner = trimmed
        .strip_prefix("Point(")
        .or_else(|| trimmed.strip_prefix("POINT("))?
        .strip_suffix(')')?;
    let mut parts = inner.split_whitespace();
    let lon: f64 = parts.next()?.parse().ok()?;
    let lat: f64 = parts.next()?.parse().ok()?;
    if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
        Some((lat, lon))
    } else {
        None
    }
}

fn is_noisy_wikidata_desc(desc_low: &str, category: SearchCategory) -> bool {
    if desc_low.contains("wikimedia disambiguation")
        || desc_low.contains("página de desambiguación")
        || desc_low.contains("family name")
        || desc_low.contains("apellido")
        || desc_low.contains("given name")
    {
        return true;
    }
    if matches!(category, SearchCategory::Places)
        && (desc_low == "human"
            || desc_low.starts_with("human ")
            || desc_low.contains("british politician")
            || desc_low.contains("english cricketer")
            || desc_low.contains("footballer"))
    {
        return true;
    }
    false
}

fn is_catalonia_area(near: GeoNear) -> bool {
    (40.5..=42.9).contains(&near.lat) && (0.1..=3.4).contains(&near.lon)
}

fn is_galicia_area(near: GeoNear) -> bool {
    (41.75..=43.85).contains(&near.lat) && (-9.40..=-6.70).contains(&near.lon)
}

fn is_basque_area(near: GeoNear) -> bool {
    (42.45..=43.50).contains(&near.lat) && (-3.50..=-1.70).contains(&near.lon)
}

fn is_south_tyrol_area(near: GeoNear) -> bool {
    (46.2..=47.15).contains(&near.lat) && (10.3..=12.6).contains(&near.lon)
}

fn build_cirrus_fallback_query(query: &str) -> String {
    // Strip multi-word comma-separated parish tails (e.g. "Jardim Antero de Figueiredo Aldoar, Foz do Douro e Nevogilde" -> "Jardim Antero de Figueiredo")
    let trimmed_parish = if let Some((before, after)) = query.split_once(',') {
        let bw: Vec<&str> = before.split_whitespace().collect();
        let aw: Vec<&str> = after.split_whitespace().collect();
        if bw.len() >= 3 && aw.len() >= 2 {
            bw[..bw.len() - 1].join(" ")
        } else {
            query.to_string()
        }
    } else {
        query.to_string()
    };
    let base = strip_leading_place_prefix(&trimmed_parish).unwrap_or(trimmed_parish);
    // Drop verbose denomination words ("Roman Catholic" -> Wikidata often writes "R.C.")
    // and trailing Japanese administrative county/town tokens (e.g. "鹿児島ホルモン 熊毛郡屋久島町" -> "鹿児島ホルモン")
    let tokens: Vec<&str> = base
        .split_whitespace()
        .filter(|w| {
            !matches!(
                w.to_ascii_lowercase().as_str(),
                "roman" | "catholic" | "catolica" | "católica" | "cattolica"
            )
        })
        .collect();
    if tokens.len() == 2 {
        let first_cjk = tokens[0].chars().any(|c| c as u32 >= 0x3000);
        let second_jp_admin = tokens[1].ends_with('町')
            || tokens[1].ends_with('市')
            || tokens[1].ends_with('区')
            || tokens[1].ends_with('村')
            || tokens[1].ends_with('郡')
            || tokens[1].ends_with('県')
            || tokens[1].ends_with('都')
            || tokens[1].ends_with('府');
        if first_cjk && second_jp_admin && tokens[0].chars().count() >= 3 {
            return tokens[0].to_string();
        }
    }
    if tokens.len() >= 2 {
        tokens.join(" ")
    } else {
        base
    }
}

fn strip_leading_place_prefix(query: &str) -> Option<String> {
    const PREFIXES: &[&str] = &[
        "residenza ",
        "palazzo ",
        "palacio ",
        "casa museo ",
        "casa ",
        "parròquia ",
        "parroquia ",
        "iglesia ",
        "chiesa ",
        "igreja ",
        "església ",
        "esglesia ",
        "capella ",
        "capilla ",
        "ermita ",
        "monasterio ",
        "convento ",
        "antic convent ",
        "castillo ",
        "castello ",
        "museo ",
        "museu ",
        "museum ",
    ];
    let lower = query.to_lowercase();
    for p in PREFIXES {
        if lower.starts_with(p) {
            let rest = query[p.len()..].trim();
            if rest.chars().count() >= 4 {
                return Some(rest.to_string());
            }
        }
    }
    None
}

fn coarse_local_lang(near: GeoNear, detected_lang: &str) -> String {
    if detected_lang != "en" {
        return detected_lang.to_string();
    }
    let (lat, lon) = (near.lat, near.lon);
    if (24.0..=46.0).contains(&lat) && (122.0..=146.0).contains(&lon) {
        "ja".to_string()
    } else if (36.8..=42.15).contains(&lat) && (-9.6..=-6.1).contains(&lon)
        || (32.4..=33.2).contains(&lat) && (-17.4..=-16.2).contains(&lon)
        || (36.8..=39.8).contains(&lat) && (-31.5..=-24.9).contains(&lon)
    {
        "pt".to_string()
    } else if (35.5..=47.1).contains(&lat) && (6.6..=18.6).contains(&lon) {
        "it".to_string()
    } else if (35.9..=43.8).contains(&lat) && (-9.3..=4.4).contains(&lon) {
        "es".to_string()
    } else if (42.3..=51.1).contains(&lat) && (-4.8..=8.2).contains(&lon) {
        "fr".to_string()
    } else if (47.2..=55.1).contains(&lat) && (5.8..=15.1).contains(&lon) {
        "de".to_string()
    } else {
        "en".to_string()
    }
}

fn build_label_lang_list(local: &str) -> String {
    let mut langs = vec![local];
    for fallback in ["en", "es", "ca", "gl", "eu", "it", "pt", "ja", "fr", "de"] {
        if !langs.contains(&fallback) {
            langs.push(fallback);
        }
    }
    langs.join(",")
}

fn normalize_lang(lang: &str) -> String {
    let l = lang.trim().to_ascii_lowercase();
    if l.len() == 2 && l.chars().all(|c| c.is_ascii_alphabetic()) {
        l
    } else {
        "en".to_string()
    }
}

fn strip_trailing_country(raw: &str) -> String {
    // Normalize bilingual slash-separated towns (e.g. "l'Alguer/Alghero" -> "Alghero")
    let mut words: Vec<String> = raw
        .split_whitespace()
        .map(|w| {
            if let Some((_, right)) = w.rsplit_once('/') {
                if !right.is_empty() {
                    return right.to_string();
                }
            }
            w.to_string()
        })
        .collect();

    loop {
        if words.len() >= 3 {
            let a = words[words.len() - 2].to_lowercase();
            let b = words[words.len() - 1].to_lowercase();
            if MULTI_WORD_COUNTRIES.iter().any(|(x, y)| *x == a && *y == b) {
                words.truncate(words.len() - 2);
                continue;
            }
        }
        if words.len() >= 2 {
            let last = words.last().unwrap().to_lowercase();
            if COUNTRY_SUFFIXES.iter().any(|c| *c == last) {
                words.pop();
                continue;
            }
        }
        break;
    }

    words.join(" ")
}

/// Extract Wikidata P856 (official website) URL.
fn extract_p856(entity: &Value) -> Option<String> {
    let claims = entity.get("claims")?.get("P856")?.as_array()?;
    for c in claims {
        if let Some(u) = c
            .get("mainsnak")
            .and_then(|m| m.get("datavalue"))
            .and_then(|d| d.get("value"))
            .and_then(Value::as_str)
        {
            let trimmed = u.trim();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Extract Wikidata P625 (coordinate location).
fn extract_p625(entity: &Value) -> Option<(f64, f64)> {
    let claim = entity.get("claims")?.get("P625")?.as_array()?.first()?;
    let val = claim.get("mainsnak")?.get("datavalue")?.get("value")?;
    let lat = val.get("latitude")?.as_f64()?;
    let lon = val.get("longitude")?.as_f64()?;
    Some((lat, lon))
}

fn extract_claim_str(entity: &Value, prop: &str) -> Option<String> {
    let claims = entity.get("claims")?.get(prop)?.as_array()?;
    for c in claims {
        if let Some(s) = c
            .get("mainsnak")
            .and_then(|m| m.get("datavalue"))
            .and_then(|d| d.get("value"))
            .and_then(Value::as_str)
        {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn extract_entity_label(entity: &Value, lang: &str) -> Option<String> {
    let labels = entity.get("labels")?.as_object()?;
    for l in [
        lang, "en", "es", "ca", "gl", "eu", "it", "pt", "de", "fr", "ja",
    ] {
        if let Some(v) = labels
            .get(l)
            .and_then(|x| x.get("value"))
            .and_then(Value::as_str)
        {
            if !v.trim().is_empty() {
                return Some(v.trim().to_string());
            }
        }
    }
    labels
        .values()
        .find_map(|x| x.get("value").and_then(Value::as_str))
        .map(|s| s.trim().to_string())
}

fn extract_entity_description(entity: &Value, lang: &str) -> Option<String> {
    let descs = entity.get("descriptions")?.as_object()?;
    for l in [
        lang, "en", "es", "ca", "gl", "eu", "it", "pt", "de", "fr", "ja",
    ] {
        if let Some(v) = descs
            .get(l)
            .and_then(|x| x.get("value"))
            .and_then(Value::as_str)
        {
            if !v.trim().is_empty() {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// Extracts official heritage register URLs & Wikimedia Commons category from Wikidata claims:
/// - `P709`: Historic Environment Scotland Listed Building (`LB...`)
/// - `P718`: Canmore Scotland
/// - `P1216`: Historic England NHLE
/// - `P1702`: SIPA Portugal
/// - `P380`: Base Mérimée France
/// - `P1600`: IPAC Catalunya
/// - `P973`: "described at URL" (municipal heritage pages, Patrimonio Galego, ArCo, etc.)
/// - `P373` / `commonswiki`: Wikimedia Commons Category
fn extract_heritage_urls(entity: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(hes) = extract_claim_str(entity, "P709") {
        out.push(format!(
            "https://portal.historicenvironment.scot/designation/{hes}"
        ));
    }
    if let Some(nhle) = extract_claim_str(entity, "P1216") {
        out.push(format!(
            "https://historicengland.org.uk/listing/the-list/list-entry/{nhle}"
        ));
    }
    if let Some(sipa) = extract_claim_str(entity, "P1702") {
        out.push(format!(
            "http://www.monumentos.gov.pt/Site/APP_PagesUser/SIPA.aspx?id={sipa}"
        ));
    }
    if let Some(dgpc) = extract_claim_str(entity, "P1700") {
        out.push(format!(
            "https://imovel.patrimoniocultural.gov.pt/detalhes.php?code={dgpc}"
        ));
    }
    if let Some(mer) = extract_claim_str(entity, "P380") {
        out.push(format!("https://pop.culture.gouv.fr/notice/merimee/{mer}"));
    }
    if let Some(ipac) = extract_claim_str(entity, "P1600") {
        out.push(format!(
            "http://invarquit.cultura.gencat.cat/Cerca/Fitxa?index=0&consulta=&codi={ipac}"
        ));
    }
    if let Some(canmore) = extract_claim_str(entity, "P718") {
        out.push(format!("https://canmore.org.uk/site/{canmore}"));
    }
    if let Some(desc_u) = extract_claim_str(entity, "P973") {
        if desc_u.starts_with("http://") || desc_u.starts_with("https://") {
            out.push(desc_u);
        }
    }
    if let Some(cat) = extract_claim_str(entity, "P373") {
        let slug = utf8_percent_encode(&cat.replace(' ', "_"), PATH_SET).to_string();
        out.push(format!(
            "https://commons.wikimedia.org/wiki/Category:{slug}"
        ));
    } else if let Some(ctitle) = entity
        .get("sitelinks")
        .and_then(|s| s.get("commonswiki"))
        .and_then(|c| c.get("title"))
        .and_then(Value::as_str)
    {
        let slug = utf8_percent_encode(&ctitle.replace(' ', "_"), PATH_SET).to_string();
        out.push(format!("https://commons.wikimedia.org/wiki/{slug}"));
    }
    out
}

fn extract_p18_image(entity: &Value) -> Option<String> {
    let fname = extract_claim_str(entity, "P18")?;
    let slug = utf8_percent_encode(&fname.replace(' ', "_"), PATH_SET).to_string();
    Some(format!(
        "https://commons.wikimedia.org/wiki/Special:FilePath/{slug}?width=1200"
    ))
}

/// Extract up to 2 Wikipedia sitelinks (primary language + best secondary like `dewiki`/`enwiki`/`cawiki`),
/// so bilingual regions (e.g. South Tyrol `itwiki` stub + rich `dewiki` article) always get the best prose!
#[cfg(test)]
fn extract_sitelink_urls(entity: &Value, lang: &str) -> Vec<String> {
    extract_sitelink_urls_for_near(entity, lang, None)
}

fn extract_sitelink_urls_for_near(
    entity: &Value,
    lang: &str,
    near: Option<GeoNear>,
) -> Vec<String> {
    let Some(sitelinks) = entity.get("sitelinks").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut preferred = vec![format!("{lang}wiki")];
    if let Some(n) = near {
        if is_catalonia_area(n) && !preferred.iter().any(|k| k == "cawiki") {
            preferred.push("cawiki".to_string());
        } else if is_galicia_area(n) && !preferred.iter().any(|k| k == "glwiki") {
            preferred.push("glwiki".to_string());
        } else if is_basque_area(n) && !preferred.iter().any(|k| k == "euwiki") {
            preferred.push("euwiki".to_string());
        } else if is_south_tyrol_area(n) && !preferred.iter().any(|k| k == "dewiki") {
            preferred.push("dewiki".to_string());
        }
    }
    for extra in [
        "enwiki", "eswiki", "ptwiki", "itwiki", "dewiki", "cawiki", "glwiki", "euwiki", "astwiki",
        "frwiki", "jawiki",
    ] {
        if !preferred.iter().any(|k| k == extra) {
            preferred.push(extra.to_string());
        }
    }
    let mut out = Vec::new();
    for key in &preferred {
        if let Some(title) = sitelinks
            .get(key)
            .and_then(|s| s.get("title"))
            .and_then(Value::as_str)
        {
            let wlang = key.trim_end_matches("wiki");
            let slug = utf8_percent_encode(&title.replace(' ', "_"), PATH_SET).to_string();
            let url = format!("https://{wlang}.wikipedia.org/wiki/{slug}");
            if !out.contains(&url) {
                out.push(url);
                if out.len() >= 2 {
                    break;
                }
            }
        }
    }
    out
}

#[cfg(test)]
fn extract_sitelink_url(entity: &Value, lang: &str) -> Option<String> {
    extract_sitelink_urls(entity, lang).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_p856_p625_and_sitelink() {
        let entity = json!({
            "claims": {
                "P856": [{"mainsnak": {"datavalue": {"value": "https://www.museodelprado.es/"}}}],
                "P625": [{"mainsnak": {"datavalue": {"value": {"latitude": 40.4138, "longitude": -3.6921}}}}]
            },
            "sitelinks": {
                "eswiki": {"title": "Museo del Prado"}
            }
        });
        assert_eq!(
            extract_p856(&entity).as_deref(),
            Some("https://www.museodelprado.es/")
        );
        assert_eq!(extract_p625(&entity), Some((40.4138, -3.6921)));
        assert_eq!(
            extract_sitelink_url(&entity, "es").as_deref(),
            Some("https://es.wikipedia.org/wiki/Museo_del_Prado")
        );
    }

    #[test]
    fn parses_wkt_and_geo_sparql_response() {
        assert_eq!(
            parse_wkt_point("Point(135.695278 35.004111)"),
            Some((35.004111, 135.695278))
        );
        let resp = json!({
            "results": {
                "bindings": [
                    {
                        "item": {"type": "uri", "value": "http://www.wikidata.org/entity/Q11538641"},
                        "itemLabel": {"type": "literal", "value": "梅宮大社"},
                        "itemDesc": {"type": "literal", "value": "Shinto shrine in Kyoto Prefecture, Japan"},
                        "dist": {"type": "literal", "value": "0.041"},
                        "loc": {"type": "literal", "value": "Point(135.695278 35.004111)"},
                        "web": {"type": "uri", "value": "http://www.umenomiya.or.jp/"},
                        "wikiLocal": {"type": "uri", "value": "https://ja.wikipedia.org/wiki/%E6%A2%85%E5%AE%AE%E5%A4%A7%E7%A4%BE"}
                    },
                    {
                        "item": {"type": "uri", "value": "http://www.wikidata.org/entity/Q999999"},
                        "itemLabel": {"type": "literal", "value": "Random Distant Station"},
                        "itemDesc": {"type": "literal", "value": "railway station"},
                        "dist": {"type": "literal", "value": "0.35"},
                        "loc": {"type": "literal", "value": "Point(135.699 35.004)"}
                    }
                ]
            }
        });
        let near = GeoNear {
            lat: 35.00374,
            lon: 135.69508,
            radius_km: 5.0,
        };
        let hits =
            parse_geo_sparql_response(&resp, near, "梅宮神苑 京都市右京区", SearchCategory::Places);
        assert_eq!(
            hits.len(),
            2,
            "should emit both official web and Wikipedia sitelink"
        );
        assert_eq!(hits[0].url, "http://www.umenomiya.or.jp/");
        assert_eq!(
            hits[0].place.as_ref().and_then(|p| p.website.as_deref()),
            Some("http://www.umenomiya.or.jp/")
        );
        assert!(hits[1].url.contains("ja.wikipedia.org"));
    }
}
