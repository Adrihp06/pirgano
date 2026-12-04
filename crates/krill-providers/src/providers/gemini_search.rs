use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{NaiveDate, Utc};
use futures::stream::{self, StreamExt};
use krill_core::config::GeminiSearchConfig;
use krill_core::url_norm::normalize_url;
use krill_core::{KrillError, Result};
use reqwest::Client;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Official Google Gemini API provider using `Grounding with Google Search`
/// (`tools: [{"google_search": {}}]`).
///
/// Extracts grounded source URLs from `groundingMetadata.groundingChunks`, resolves
/// `vertexaisearch.cloud.google.com/grounding-api-redirect/...` links via zero-body HTTP `HEAD`
/// (`redirect::Policy::none()`), enforces a strict UTC daily quota (default 450/day so it stays
/// inside the 500 RPD free tier), and filters out low-value directory aggregators.
pub struct GeminiSearchProvider {
    client: Client,
    no_redirect_client: Client,
    cfg: GeminiSearchConfig,
    daily_counter: Arc<Mutex<(NaiveDate, u32)>>,
}

impl GeminiSearchProvider {
    pub fn new(client: Client, cfg: GeminiSearchConfig) -> Self {
        let no_redirect_client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_millis(1_500))
            .build()
            .unwrap_or_else(|_| client.clone());
        let today = Utc::now().date_naive();
        Self {
            client,
            no_redirect_client,
            cfg,
            daily_counter: Arc::new(Mutex::new((today, 0))),
        }
    }

    fn take_daily_slot(&self) -> bool {
        if self.cfg.daily_limit == 0 {
            return true;
        }
        let today = Utc::now().date_naive();
        let mut guard = self.daily_counter.lock().unwrap_or_else(|e| e.into_inner());
        if guard.0 != today {
            *guard = (today, 0);
        }
        if guard.1 >= self.cfg.daily_limit {
            return false;
        }
        guard.1 += 1;
        true
    }
}

#[derive(Deserialize)]
struct GeminiResponse {
    #[serde(default)]
    candidates: Vec<GeminiCandidate>,
}

#[derive(Deserialize)]
struct GeminiCandidate {
    #[serde(default)]
    content: Option<GeminiContent>,
    #[serde(rename = "groundingMetadata", default)]
    grounding_metadata: Option<GroundingMetadata>,
}

#[derive(Deserialize)]
struct GeminiContent {
    #[serde(default)]
    parts: Vec<GeminiPart>,
}

#[derive(Deserialize)]
struct GeminiPart {
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
struct GroundingMetadata {
    #[serde(rename = "groundingChunks", default)]
    grounding_chunks: Vec<GroundingChunk>,
    #[serde(rename = "groundingSupports", default)]
    grounding_supports: Vec<GroundingSupport>,
}

#[derive(Deserialize)]
struct GroundingChunk {
    #[serde(default)]
    web: Option<GroundingWeb>,
}

#[derive(Deserialize)]
struct GroundingWeb {
    #[serde(default)]
    uri: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Deserialize)]
struct GroundingSupport {
    #[serde(default)]
    segment: Option<GroundingSegment>,
    #[serde(rename = "groundingChunkIndices", default)]
    grounding_chunk_indices: Vec<usize>,
}

#[derive(Deserialize)]
struct GroundingSegment {
    #[serde(default)]
    text: Option<String>,
}

const DIRECTORY_SPAM_HOSTS: &[&str] = &[
    "nearby-res.com",
    "mapquest.com",
    "soko.fyi",
    "kitking.es",
    "burgos.capital",
    "restaurantguru.",
    "sluurpy.",
    "cybo.com",
    "infobel.",
    "cylex.",
    "misterwhat.",
    "yellowpages.",
    "nicelocal.",
    "vyMaps.",
    "vymaps.",
    "polomap.",
    "aroundus.com",
    "mindtrip.ai",
    "wanderlog.com",
    "trip.com",
    "booking.com",
    "airbnb.",
    "casa.sapo.pt",
    "idealista.",
    "imovirtual.",
];

fn is_directory_spam(url: &str) -> bool {
    let low = url.to_ascii_lowercase();
    DIRECTORY_SPAM_HOSTS.iter().any(|h| low.contains(h))
}

fn is_grounding_redirect(url: &str) -> bool {
    url.starts_with("https://vertexaisearch.cloud.google.com/grounding-api-redirect/")
        || url.starts_with("http://vertexaisearch.cloud.google.com/grounding-api-redirect/")
}

struct ParsedChunk {
    raw_uri: String,
    title: String,
    snippet: String,
}

fn extract_grounded_chunks(resp: &GeminiResponse) -> Vec<ParsedChunk> {
    let Some(cand) = resp.candidates.first() else {
        return Vec::new();
    };
    let Some(meta) = &cand.grounding_metadata else {
        return Vec::new();
    };

    let fallback_summary: String = cand
        .content
        .as_ref()
        .map(|c| {
            c.parts
                .iter()
                .filter_map(|p| p.text.as_deref())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    let mut snippets_by_idx: HashMap<usize, Vec<String>> = HashMap::new();
    for sup in &meta.grounding_supports {
        if let Some(txt) = sup
            .segment
            .as_ref()
            .and_then(|s| s.text.as_deref())
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty())
        {
            for &idx in &sup.grounding_chunk_indices {
                snippets_by_idx.entry(idx).or_default().push(txt.clone());
            }
        }
    }

    let mut out = Vec::new();
    let mut seen_uris = HashSet::new();
    for (idx, chunk) in meta.grounding_chunks.iter().enumerate() {
        let Some(web) = &chunk.web else {
            continue;
        };
        let Some(uri) = web
            .uri
            .as_deref()
            .map(str::trim)
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        else {
            continue;
        };
        if !seen_uris.insert(uri.to_string()) {
            continue;
        }
        let title = web
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or("Web result")
            .to_string();

        let snippet = match snippets_by_idx.get(&idx) {
            Some(parts) if !parts.is_empty() => {
                let joined = parts.join(" ");
                // Include lead sentence of fallback_summary when the cited support segment is a
                // follow-up sentence (e.g. "Declared a Bien de Interés Patrimonial...") that omits
                // the place name, so downstream entity matching sees the grounded entity context.
                let lead = fallback_summary
                    .split_once(". ")
                    .map(|(first, _)| first)
                    .unwrap_or(&fallback_summary);
                if !lead.is_empty() && !joined.contains(lead) {
                    format!("{lead}. {joined}")
                } else {
                    joined
                }
            }
            _ => fallback_summary.clone(),
        };

        out.push(ParsedChunk {
            raw_uri: uri.to_string(),
            title,
            snippet: snippet.replace('*', "").chars().take(380).collect(),
        });
    }
    out
}

#[async_trait]
impl SearchProvider for GeminiSearchProvider {
    fn name(&self) -> &'static str {
        "gemini_search"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let Some(api_key) = self
            .cfg
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        else {
            return Ok(Vec::new());
        };
        if !self.take_daily_slot() {
            return Ok(Vec::new());
        }

        let model = self.cfg.model.trim();
        let endpoint = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
        );

        let prompt = match q.near {
            Some(near) if matches!(q.category, krill_core::SearchCategory::Places) => format!(
                "Search Google for the exact place \"{}\" near coordinates ({:.4}, {:.4}). Write 2-3 short factual sentences naming the place and citing its official website, heritage register, local tourist guide, or local press.",
                q.query, near.lat, near.lon
            ),
            _ => format!(
                "Search Google for \"{}\". Write 2-3 short factual sentences citing the most authoritative sources.",
                q.query
            ),
        };

        let body = serde_json::json!({
            "contents": [{
                "role": "user",
                "parts": [{ "text": prompt }]
            }],
            "tools": [{ "google_search": {} }],
            "generationConfig": {
                "temperature": 0.0,
                "maxOutputTokens": 160
            }
        });

        let req_fut = async {
            let resp = self
                .client
                .post(&endpoint)
                .header("x-goog-api-key", api_key)
                .json(&body)
                .send()
                .await
                .map_err(|e| KrillError::Provider {
                    provider: "gemini_search".into(),
                    message: if e.is_timeout() {
                        "timeout".into()
                    } else {
                        "network error".into()
                    },
                })?;

            let status = resp.status();
            if status.as_u16() == 429 {
                return Err(KrillError::Provider {
                    provider: "gemini_search".into(),
                    message: "rate_limited HTTP 429".into(),
                });
            }
            if !status.is_success() {
                return Err(KrillError::Provider {
                    provider: "gemini_search".into(),
                    message: format!("HTTP {}", status.as_u16()),
                });
            }

            let parsed: GeminiResponse = resp.json().await.map_err(|_| KrillError::Provider {
                provider: "gemini_search".into(),
                message: "invalid JSON response".into(),
            })?;
            Ok(parsed)
        };

        let parsed = tokio::time::timeout(Duration::from_millis(4_500), req_fut)
            .await
            .map_err(|_| KrillError::Provider {
                provider: "gemini_search".into(),
                message: "timeout".into(),
            })??;

        let chunks = extract_grounded_chunks(&parsed);
        if chunks.is_empty() {
            return Ok(Vec::new());
        }

        let max_chunks = q.limit.clamp(4, 8);
        let resolved: Vec<Option<RawHit>> = stream::iter(chunks.into_iter().take(max_chunks))
            .map(|ch| {
                let no_redir = self.no_redirect_client.clone();
                async move {
                    let final_url = if is_grounding_redirect(&ch.raw_uri) {
                        // Resolve Vertex/Grounding redirect via 0-byte HEAD (no HTML downloaded)
                        let loc = no_redir
                            .head(&ch.raw_uri)
                            .send()
                            .await
                            .ok()
                            .and_then(|r| {
                                r.headers()
                                    .get(reqwest::header::LOCATION)
                                    .and_then(|v| v.to_str().ok())
                                    .map(String::from)
                            });
                        // Fallback to GET with Policy::none() only if HEAD was rejected without Location
                        let loc = match loc {
                            Some(l) => Some(l),
                            None => no_redir
                                .get(&ch.raw_uri)
                                .send()
                                .await
                                .ok()
                                .and_then(|r| {
                                    r.headers()
                                        .get(reqwest::header::LOCATION)
                                        .and_then(|v| v.to_str().ok())
                                        .map(String::from)
                                }),
                        };
                        match loc {
                            Some(l) if l.starts_with("http://") || l.starts_with("https://") => l,
                            _ => return None,
                        }
                    } else {
                        ch.raw_uri
                    };

                    if is_directory_spam(&final_url) {
                        return None;
                    }
                    let clean_url = normalize_url(&final_url).unwrap_or(final_url);
                    let title = if ch.title.contains('.') && !ch.title.contains(' ') {
                        // Grounding chunks return bare hostnames as `title`; enrich with clean lead snippet
                        if !ch.snippet.is_empty() {
                            format!(
                                "{} — {}",
                                ch.title,
                                ch.snippet.chars().take(110).collect::<String>()
                            )
                        } else {
                            ch.title
                        }
                    } else {
                        ch.title
                    };
                    Some(RawHit::simple(clean_url, title, ch.snippet, None))
                }
            })
            .buffer_unordered(6)
            .collect()
            .await;

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for hit in resolved.into_iter().flatten() {
            if seen.insert(hit.url.clone()) {
                out.push(hit);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_grounding_chunks_and_supports_and_enforces_daily_cap() {
        let sample = r#"{
            "candidates": [{
                "content": {
                    "parts": [{ "text": "Dunbar's Close Garden is a historic walled garden off the Royal Mile in Edinburgh." }]
                },
                "groundingMetadata": {
                    "groundingChunks": [
                        { "web": { "uri": "https://dunbarsclose.co.uk/history/", "title": "dunbarsclose.co.uk" } },
                        { "web": { "uri": "https://imovel.patrimoniocultural.gov.pt/detalhes.php?code=71049", "title": "Café Chalet Suísso" } }
                    ],
                    "groundingSupports": [
                        {
                            "segment": { "text": "Dunbar's Close Garden is a 17th-century style walled garden in Edinburgh." },
                            "groundingChunkIndices": [0]
                        }
                    ]
                }
            }]
        }"#;
        let parsed: GeminiResponse = serde_json::from_str(sample).unwrap();
        let chunks = extract_grounded_chunks(&parsed);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].raw_uri, "https://dunbarsclose.co.uk/history/");
        assert!(chunks[0].snippet.contains("17th-century style walled garden"));
        assert_eq!(chunks[1].title, "Café Chalet Suísso");
        assert!(chunks[1].snippet.contains("historic walled garden"));

        assert!(is_directory_spam("https://alhambra.nearby-res.com/foo"));
        assert!(!is_directory_spam("https://dunbarsclose.co.uk/history/"));

        let cfg = GeminiSearchConfig {
            enabled: true,
            api_key: Some("test-key".into()),
            model: "gemini-2.5-flash-lite".into(),
            daily_limit: 2,
        };
        let prov = GeminiSearchProvider::new(Client::new(), cfg);
        assert!(prov.take_daily_slot());
        assert!(prov.take_daily_slot());
        assert!(!prov.take_daily_slot(), "3rd call must respect daily_limit=2");
    }
}
