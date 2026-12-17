//! Town at the `near` coordinates of a Places search, via Nominatim reverse geocoding.
//!
//! A caller's query sometimes names a wrong or too broad area ("Festa Dei Bambini - Lavina Rezzo
//! Genoa": Rezzo is in the province of Imperia). The municipality at the coordinates is a reliable
//! locality: fusion accepts it as a locality match and web engine queries get it added.
//!
//! Politeness: Nominatim allows 1 request/s with a descriptive User-Agent. The lookup uses the
//! shared provider client (generic Pirgano UA from `[general] user_agent`) and the same limiter as
//! the `osm` provider's Nominatim fallback, waits for a slot only inside its time budget, and
//! caches every answer by coordinates rounded to 3 decimals (~100 m).

use crate::providers::budget::RequestBudget;
use governor::clock::DefaultClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use pirgano_core::GeoNear;
use pirgano_core::config::ReverseGeocodeConfig;
use pirgano_fetch::CacheStore;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;
use tracing::debug;

pub type NominatimLimiter = RateLimiter<NotKeyed, InMemoryState, DefaultClock>;

/// One Nominatim request per 1.1 s, shared by every Nominatim caller of the process.
pub fn new_nominatim_limiter() -> Arc<NominatimLimiter> {
    let quota = Quota::with_period(Duration::from_millis(1_100))
        .expect("valid period")
        .allow_burst(NonZeroU32::new(1).expect("nonzero burst"));
    Arc::new(RateLimiter::direct(quota))
}

const REVERSE_URL: &str = "https://nominatim.openstreetmap.org/reverse";

/// The municipality at a point: its local name and, when it differs, its name in the search
/// language (e.g. "Genova" / "Genoa").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TownHint {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub localized: Option<String>,
}

impl TownHint {
    /// Every name the town goes by (local first).
    pub fn names(&self) -> Vec<&str> {
        let mut out = vec![self.name.as_str()];
        if let Some(l) = self.localized.as_deref()
            && !l.eq_ignore_ascii_case(&self.name)
        {
            out.push(l);
        }
        out
    }
}

/// Cache key for a point: coordinates rounded to 3 decimals, plus the language (it picks the
/// localized name).
pub fn cache_key(near: GeoNear, lang: &str) -> String {
    // `+ 0.0` turns -0.000 into 0.000 so both sides of the equator/meridian share a key.
    let lat = (near.lat * 1_000.0).round() / 1_000.0 + 0.0;
    let lon = (near.lon * 1_000.0).round() / 1_000.0 + 0.0;
    format!("revgeo:v1:{lat:.3},{lon:.3}:{}", primary_lang(lang))
}

fn primary_lang(lang: &str) -> String {
    lang.trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[derive(Deserialize)]
struct ReverseResp {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    addresstype: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    address: HashMap<String, String>,
    #[serde(default)]
    namedetails: HashMap<String, String>,
}

/// Address levels that name a municipality, most specific last-resort order.
const TOWN_KEYS: [&str; 4] = ["city", "town", "village", "municipality"];

/// Parses a Nominatim `/reverse?format=jsonv2&zoom=10&addressdetails=1&namedetails=1` answer.
/// `None` for errors (open sea, no municipality) and unparsable bodies.
pub fn parse_reverse(body: &str, lang: &str) -> Option<TownHint> {
    let resp: ReverseResp = serde_json::from_str(body).ok()?;
    town_hint(resp, lang)
}

fn town_hint(resp: ReverseResp, lang: &str) -> Option<TownHint> {
    if resp.error.is_some() {
        return None;
    }
    let is_town_object = resp
        .addresstype
        .as_deref()
        .is_some_and(|t| TOWN_KEYS.contains(&t));
    let name = if is_town_object {
        resp.name.clone().filter(|n| !n.trim().is_empty())
    } else {
        None
    }
    .or_else(|| {
        TOWN_KEYS.iter().find_map(|k| {
            resp.address
                .get(*k)
                .filter(|v| !v.trim().is_empty())
                .cloned()
        })
    })?;
    let name = name.trim().to_string();
    // The localized name is only known for the returned object itself.
    let lang = primary_lang(lang);
    let localized = (is_town_object && !lang.is_empty())
        .then(|| resp.namedetails.get(&format!("name:{lang}")))
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case(&name));
    Some(TownHint { name, localized })
}

/// Cached value: the hint, or `null` for "no town here" (cached too, so open sea costs nothing).
type Cached = Option<TownHint>;

pub struct ReverseGeocoder {
    client: Client,
    api: Arc<RequestBudget>,
    cache: CacheStore,
    cfg: ReverseGeocodeConfig,
}

impl ReverseGeocoder {
    pub fn new(
        client: Client,
        limiter: Arc<NominatimLimiter>,
        cache: CacheStore,
        cfg: ReverseGeocodeConfig,
    ) -> Self {
        Self::with_budget(
            client,
            Arc::new(RequestBudget::with_limiter("osm", limiter)),
            cache,
            cfg,
        )
    }

    pub(crate) fn with_budget(
        client: Client,
        api: Arc<RequestBudget>,
        cache: CacheStore,
        cfg: ReverseGeocodeConfig,
    ) -> Self {
        Self {
            client,
            api,
            cache,
            cfg,
        }
    }

    /// The town at `near`, within the configured budget. `None` on timeout, error or no town.
    pub async fn town_at(&self, near: GeoNear, lang: &str) -> Option<TownHint> {
        if !(near.lat.is_finite() && near.lon.is_finite()) {
            return None;
        }
        let key = cache_key(near, lang);
        if let Some(raw) = self.cache.get_kv(&key).await
            && let Ok(cached) = serde_json::from_str::<Cached>(&raw)
        {
            return cached;
        }
        let budget = Duration::from_millis(self.cfg.budget_ms);
        match tokio::time::timeout(budget, self.request(near, lang)).await {
            Ok(Ok(hint)) => {
                if let Ok(json) = serde_json::to_string(&hint) {
                    self.cache
                        .put_kv(&key, &json, self.cfg.cache_ttl_secs)
                        .await;
                }
                hint
            }
            Ok(Err(msg)) => {
                debug!("reverse geocode failed: {msg}");
                None
            }
            Err(_) => {
                debug!(
                    "reverse geocode skipped: over {}ms budget",
                    budget.as_millis()
                );
                None
            }
        }
    }

    /// One Nominatim request. `Ok(None)`: Nominatim answered but there is no town here.
    async fn request(&self, near: GeoNear, lang: &str) -> Result<Option<TownHint>, String> {
        let request = self.client.get(REVERSE_URL).query(&[
            ("lat", format!("{:.5}", near.lat)),
            ("lon", format!("{:.5}", near.lon)),
            ("format", "jsonv2".into()),
            // City level: the municipality boundary, not the hamlet or street.
            ("zoom", "10".into()),
            ("addressdetails", "1".into()),
            ("namedetails", "1".into()),
        ]);
        let resp = self
            .api
            .send(request, true)
            .await
            .map_err(|e| e.to_string())?;
        let body = self
            .api
            .body(resp, 512 * 1024)
            .await
            .map_err(|e| e.to_string())?;
        let parsed = serde_json::from_slice(&body).map_err(|_| "invalid reverse response")?;
        Ok(town_hint(parsed, lang))
    }
}

/// Folded comparison form of one word: lowercase, common Latin accents removed, edge punctuation
/// trimmed.
fn fold_word(w: &str) -> String {
    w.trim_matches(|c: char| !c.is_alphanumeric())
        .chars()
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

fn folded_words(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(fold_word)
        .filter(|w| !w.is_empty())
        .collect()
}

/// Index of the word after the last occurrence of `name` (a run of folded words) in `words`.
fn end_of_last_occurrence(words: &[String], name: &[String]) -> Option<usize> {
    if name.is_empty() || name.len() > words.len() {
        return None;
    }
    (0..=words.len() - name.len())
        .rev()
        .find(|&i| words[i..i + name.len()] == *name)
        .map(|i| i + name.len())
}

/// Web engine query for a Places search whose town is known.
///
/// - The query does not name the town: the town is appended ("Festa X Genoa" → "Festa X Genoa
///   Rezzo"). Which trailing words are a wrong area cannot be told apart from the name, so nothing
///   is dropped.
/// - The query names the town and only one or two words follow it, none of them the town: those
///   words are a broader or conflicting area and are dropped ("… Lavina Rezzo Genoa" → "… Lavina
///   Rezzo"). The town must not be the first word (then the words after it are the name).
/// - Otherwise the query is left as is. Returns `None` when nothing changes.
pub fn localize_engine_query(query: &str, town: &TownHint) -> Option<String> {
    let raw_words: Vec<&str> = query.split_whitespace().collect();
    let words: Vec<String> = raw_words.iter().map(|w| fold_word(w)).collect();
    let names: Vec<Vec<String>> = town
        .names()
        .into_iter()
        .map(folded_words)
        .filter(|n| !n.is_empty())
        .collect();
    let ends: Vec<(usize, usize)> = names
        .iter()
        .filter_map(|n| end_of_last_occurrence(&words, n).map(|end| (end, n.len())))
        .collect();
    let Some(&(end, len)) = ends.iter().max_by_key(|(end, _)| *end) else {
        let appended = format!("{} {}", query.trim(), town.name);
        return Some(appended);
    };
    let trailing = &words[end..];
    let starts_query = end == len;
    let trailing_is_area = (1..=2).contains(&trailing.len())
        && !starts_query
        && trailing
            .iter()
            .all(|w| !names.iter().any(|n| n.contains(w)));
    trailing_is_area.then(|| {
        raw_words[..end]
            .join(" ")
            .trim_end_matches([',', ';', ':', '-', '–', '—', '/'])
            .trim_end()
            .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const REZZO: &str = include_str!("../tests/fixtures/geocode/nominatim_reverse_rezzo.json");
    const GENOVA: &str = include_str!("../tests/fixtures/geocode/nominatim_reverse_genova.json");
    const OCEAN: &str = include_str!("../tests/fixtures/geocode/nominatim_reverse_ocean.json");

    fn near(lat: f64, lon: f64) -> GeoNear {
        GeoNear {
            lat,
            lon,
            radius_km: 2.0,
        }
    }

    fn hint(name: &str, localized: Option<&str>) -> TownHint {
        TownHint {
            name: name.into(),
            localized: localized.map(String::from),
        }
    }

    #[test]
    fn parses_the_municipality_from_a_reverse_answer() {
        assert_eq!(parse_reverse(REZZO, "it"), Some(hint("Rezzo", None)));
        // Same answer whatever the language when the town has a single name.
        assert_eq!(parse_reverse(REZZO, "en"), Some(hint("Rezzo", None)));
    }

    #[test]
    fn keeps_the_local_name_and_the_name_in_the_search_language() {
        assert_eq!(
            parse_reverse(GENOVA, "en"),
            Some(hint("Genova", Some("Genoa")))
        );
        assert_eq!(
            parse_reverse(GENOVA, "en-GB"),
            Some(hint("Genova", Some("Genoa")))
        );
        assert_eq!(parse_reverse(GENOVA, "it"), Some(hint("Genova", None)));
        assert_eq!(
            hint("Genova", Some("Genoa")).names(),
            vec!["Genova", "Genoa"]
        );
    }

    #[test]
    fn falls_back_to_address_fields_and_rejects_errors() {
        assert_eq!(parse_reverse(OCEAN, "en"), None);
        assert_eq!(parse_reverse("not json", "en"), None);
        let county = r#"{"addresstype":"county","name":"Provincia di Imperia",
            "address":{"town":"Pieve di Teco","county":"Provincia di Imperia"}}"#;
        assert_eq!(
            parse_reverse(county, "en"),
            Some(hint("Pieve di Teco", None))
        );
        let none = r#"{"addresstype":"county","name":"X","address":{"county":"X"}}"#;
        assert_eq!(parse_reverse(none, "en"), None);
    }

    #[test]
    fn cache_key_rounds_to_three_decimals() {
        let a = cache_key(near(44.02712, 7.90416), "it");
        assert_eq!(a, "revgeo:v1:44.027,7.904:it");
        assert_eq!(a, cache_key(near(44.0274, 7.9036), "it"));
        assert_ne!(a, cache_key(near(44.0276, 7.904), "it"));
        assert_eq!(cache_key(near(44.02712, 7.90416), "it-IT"), a);
        assert_ne!(cache_key(near(44.02712, 7.90416), "en"), a);
        // No separate key for negative zero.
        assert_eq!(
            cache_key(near(-0.0001, -0.0002), "en"),
            "revgeo:v1:0.000,0.000:en"
        );
        assert_eq!(
            cache_key(near(-33.86882, 151.20929), "en"),
            "revgeo:v1:-33.869,151.209:en"
        );
    }

    #[test]
    fn drops_a_conflicting_area_after_the_town() {
        let rezzo = hint("Rezzo", None);
        assert_eq!(
            localize_engine_query("Festa Dei Bambini - Lavina Rezzo Genoa", &rezzo).as_deref(),
            Some("Festa Dei Bambini - Lavina Rezzo")
        );
        assert_eq!(
            localize_engine_query("Santuario di Rezzo, Imperia Liguria", &rezzo).as_deref(),
            Some("Santuario di Rezzo")
        );
        // Town already last: nothing to change.
        assert_eq!(
            localize_engine_query("Festa Dei Bambini Rezzo", &rezzo),
            None
        );
        // Town is the first word: the words after it are the name, keep them.
        assert_eq!(localize_engine_query("Rezzo Castello", &rezzo), None);
        // Three or more trailing words are not a reliable area: keep.
        assert_eq!(
            localize_engine_query("Chiesa Rezzo San Martino Vescovo", &rezzo),
            None
        );
    }

    #[test]
    fn appends_the_town_when_the_query_lacks_it() {
        let rezzo = hint("Rezzo", None);
        assert_eq!(
            localize_engine_query("Festa Dei Bambini - Lavina Genoa", &rezzo).as_deref(),
            Some("Festa Dei Bambini - Lavina Genoa Rezzo")
        );
        // Either name counts, accents and case are ignored.
        let genova = hint("Genova", Some("Genoa"));
        assert_eq!(localize_engine_query("Acquario di Genoa", &genova), None);
        assert_eq!(
            localize_engine_query("Palazzo Ducale GENOVA", &genova),
            None
        );
        let multi = hint("Sant Hilari Sacalm", None);
        assert_eq!(
            localize_engine_query("Font Picant Sant Hilari Sacalm Girona", &multi).as_deref(),
            Some("Font Picant Sant Hilari Sacalm")
        );
        assert_eq!(
            localize_engine_query("Font Picant", &multi).as_deref(),
            Some("Font Picant Sant Hilari Sacalm")
        );
        let accented = hint("Albarracín", None);
        assert_eq!(
            localize_engine_query("Catedral albarracin", &accented),
            None
        );
    }
}
