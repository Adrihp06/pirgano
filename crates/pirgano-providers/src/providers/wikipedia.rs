use super::budget::RequestBudget;
use crate::providers::{ProviderQuery, RawHit, SearchProvider, until_deadline};
use crate::query_utils::{
    clean_query, extract_focused_terms, extract_parent_monument_query,
    localize_place_query_for_lang, normalize_catalogue_place_query,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use pirgano_core::{GeoNear, PirganoError, PlaceMetadata, Result};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashSet;

const WIKI_PATH_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

pub struct WikipediaProvider {
    client: Client,
    #[cfg(test)]
    test_endpoint: Option<String>,
    variants: bool,
    api: RequestBudget,
}

impl WikipediaProvider {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            #[cfg(test)]
            test_endpoint: None,
            variants: false,
            api: RequestBudget::new("wikipedia"),
        }
    }

    pub(crate) fn with_variants(mut self, enabled: bool) -> Self {
        self.variants = enabled;
        self
    }
}

#[derive(Deserialize)]
struct WikiResp {
    query: Option<WikiQuery>,
}

#[derive(Deserialize)]
struct WikiQuery {
    #[serde(default)]
    search: Vec<WikiItem>,
    #[serde(default)]
    pages: Vec<WikiItem>,
    #[serde(default)]
    geosearch: Vec<WikiGeoItem>,
}

#[derive(Deserialize)]
struct WikiItem {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    extract: String,
    title: String,
    #[serde(default)]
    snippet: String,
    #[serde(default)]
    timestamp: Option<String>,
}

#[derive(Deserialize)]
struct WikiGeoItem {
    title: String,
    lat: f64,
    lon: f64,
    #[serde(default)]
    dist: f64,
}

#[async_trait]
impl SearchProvider for WikipediaProvider {
    fn name(&self) -> &'static str {
        "wikipedia"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let lang = match q.lang.as_str() {
            "es" | "en" | "fr" | "de" | "pt" | "it" | "nl" | "pl" | "ru" | "ja" | "zh" | "ko"
            | "ar" | "ca" | "gl" | "eu" | "el" | "hy" | "he" | "fa" | "uk" | "be" | "bg" | "sr"
            | "mk" | "hi" | "bn" | "pa" | "gu" | "ta" | "te" | "kn" | "ml" | "si" | "th" | "my"
            | "ka" | "am" | "km" | "vi" | "sv" | "da" | "fi" | "tr" | "ro" | "cs" | "hu" | "id"
            | "ur" => q.lang.as_str(),
            "nb" => "no",
            _ => "en",
        };
        let is_places = matches!(q.category, pirgano_core::SearchCategory::Places);
        let url = format!("https://{lang}.wikipedia.org/w/api.php");
        #[cfg(test)]
        let url = self.test_endpoint.clone().unwrap_or(url);
        let limit = q.limit.clamp(1, 15);
        let raw_norm = normalize_catalogue_place_query(&q.query);
        let subject = (q.near.is_none()
            && matches!(
                q.category,
                pirgano_core::SearchCategory::Auto | pirgano_core::SearchCategory::General
            ))
        .then(|| crate::query_focus::attribution_subject(&q.query, lang))
        .flatten();
        let cleaned = if is_places {
            clean_query(&q.query)
        } else {
            topic_query(subject.unwrap_or(&q.query), lang)
        };
        let anchor = subject.map(str::to_owned).or_else(|| {
            (!is_places && q.near.is_none())
                .then(|| article_anchor(&q.query, &cleaned))
                .flatten()
        });
        let primary_q = if is_places {
            localize_place_query_for_lang(&cleaned, lang)
        } else {
            article_query(&cleaned, anchor.as_deref())
        };
        let word_count = cleaned.split_whitespace().count();
        let query_terms = fold_terms(&cleaned);
        let hinted_lang = detect_query_hint_lang(&cleaned);

        // A single Action API response can carry text and nearby pages. Keep
        // alternative editions opportunistic and reserve the first slot for this request.
        let primary = tokio::time::timeout(
            std::time::Duration::from_millis(1600),
            self.request(&url, &primary_q, limit, !is_places, q.near, true),
        )
        .await;
        let mut nearby = Vec::new();
        let text_res = primary.map(|res| {
            res.map(|mut body| {
                if let Some(query) = body.query.as_mut() {
                    nearby = std::mem::take(&mut query.geosearch);
                }
                Self::hits(body, lang, !is_places, subject)
            })
        });
        let geo_hits = if let Some(near) = q.near.filter(|_| matches!(text_res, Ok(Ok(_)))) {
            self.query_geosearch_multilang(
                lang,
                hinted_lang,
                near,
                &query_terms,
                nearby,
                q.deadline,
            )
            .await
        } else {
            Vec::new()
        };

        // Preserve the primary failure unless geosearch or another fallback finds evidence.
        let (mut text_hits, primary_error) = match text_res {
            Ok(Ok(hits)) => (hits, None),
            Ok(Err(err)) => (Vec::new(), Some(err)),
            Err(_) => (
                Vec::new(),
                Some(PirganoError::Timeout("wikipedia search".into())),
            ),
        };

        // Place-specific primary-language clean fallback (e.g. "Parroquia de San Matías Madrid" ->
        // "San Matías Madrid", "Portada Romànica Dins l'Església de Sant Hilari" -> "Església de Sant Hilari",
        // "Saint Georges Square Glasgow" -> "George Square Glasgow").
        let place_fallback = if is_places {
            build_place_wiki_fallback(&raw_norm, lang)
        } else {
            None
        };
        if is_places && text_hits.is_empty() && geo_hits.is_empty() && primary_error.is_none() {
            if let Some(fb) = &place_fallback {
                let fb_loc = localize_place_query_for_lang(fb, lang);
                if let Ok(Ok(extra)) = tokio::time::timeout(
                    optional_time(q.deadline, 1_100),
                    self.query_once(&url, lang, &fb_loc, limit, false),
                )
                .await
                {
                    text_hits.extend(extra);
                }
            }
        }

        // Cross-language Wikipedia fallback: if the primary Wikipedia language returned 0 hits,
        // a foreign preposition ("von"/"sur") is in the query (e.g. "Clyde Tomb von Crarae Garden"
        // -> `de.wikipedia`), OR `near` falls in a bilingual region (Catalonia `ca`, Galicia `gl`,
        // Basque Country `eu`, South Tyrol `de`), OR primary lang differs from the local country
        // language (e.g. `lang=es` for a place in Scotland/Portugal/Italy), search sibling Wikipedias!
        let local_country_lang = q.near.and_then(coarse_local_wiki_lang);
        let regional_lang = q.near.and_then(|n| {
            if (40.5..=42.9).contains(&n.lat) && (0.1..=3.4).contains(&n.lon) {
                Some("ca")
            } else if (41.75..=43.85).contains(&n.lat) && (-9.4..=-6.7).contains(&n.lon) {
                Some("gl")
            } else if (42.45..=43.50).contains(&n.lat) && (-3.50..=-1.70).contains(&n.lon) {
                Some("eu")
            } else if (46.2..=47.15).contains(&n.lat) && (10.3..=12.6).contains(&n.lon) {
                Some("de")
            } else {
                None
            }
        });
        if is_places
            && primary_error.is_none()
            && geo_hits.is_empty()
            && (text_hits.is_empty()
                || hinted_lang.is_some_and(|hl| hl != lang)
                || regional_lang.is_some_and(|rl| rl != lang)
                || local_country_lang.is_some_and(|ll| ll != lang))
        {
            let mut extra_langs: Vec<&str> = Vec::new();
            if let Some(rl) = regional_lang {
                if rl != lang {
                    extra_langs.push(rl);
                }
            }
            if let Some(ll) = local_country_lang {
                if ll != lang && !extra_langs.contains(&ll) {
                    extra_langs.push(ll);
                }
            }
            if let Some(hl) = hinted_lang {
                if hl != lang && !extra_langs.contains(&hl) {
                    extra_langs.push(hl);
                }
            }
            if text_hits.is_empty() && lang != "en" && extra_langs.is_empty() {
                extra_langs.push("en");
            }
            extra_langs.truncate(1);
            let xq_stripped: String = strip_country_words_wiki(&cleaned);
            let fb_ref = place_fallback.as_deref();
            let futs = extra_langs.into_iter().map(|xl| {
                let xurl = format!("https://{xl}.wikipedia.org/w/api.php");
                let base_q = if xq_stripped.is_empty() {
                    cleaned.clone()
                } else {
                    xq_stripped.clone()
                };
                let xq = localize_place_query_for_lang(&base_q, xl);
                let xfb = fb_ref
                    .map(|f| localize_place_query_for_lang(&strip_country_words_wiki(f), xl))
                    .or_else(|| {
                        build_place_wiki_fallback(&raw_norm, xl).map(|f| {
                            localize_place_query_for_lang(&strip_country_words_wiki(&f), xl)
                        })
                    });
                async move {
                    let first = tokio::time::timeout(
                        std::time::Duration::from_millis(1_100),
                        self.query_once(&xurl, xl, &xq, 5, false),
                    )
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .unwrap_or_default();
                    if !first.is_empty() {
                        return first;
                    }
                    // Fallback A: parent monument / stripped generic prefix / Saint-X-s normalization
                    if let Some(fb) = xfb.filter(|s| !s.is_empty() && s != &xq) {
                        let res = tokio::time::timeout(
                            std::time::Duration::from_millis(1_000),
                            self.query_once(&xurl, xl, &fb, 5, false),
                        )
                        .await
                        .ok()
                        .and_then(|r| r.ok())
                        .unwrap_or_default();
                        if !res.is_empty() {
                            return res;
                        }
                    }
                    // Fallback B: drop trailing locality word (e.g. German article doesn't repeat "Inveraray"
                    // or Galician article uses "Redondela" instead of parish "Chapela").
                    let words: Vec<&str> = xq.split_whitespace().collect();
                    if words.len() >= 3 {
                        let shorter = words[..words.len() - 1].join(" ");
                        return tokio::time::timeout(
                            std::time::Duration::from_millis(1_000),
                            self.query_once(&xurl, xl, &shorter, 5, false),
                        )
                        .await
                        .ok()
                        .and_then(|r| r.ok())
                        .unwrap_or_default();
                    }
                    Vec::new()
                }
            });
            let mut seen_urls: HashSet<String> = text_hits.iter().map(|h| h.url.clone()).collect();
            for batch in until_deadline(q.deadline, futures::future::join_all(futs)).await {
                for h in batch {
                    if seen_urls.insert(h.url.clone()) {
                        text_hits.push(h);
                    }
                }
            }
        }

        // Strict entity coherence guard for text-search hits:
        // Reject noise articles sharing only 1 generic token (e.g. "Campari", "Iturbide",
        // "Palacio Valdés") and person/surname biographies on Places queries.
        let fallback_terms = place_fallback
            .as_deref()
            .map(fold_terms)
            .unwrap_or_default();
        let relevant = |h: &RawHit| {
            if query_terms.len() < 2 {
                return true;
            }
            if is_places && is_person_or_surname_title(&h.title) {
                return false;
            }
            let title_lc = fold_str(&h.title);
            // A relevant article may discuss the requested attribute outside its lead.
            if let Some(name) = &anchor
                && title_lc == fold_str(name)
            {
                return true;
            }
            let hay = fold_str(&format!("{} {}", h.title, h.snippet));
            let passes = |terms: &[String]| -> bool {
                if terms.len() < 2 {
                    return false;
                }
                let title_matches = terms
                    .iter()
                    .filter(|t| title_lc.contains(t.as_str()))
                    .count();
                let hay_matches = terms.iter().filter(|t| hay.contains(t.as_str())).count();
                if title_matches == terms.len() {
                    return true;
                }
                if terms.len() >= 3 {
                    hay_matches >= 2 && title_matches >= 1
                } else {
                    hay_matches >= 2
                }
            };
            passes(&query_terms) || passes(&fallback_terms)
        };
        text_hits.retain(relevant);

        // Filter before retrying so off-topic hits cannot prevent the fallback.
        // Never relax short POI/entity names
        // like "Hola Coffee Roastery" or "Small Caffe", which would drop the brand and match Starbucks!
        if (self.variants || is_places)
            && (word_count > 4 && text_hits.len() < 3
                || !is_places && word_count >= 3 && text_hits.is_empty())
            && primary_error.is_none()
            && geo_hits.is_empty()
            && !q.query.contains('"')
        {
            let focused = if is_places {
                extract_focused_terms(&q.query, 3).join(" ")
            } else {
                fallback_topic(&cleaned)
            };
            if !focused.is_empty() && focused != primary_q && focused != cleaned {
                if let Ok(Ok(extra)) = tokio::time::timeout(
                    optional_time(q.deadline, 1_000),
                    self.query_once(&url, lang, &focused, limit, !is_places),
                )
                .await
                {
                    let mut seen: HashSet<String> =
                        text_hits.iter().map(|h| h.url.clone()).collect();
                    for h in extra.into_iter().filter(relevant) {
                        if seen.insert(h.url.clone()) {
                            text_hits.push(h);
                        }
                    }
                }
            }
        }

        // Merge: verified geo-matched hits first, then filtered text hits (deduplicated by URL).
        let mut combined = Vec::new();
        let mut seen = HashSet::new();
        for h in geo_hits {
            if seen.insert(h.url.clone()) {
                combined.push(h);
            }
        }
        for h in text_hits {
            if seen.insert(h.url.clone()) {
                combined.push(h);
            }
        }

        if combined.is_empty() {
            if let Some(err) = primary_error {
                return Err(err);
            }
        }
        combined.truncate(limit);
        Ok(combined)
    }
}

fn optional_time(deadline: Option<std::time::Instant>, millis: u64) -> std::time::Duration {
    let cap = std::time::Duration::from_millis(millis);
    deadline.map_or(cap, |at| {
        cap.min(at.saturating_duration_since(std::time::Instant::now()))
    })
}

fn detect_query_hint_lang(query: &str) -> Option<&'static str> {
    let ql = format!(" {} ", query.to_lowercase());
    if [
        " von ",
        " bei ",
        " schloss ",
        " kirche ",
        " burg ",
        " kapelle ",
        " denkmal ",
    ]
    .iter()
    .any(|k| ql.contains(k))
    {
        return Some("de");
    }
    if [
        " sur ",
        " église ",
        " eglise ",
        " château ",
        " chateau ",
        " abbaye ",
    ]
    .iter()
    .any(|k| ql.contains(k))
    {
        return Some("fr");
    }
    if [
        " della ",
        " delle ",
        " chiesa ",
        " palazzo ",
        " castello ",
        " grotta ",
    ]
    .iter()
    .any(|k| ql.contains(k))
    {
        return Some("it");
    }
    if [
        " igreja ",
        " pelourinho ",
        " chafariz ",
        " capela ",
        " gruta ",
    ]
    .iter()
    .any(|k| ql.contains(k))
    {
        return Some("pt");
    }
    None
}

impl WikipediaProvider {
    async fn query_geosearch_multilang(
        &self,
        lang: &str,
        hinted_lang: Option<&str>,
        near: GeoNear,
        query_terms: &[String],
        primary: Vec<WikiGeoItem>,
        deadline: Option<std::time::Instant>,
    ) -> Vec<RawHit> {
        let mut langs_to_query = vec![lang.to_string()];
        if let Some(hl) = hinted_lang {
            if !langs_to_query.iter().any(|l| l == hl) {
                langs_to_query.push(hl.to_string());
            }
        }
        if let Some(local) = coarse_local_wiki_lang(near) {
            if !langs_to_query.iter().any(|l| l == local) {
                langs_to_query.push(local.to_string());
            }
        }
        // Bilingual European regions: add co-official language Wikipedia (e.g. South Tyrol `de`,
        // Catalonia `ca`, Galicia `gl`, Basque Country `eu`) so rich local articles aren't missed!
        if (46.2..=47.15).contains(&near.lat) && (10.3..=12.6).contains(&near.lon) {
            if !langs_to_query.iter().any(|l| l == "de") {
                langs_to_query.push("de".to_string());
            }
        } else if (40.5..=42.9).contains(&near.lat) && (0.1..=3.4).contains(&near.lon) {
            if !langs_to_query.iter().any(|l| l == "ca") {
                langs_to_query.push("ca".to_string());
            }
        } else if (41.75..=43.85).contains(&near.lat) && (-9.4..=-6.7).contains(&near.lon) {
            if !langs_to_query.iter().any(|l| l == "gl") {
                langs_to_query.push("gl".to_string());
            }
        } else if (42.45..=43.50).contains(&near.lat) && (-3.50..=-1.70).contains(&near.lon) {
            if !langs_to_query.iter().any(|l| l == "eu") {
                langs_to_query.push("eu".to_string());
            }
        }
        // Only consult a relevant local or hinted edition beyond the primary.
        let mut raw: Vec<_> = primary.into_iter().map(|g| (g, lang.to_string())).collect();
        let futs = langs_to_query.iter().skip(1).take(1).map(|wlang| {
            let url = format!("https://{wlang}.wikipedia.org/w/api.php");
            let wl = wlang.clone();
            async move {
                tokio::time::timeout(
                    std::time::Duration::from_millis(1_400),
                    self.query_geosearch(&url, &wl, near),
                )
                .await
                .unwrap_or_default()
            }
        });
        for batch in until_deadline(deadline, futures::future::join_all(futs)).await {
            raw.extend(batch);
        }

        let query_has_cjk = query_terms
            .iter()
            .any(|t| t.chars().any(|c| c as u32 > 0x024F));

        // Score nearby Wikipedia articles by overlap with query entity terms and distance.
        // Require >=1 title match in the same script (eliminates random neighboring buildings
        // like Quaker Meeting House / The Hub / Lucero Metro at <150m). Only allow a 0-term
        // ultra-close match (<=100m) across scripts (e.g. kanji query -> English Wikipedia title).
        let mut scored: Vec<(i32, f64, RawHit)> = Vec::new();
        for (item, wiki_lang) in raw {
            if is_person_or_surname_title(&item.title) {
                continue;
            }
            let title_f = fold_str(&item.title);
            let matched = query_terms
                .iter()
                .filter(|t| title_f.contains(t.as_str()))
                .count();
            let dist_km = item.dist / 1000.0;
            let title_is_latin = !item.title.chars().any(|c| c as u32 > 0x024F);
            let cross_script_exact = query_has_cjk && title_is_latin && item.dist <= 100.0;
            if matched == 0 && !cross_script_exact {
                continue;
            }
            let slug =
                utf8_percent_encode(&item.title.replace(' ', "_"), WIKI_PATH_SET).to_string();
            let wiki_url = format!("https://{wiki_lang}.wikipedia.org/wiki/{slug}");
            let dist_rounded = (dist_km * 100.0).round() / 100.0;
            let hit = RawHit {
                url: wiki_url.clone(),
                title: item.title.clone(),
                snippet: format!(
                    "Wikipedia geosearch match ({:.2} km from target) | Coords: {:.6}, {:.6}",
                    dist_km, item.lat, item.lon
                ),
                published_at: None,
                social: None,
                place: Some(PlaceMetadata {
                    wikipedia: Some(wiki_url),
                    lat: Some(item.lat),
                    lon: Some(item.lon),
                    distance_km: Some(dist_rounded),
                    ..Default::default()
                }),
            };
            let score = (matched as i32) * 100 + if item.dist <= 150.0 { 40 } else { 0 };
            scored.push((score, dist_km, hit));
        }

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        });
        scored.into_iter().take(5).map(|(_, _, h)| h).collect()
    }

    async fn query_geosearch(
        &self,
        url: &str,
        lang: &str,
        near: GeoNear,
    ) -> Vec<(WikiGeoItem, String)> {
        // MediaWiki geosearch supports gsradius between 10 and 10000 meters.
        let radius_m = ((near.clamped_radius_km() * 1000.0) as u32).clamp(100, 10_000);
        let coord = format!("{:.6}|{:.6}", near.lat, near.lon);
        let radius_s = radius_m.to_string();
        let fut = async {
            let request = self.client.get(url).query(&[
                ("action", "query"),
                ("list", "geosearch"),
                ("format", "json"),
                ("gscoord", coord.as_str()),
                ("gsradius", radius_s.as_str()),
                ("gslimit", "15"),
            ]);
            let resp = self.api.send(request, false).await.ok()?;
            let bytes = self.api.body(resp, 512 * 1024).await.ok()?;
            let body: WikiResp = self.api.action_json(&bytes).ok()?;
            Some(
                body.query
                    .map(|q| q.geosearch)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|g| (g, lang.to_string()))
                    .collect::<Vec<_>>(),
            )
        };
        tokio::time::timeout(std::time::Duration::from_millis(900), fut)
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    async fn query_once(
        &self,
        url: &str,
        lang: &str,
        query: &str,
        limit: usize,
        introductions: bool,
    ) -> Result<Vec<RawHit>> {
        let body = self
            .request(url, query, limit, introductions, None, false)
            .await?;
        Ok(Self::hits(body, lang, introductions, None))
    }

    async fn request(
        &self,
        url: &str,
        query: &str,
        limit: usize,
        introductions: bool,
        near: Option<GeoNear>,
        wait: bool,
    ) -> Result<WikiResp> {
        let coord;
        let radius;
        let limit_s = limit.to_string();
        let mut params = vec![
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("utf8", "1"),
        ];
        if introductions {
            // Search and retrieve short lead paragraphs in one request. A search snippet
            // often repeats the query without giving the answer.
            params.extend([
                ("generator", "search"),
                ("gsrsearch", query),
                ("gsrlimit", &limit_s),
                ("gsrprop", "snippet"),
                ("prop", "extracts"),
                ("exintro", "1"),
                ("explaintext", "1"),
                ("exchars", "450"),
                ("exlimit", &limit_s),
            ]);
        } else {
            params.extend([
                (
                    "list",
                    if near.is_some() {
                        "search|geosearch"
                    } else {
                        "search"
                    },
                ),
                ("srsearch", query),
                ("srlimit", &limit_s),
            ]);
        }
        if let Some(near) = near {
            if introductions {
                params.push(("list", "geosearch"));
            }
            coord = format!("{:.6}|{:.6}", near.lat, near.lon);
            radius = ((near.clamped_radius_km() * 1000.) as u32)
                .clamp(100, 10000)
                .to_string();
            params.extend([
                ("gscoord", coord.as_str()),
                ("gsradius", radius.as_str()),
                ("gslimit", "15"),
            ]);
        }
        let resp = self
            .api
            .send(self.client.get(url).query(&params), wait)
            .await?;
        let bytes = self.api.body(resp, 1024 * 1024).await?;
        self.api.action_json(&bytes)
    }

    fn hits(body: WikiResp, lang: &str, introductions: bool, subject: Option<&str>) -> Vec<RawHit> {
        let items = body
            .query
            .map(|w| {
                if introductions {
                    let mut pages = w.pages;
                    pages.sort_by_key(|p| p.index);
                    pages
                } else {
                    w.search
                }
            })
            .unwrap_or_default();
        items
            .into_iter()
            .map(|item| {
                let slug =
                    utf8_percent_encode(&item.title.replace(' ', "_"), WIKI_PATH_SET).to_string();
                let mut clean_snippet = strip_html_tags(&item.snippet);
                let lead = item
                    .extract
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                // The lead of the requested work often gives the credit.
                // The search excerpt can instead be an arbitrary reference
                // to its title. Keep both pieces under the original URL.
                let named_work = subject.is_some_and(|name| {
                    let title = item
                        .title
                        .split_once(" (")
                        .map_or(item.title.as_str(), |(t, _)| t);
                    fold_str(name) == fold_str(title)
                });
                if !lead.is_empty() {
                    if lead.contains(&clean_snippet) {
                        clean_snippet = lead;
                    } else if named_work {
                        clean_snippet = format!("{lead} … {clean_snippet}");
                    } else {
                        clean_snippet.push_str(" … ");
                        clean_snippet.push_str(&lead);
                    }
                }
                let published_at = item
                    .timestamp
                    .as_deref()
                    .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
                    .map(|dt| dt.with_timezone(&Utc));
                let wiki_url = format!("https://{lang}.wikipedia.org/wiki/{slug}");
                RawHit {
                    url: wiki_url.clone(),
                    title: item.title,
                    snippet: clean_snippet,
                    published_at,
                    social: None,
                    place: Some(PlaceMetadata {
                        wikipedia: Some(wiki_url),
                        ..Default::default()
                    }),
                }
            })
            .collect()
    }
}

fn is_person_or_surname_title(title: &str) -> bool {
    let t = title.to_lowercase();
    t.contains("(mp)")
        || t.contains("(politician)")
        || t.contains("(cricketer)")
        || t.contains("(footballer)")
        || t.contains("(surname)")
        || t.contains("(actor)")
        || t.contains("(singer)")
        || t.contains("(writer)")
        || t.contains("(composer)")
}

/// Infer likely local Wikipedia edition from coarse geographic bounding boxes so `geosearch`
/// queries both the local language Wikipedia (e.g. `ja`, `es`, `it`, `pt`, `fr`, `de`) and `en`.
fn strip_country_words_wiki(q: &str) -> String {
    q.split_whitespace()
        .filter(|w| {
            !matches!(
                w.to_ascii_lowercase().as_str(),
                "united"
                    | "kingdom"
                    | "reino"
                    | "unido"
                    | "spain"
                    | "españa"
                    | "espana"
                    | "italy"
                    | "italia"
                    | "portugal"
                    | "france"
                    | "francia"
                    | "germany"
                    | "alemania"
                    | "scotland"
                    | "escocia"
                    | "japan"
                    | "japón"
                    | "japon"
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Builds a simplified fallback query for catalogue place names when exact search misses:
/// 1. Parent monument extraction (`"Portada Romànica Dins l'Església de Sant Hilari"` -> `"Església de Sant Hilari"`).
/// 2. Possessive saint-square simplification (`"Saint Georges Square Glasgow"` -> `"George Square Glasgow"`).
/// 3. Generic religious/place-type lead stripping (`"Parroquia de San Matías Madrid"` -> `"San Matías Madrid"`,
///    `"Esglesia de Sant Pere de Ripoll"` -> `"Sant Pere de Ripoll"`, `"Playa Arealonga Chapela"` -> `"Arealonga Chapela"`).
fn build_place_wiki_fallback(raw_norm: &str, target_lang: &str) -> Option<String> {
    let base = strip_country_words_wiki(raw_norm);
    if let Some(parent) = extract_parent_monument_query(&base) {
        return Some(parent);
    }
    // Simplify "Saint <Name>s Square" / "St <Name>s Square" -> "<Name> Square"
    let words: Vec<&str> = base.split_whitespace().collect();
    if words.len() >= 3
        && matches!(words[0].to_ascii_lowercase().as_str(), "saint" | "st")
        && words[1].len() >= 5
        && words[1].ends_with('s')
        && matches!(
            words[2].to_ascii_lowercase().as_str(),
            "square" | "street" | "park" | "gardens" | "place" | "cross"
        )
    {
        let mut rebuilt = vec![&words[1][..words[1].len() - 1]];
        rebuilt.extend_from_slice(&words[2..]);
        return Some(rebuilt.join(" "));
    }
    const LEAD_PREFIXES: &[&str] = &[
        "parroquia de ",
        "parròquia de ",
        "parroquia ",
        "parròquia ",
        "església de ",
        "esglesia de ",
        "iglesia de ",
        "ermita de ",
        "capella de ",
        "capilla de ",
        "playa de ",
        "playa ",
        "praia de ",
        "praia ",
        "river ",
    ];
    let lower = base.to_lowercase();
    for p in LEAD_PREFIXES {
        if lower.starts_with(p) {
            let skip = p.chars().count();
            let rest: String = base.chars().skip(skip).collect();
            let rest = rest.trim();
            if rest.chars().count() >= 4 {
                return Some(localize_place_query_for_lang(rest, target_lang));
            }
        }
    }
    None
}

fn coarse_local_wiki_lang(near: GeoNear) -> Option<&'static str> {
    let (lat, lon) = (near.lat, near.lon);
    if (24.0..=46.0).contains(&lat) && (122.0..=146.0).contains(&lon) {
        return Some("ja");
    }
    if (36.8..=42.15).contains(&lat) && (-9.6..=-6.2).contains(&lon)
        || (32.3..=33.2).contains(&lat) && (-17.4..=-16.2).contains(&lon)
        || (36.8..=39.8).contains(&lat) && (-31.5..=-24.9).contains(&lon)
    {
        return Some("pt");
    }
    if (35.5..=43.8).contains(&lat) && (-9.5..=4.5).contains(&lon) {
        return Some("es");
    }
    if (36.5..=47.1).contains(&lat) && (6.6..=18.6).contains(&lon) {
        return Some("it");
    }
    if (41.3..=51.1).contains(&lat) && (-5.2..=9.6).contains(&lon) {
        return Some("fr");
    }
    if (47.2..=55.1).contains(&lat) && (5.8..=15.1).contains(&lon) {
        return Some("de");
    }
    if (49.8..=61.0).contains(&lat) && (-8.6..=2.0).contains(&lon) {
        return Some("en");
    }
    None
}

// Keep identifier spelling and qualifiers. Only a clear subject, not a
// generic bag of query terms, can satisfy the exact article title shortcut.
fn literal_expression(query: &str) -> bool {
    query.contains(['"', ':', '(', ')', '|', '/', '*', '='])
        || query
            .split_whitespace()
            .any(|w| w.starts_with(['-', '+']) || matches!(w, "OR" | "AND" | "NOT"))
}

fn constrained(query: &str) -> bool {
    literal_expression(query)
        || query.contains('+')
        || query.split_whitespace().any(|w| {
            w.chars().any(|c| c.is_numeric())
                || matches!(
                    w.to_ascii_lowercase().as_str(),
                    "no" | "sin"
                        | "not"
                        | "without"
                        | "except"
                        | "excepto"
                        | "between"
                        | "entre"
                        | "vs"
                        | "versus"
                        | "before"
                        | "after"
                        | "contra"
                        | "avant"
                        | "apres"
                        | "après"
                        | "zwischen"
                        | "sem"
                        | "ohne"
                        | "senza"
                        | "sans"
                        | "contro"
                        | "antes"
                        | "después"
                        | "despues"
                        | "today"
                        | "hoy"
                        | "latest"
                        | "current"
                )
        })
}

fn article_anchor(raw: &str, cleaned: &str) -> Option<String> {
    // In a superlative, a geographic qualifier is usually the scope of
    // the comparison. Searching for the place alone loses the subject.
    if constrained(raw)
        || raw.split_whitespace().any(|w| {
            let word = fold_str(w);
            matches!(
                word.as_str(),
                "most" | "least" | "mas" | "menos" | "mayor" | "menor" | "first" | "last"
            ) || (word.len() > 5 && word.ends_with("est"))
        })
    {
        return None;
    }
    if let Some(name) = super::wikidata::fact_subject(raw) {
        return Some(name);
    }
    if let Some(setting) = crate::query_focus::project_setting(raw) {
        return Some(setting.project.to_owned());
    }

    // Article names often contain a connector lost in keyword cleanup, as
    // in "la costa de Galicia" or "the Statue of Liberty". Avoid comparing
    // two places as though they formed a single name.
    let original = raw
        .trim_matches(['¿', '?', ' '])
        .split_whitespace()
        .collect::<Vec<_>>();
    if let Some((i, _)) = original.windows(4).enumerate().find(|(_, span)| {
        matches!(span[0].to_ascii_lowercase().as_str(), "el" | "la" | "the")
            && span[1].chars().all(char::is_alphabetic)
            && matches!(span[2], "de" | "of")
            && span[3].starts_with(char::is_uppercase)
    }) {
        let end = i
            + 3
            + original[i + 3..]
                .iter()
                .take_while(|w| w.starts_with(char::is_uppercase))
                .count();
        if end - i <= 6
            && !original[end..]
                .iter()
                .any(|w| w.starts_with(char::is_uppercase))
            && !original[1..i.max(1)]
                .iter()
                .any(|w| w.starts_with(char::is_uppercase))
        {
            return Some(original[i + 1..end].join(" "));
        }
    }
    let words: Vec<_> = cleaned.split_whitespace().collect();
    if words.len() < 3 {
        return None;
    }
    let chunks: Vec<_> = words
        .split(|w| !w.starts_with(char::is_uppercase))
        .filter(|chunk| !chunk.is_empty())
        .collect();
    let name = match chunks.as_slice() {
        [name] => *name,
        // A sentence-initial noun can introduce an attribute rather than
        // a second entity ("Durée de vie du Kindle Paperwhite"). Require a
        // grammatical connector, intervening prose and a full multiword name.
        [first, name]
            if first.len() == 1
                && original.first() == first.first()
                && original.get(1).is_some_and(|p| name_connector(p))
                && first[0].chars().skip(1).all(char::is_lowercase)
                && name.len() >= 2
                && name.len() + 1 < words.len() =>
        {
            *name
        }
        _ => return None,
    };
    // Consecutive acronyms may be lists of sources or products, not a name.
    if (name.len() >= 2 && name.iter().all(|w| w.chars().all(char::is_uppercase)))
        || name.len() == words.len()
        || name.len() > 5
    {
        return None;
    }
    if !original.windows(name.len()).any(|run| run == name) {
        // Topic cleanup removes articles and prepositions inside proper
        // names. Recover the exact span without joining a list of entities.
        let start = original.iter().position(|w| *w == name[0])?;
        let end = original.iter().rposition(|w| Some(w) == name.last())?;
        if end < start || end - start >= 8 {
            return None;
        }
        let span = &original[start..=end];
        if !span
            .iter()
            .copied()
            .filter(|w| !name_connector(w))
            .eq(name.iter().copied())
        {
            return None;
        }
        return Some(span.join(" "));
    }
    if name.len() == 1 {
        let w = name[0];
        let mixed = w
            .chars()
            .skip(1)
            .any(|c| c.is_ascii_digit() || c.is_uppercase());
        let named = original
            .windows(2)
            .any(|p| matches!(p[0], "el" | "la" | "the") && p[1] == w);
        if w.chars().count() < 4 || !mixed && !named && (w == words[0] || words.len() > 4) {
            return None;
        }
    }
    Some(name.join(" "))
}

fn name_connector(word: &str) -> bool {
    matches!(
        word,
        "of" | "the"
            | "de"
            | "del"
            | "la"
            | "las"
            | "los"
            | "el"
            | "du"
            | "des"
            | "le"
            | "les"
            | "di"
            | "della"
            | "dello"
            | "da"
            | "do"
            | "dos"
    )
}

fn article_query(cleaned: &str, anchor: Option<&str>) -> String {
    // Ask this index for the named article. The full question is still used
    // to rank results and select supporting text. Boolean OR in CirrusSearch
    // doesn't reliably union all terms of the two operands.
    if let Some(name) = anchor {
        return name.to_owned();
    }
    // Long plain-language questions often overconstrain encyclopedia search.
    // Keep an ordered set of topical terms. Explicit expressions stay intact.
    let terms = cleaned.split_whitespace().collect::<Vec<_>>();
    if terms.len() < 4
        || constrained(cleaned)
        || terms.iter().any(|t| !t.chars().all(char::is_alphabetic))
    {
        return cleaned.to_owned();
    }
    let focus = terms
        .iter()
        .filter(|w| {
            !matches!(
                fold_str(w).as_str(),
                "year"
                    | "ano"
                    | "date"
                    | "fecha"
                    | "where"
                    | "according"
                    | "segun"
                    | "can"
                    | "puede"
                    | "debe"
                    | "should"
                    | "typically"
                    | "common"
                    | "usual"
                    | "using"
                    | "used"
            )
        })
        .copied()
        .collect::<Vec<_>>();
    if focus.len() >= 2 && focus.len() < terms.len() {
        return focus.join(" ");
    }
    cleaned.to_owned()
}

// A name embedded in a longer question often identifies the article. Keep
// a single unambiguous multiword name intact. Never drop explicit operators
// or a numeric qualifier such as an edition, year or version.
fn fallback_topic(cleaned: &str) -> String {
    let words: Vec<_> = cleaned.split_whitespace().collect();
    if constrained(cleaned) {
        return String::new();
    }
    let names: Vec<_> = words
        .split(|w| !w.starts_with(char::is_uppercase))
        .filter(|run| !run.is_empty())
        .collect();
    if let [name] = names.as_slice()
        && name.len() >= 2
    {
        return name.join(" ");
    }
    let focused = extract_focused_terms(cleaned, if words.len() > 4 { 3 } else { 2 });
    if focused.len() < 2 {
        return String::new();
    }
    focused.join(" ")
}

// Strip question scaffolding only for the selected language. Avoid modifying
// place names, quoted queries and technical symbols.
fn topic_query(query: &str, lang: &str) -> String {
    let stop = match lang {
        "en" => {
            "what which who how why when where is are was were do did does the a an of in on for many much has have and"
        }
        "es" => {
            "que cual cuales quien como cuando donde cuanto cuantos cuantas es son fue se ha tiene hay el la las los un una de del en al para por y"
        }
        "it" => {
            "cosa che chi come quale quali qual dove quando perché quanto quanti quante è sono si ha nel nella di del dello della dell il lo la un una le i gli l per in a"
        }
        "pt" => {
            "qual quais quem como quando onde o a os as de do da dos das no na um uma e é foi são tem quantos quantas para"
        }
        "fr" => {
            "quel quels quelle quelles que quoi qui est sont le la les des de du dans au aux un une et il elle t a été quand comment où combien d l"
        }
        "de" => {
            "was wer wann wo wie warum viele ist sind wurde hat der die das des ein eine eines den dem von zu im in auf für"
        }
        _ => return clean_query(query),
    };
    if literal_expression(query) {
        return query.to_string();
    }
    let terms: Vec<_> = query
        .split(|c: char| c.is_whitespace() || matches!(c, '’' | '\''))
        .map(|w| w.trim_matches(['¿', '?', '!', ',', ':', ';']))
        .filter(|w| {
            let lower = if lang == "es" {
                fold_str(w)
            } else {
                w.to_lowercase()
            };
            !w.is_empty() && !stop.split_whitespace().any(|s| s == lower)
        })
        .collect();
    if terms.is_empty() {
        query.trim().to_owned()
    } else {
        terms.join(" ")
    }
}

fn fold_str(s: &str) -> String {
    crate::engine::fold_basic(s)
}

fn fold_terms(cleaned: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for tok in fold_str(cleaned).split(|c: char| !c.is_alphanumeric()) {
        // Keep >=3 char Latin terms OR >=2 char CJK/non-ASCII script tokens (e.g. Japanese kanji)
        let is_non_latin = tok.chars().any(|c| c as u32 > 0x024F);
        let min_len = if is_non_latin { 2 } else { 3 };
        if tok.chars().count() >= min_len && seen.insert(tok.to_string()) {
            out.push(tok.to_string());
        }
    }
    out
}

fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#039;", "'")
}

#[cfg(test)]
mod topics {
    use super::*;
    #[tokio::test]
    async fn attribution_uses_one_request_per_index_on_a_match_and_a_miss() {
        use crate::providers::wikidata::WikidataProvider;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}/w/api.php", listener.local_addr().unwrap());
        let (sent, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut lines = BufReader::new(&mut stream).lines();
                let line = lines.next_line().await.unwrap().unwrap();
                while lines
                    .next_line()
                    .await
                    .unwrap()
                    .is_some_and(|s| !s.is_empty())
                {}
                let url = url::Url::parse(&format!(
                    "http://localhost{}",
                    line.split_whitespace().nth(1).unwrap()
                ))
                .unwrap();
                let args: std::collections::HashMap<_, _> =
                    url.query_pairs().into_owned().collect();
                let body = if line.contains("Nebula") {
                    r#"{"query":{"pages":[]},"search":[]}"#
                } else {
                    r#"{"query":{"pages":[{"title":"Solar Echo","extract":"A play by Ada."}]},"search":[{"id":"Q22","label":"Solar Echo","description":"play by Ada"}]}"#
                };
                sent.send(args).unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let client = Client::builder().no_proxy().build().unwrap();
        let mut wiki = WikipediaProvider::new(client.clone());
        wiki.test_endpoint = Some(api.clone());
        let mut data = WikidataProvider::new(client);
        data.test_endpoint = Some(api);
        for (title, count) in [("Solar Echo", 1), ("Nebula Lights", 0)] {
            let q = ProviderQuery {
                query: format!("¿Quién escribió {title}?"),
                lang: "es".into(),
                lang_explicit: false,
                limit: 8,
                near: None,
                deadline: None,
                freshness: pirgano_core::Freshness::Any,
                category: pirgano_core::SearchCategory::Auto,
            };
            assert_eq!(wiki.search(&q).await.unwrap().len(), count);
            assert_eq!(data.search(&q).await.unwrap().len(), count);
            let wp = seen.try_recv().unwrap();
            let wd = seen.try_recv().unwrap();
            assert_eq!(wp["gsrsearch"], title);
            assert_eq!(wp["prop"], "extracts");
            assert_eq!(wd["action"], "wbsearchentities");
            assert_eq!(wd["search"], title);
            assert_eq!(wd["language"], "es");
            assert!(seen.try_recv().is_err());
        }
        server.abort();
    }

    #[tokio::test]
    async fn one_request_fetches_text_and_nearby_and_throttling_stops_followups() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/w/api.php", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for status in ["200 OK", "429 Too Many Requests"] {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                    .unwrap();
                let mut lines = BufReader::new(&socket).lines();
                let request = lines.next().unwrap().unwrap();
                for line in lines {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                let body = r#"{"query":{"search":[{"title":"Test monument"}],"geosearch":[{"title":"Test monument","lat":1,"lon":2,"dist":10}]}}"#;
                write!(socket,"HTTP/1.1 {status}\r\nContent-Length: {}\r\nRetry-After: 30\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                assert!(request.contains("list=search%7Cgeosearch"));
                assert!(request.contains("gscoord=1.000000%7C2.000000"));
                assert!(request.contains("gsradius=10000"));
                assert!(request.contains("srsearch=Test"));
            }
        });
        let wiki = WikipediaProvider::new(Client::builder().no_proxy().build().unwrap());
        let call = || {
            wiki.request(
                &url,
                "Test",
                5,
                false,
                Some(GeoNear {
                    lat: 1.,
                    lon: 2.,
                    radius_km: 30.,
                }),
                true,
            )
        };
        let body = call().await.unwrap().query.unwrap();
        assert_eq!(body.search.len(), 1);
        assert_eq!(body.geosearch.len(), 1);
        assert!(call().await.err().unwrap().to_string().contains("HTTP 429"));
        server.join().unwrap();
        assert!(
            wiki.query_once(&url, "en", "Test", 5, false)
                .await
                .unwrap_err()
                .to_string()
                .contains("cooldown")
        );
    }

    #[test]
    fn focuses_named_subjects_without_erasing_comparisons() {
        for (raw, lang, name) in [
            (
                "Durée de vie du Kindle Paperwhite",
                "fr",
                "Kindle Paperwhite",
            ),
            (
                "Frequenza di aggiornamento dello schermo Steam Deck OLED",
                "it",
                "Steam Deck OLED",
            ),
            (
                "¿Cuándo se declaró la Alhambra Patrimonio de la Humanidad?",
                "es",
                "Alhambra Patrimonio de la Humanidad",
            ),
            (
                "historia Palacio Real de Madrid",
                "es",
                "Palacio Real de Madrid",
            ),
        ] {
            let topic = topic_query(raw, lang);
            assert_eq!(article_anchor(raw, &topic).as_deref(), Some(name), "{raw}");
        }
        for (raw, lang) in [
            ("vols Paris et New York", "fr"),
            ("viaje de Lima a Buenos Aires", "es"),
            ("voo Porto e Rio de Janeiro", "pt"),
            ("Flüge zwischen Hamburg und New York", "de"),
            ("aeroporto di Roma contro Milano Malpensa", "it"),
            ("Durée de vie du Kindle Paperwhite 2025", "fr"),
            ("USB ou Thunderbolt Pro", "fr"),
        ] {
            let topic = topic_query(raw, lang);
            assert!(article_anchor(raw, &topic).is_none(), "{raw}");
        }
    }

    #[test]
    fn fallback_preserves_unique_names_and_explicit_restrictions() {
        assert_eq!(
            fallback_topic("historia Buenos Aires argentina"),
            "Buenos Aires"
        );
        assert_eq!(
            fallback_topic("Mount Everest first ascent"),
            "Mount Everest"
        );
        for query in [
            "Lisbon conference 2020",
            "space OR time",
            "one -two three",
            "site:example.org one two",
        ] {
            assert!(fallback_topic(query).is_empty());
        }
        assert_eq!(
            topic_query("¿Cuantos habitantes tiene Bogotá?", "es"),
            "habitantes Bogotá"
        );
    }

    #[test]
    fn single_call_focus_preserves_user_constraints() {
        for (raw, lang, name) in [
            ("población de Costa Rica", "es", "Costa Rica"),
            (
                "James Webb Space Telescope launch date",
                "en",
                "James Webb Space Telescope",
            ),
            ("batería del Kindle Paperwhite", "es", "Kindle Paperwhite"),
            (
                "¿En qué año cayó el muro de Berlín?",
                "es",
                "muro de Berlín",
            ),
            (
                "fecha de construcción de la Giralda de noche",
                "es",
                "Giralda",
            ),
            (
                "who built the Statue of Liberty?",
                "en",
                "Statue of Liberty",
            ),
        ] {
            let topic = topic_query(raw, lang);
            let anchor = article_anchor(raw, &topic);
            assert_eq!(anchor.as_deref(), Some(name));
            assert_eq!(article_query(&topic, anchor.as_deref()), name);
        }
        for q in [
            "city Berlin 1989",
            "Cairo metro Q4 22",
            "latest news about NASA",
            "difference between Rome and Naples",
            "quién gobierna hoy en Puerto Rico",
            "all about Rust v1.80",
            "before London -museum",
            "history of C++",
            "site:wikipedia.org Los Angeles tourism",
            "price of \"New York\" tickets",
            "latest news NOT Berlin",
            "france without Paris museums",
            "New York vs Los Angeles",
            "tallest building in Germany",
            "recommended water intake WHO CDC",
        ] {
            assert!(article_anchor(q, q).is_none(), "{q}");
            assert_eq!(article_query(q, None), q, "{q}");
        }
        for raw in [
            "longest lake in Africa length",
            "el río más caudaloso de América",
        ] {
            let topic = topic_query(raw, if raw.starts_with("el") { "es" } else { "en" });
            assert!(article_anchor(raw, &topic).is_none());
            assert_eq!(article_query(&topic, None), topic);
        }
    }

    #[test]
    fn attribution_surfaces_the_lead_only_for_the_named_article() {
        let response = || {
            serde_json::from_str::<super::WikiResp>(r#"{"query":{"pages":[
            {"index":1,"title":"Island Song (opera)","snippet":"Later performance","extract":"Island Song was composed by Ada."},
            {"index":2,"title":"Island Song Festival","snippet":"Later performance","extract":"A festival of works."}
        ]}}"#).unwrap()
        };
        let hits = super::WikipediaProvider::hits(response(), "en", true, Some("island song"));
        assert_eq!(
            hits[0].snippet,
            "Island Song was composed by Ada. … Later performance"
        );
        assert_eq!(hits[1].snippet, "Later performance … A festival of works.");
        let hits = super::WikipediaProvider::hits(response(), "en", true, None);
        assert_eq!(
            hits[0].snippet,
            "Later performance … Island Song was composed by Ada."
        );
    }

    #[test]
    fn local_questions_keep_topics_and_symbols() {
        assert_eq!(
            topic_query("Qual è la storia dell'arte?", "it"),
            "storia arte"
        );
        assert_eq!(
            topic_query("Quelle est la population du Canada ?", "fr"),
            "population Canada"
        );
        assert_eq!(topic_query("¿Qué es C++?", "es"), "C++");
        assert_eq!(topic_query("The Who", "en"), "The Who");
        for raw in [
            "capital of New York -state",
            "how to use +rust",
            "a OR b",
            "the \"capital of Peru\"",
        ] {
            assert_eq!(topic_query(raw, "en"), raw);
            assert!(fallback_topic(raw).is_empty());
        }
        let raw = "flights from Lima and Quito";
        assert!(article_anchor(raw, &topic_query(raw, "en")).is_none());
    }
}
