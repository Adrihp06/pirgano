use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::{clean_query, extract_focused_terms, extract_proper_nouns};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use krill_core::{KrillError, Result};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use reqwest::Client;
use serde::Deserialize;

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

/// Open multilingual travel guide index (Wikivoyage — Wikimedia API, zero API keys).
pub struct WikivoyageProvider {
    client: Client,
}

impl WikivoyageProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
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
}

#[derive(Deserialize)]
struct WikiItem {
    title: String,
    #[serde(default)]
    snippet: String,
    #[serde(default)]
    timestamp: Option<String>,
}

#[async_trait]
impl SearchProvider for WikivoyageProvider {
    fn name(&self) -> &'static str {
        "wikivoyage"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let lang = match q.lang.as_str() {
            "es" | "en" | "fr" | "de" | "pt" | "it" | "nl" | "pl" | "ru" | "ja" | "zh" => {
                q.lang.as_str()
            }
            _ => "en",
        };
        let url = format!("https://{lang}.wikivoyage.org/w/api.php");
        let limit = q.limit.clamp(1, 12);

        // Travel queries are often conversational ("qué ver en Kioto en 3 días...").
        // Search the primary destination proper noun first so the canonical city guide
        // (e.g. Kioto, Hakone) always ranks #1, plus cleaned query for detail matches!
        let mut search_variants: Vec<String> = Vec::new();
        let proper = extract_proper_nouns(&q.query);
        if let Some(first_place) = proper.first() {
            search_variants.push(first_place.clone());
        }
        let focused = extract_focused_terms(&q.query, 3).join(" ");
        if !focused.is_empty() && !search_variants.iter().any(|v| v.eq_ignore_ascii_case(&focused)) {
            search_variants.push(focused);
        }
        let cleaned = clean_query(&q.query);
        if !cleaned.is_empty() && !search_variants.iter().any(|v| v.eq_ignore_ascii_case(&cleaned)) {
            search_variants.push(cleaned);
        }

        let mut hits = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for variant in search_variants.into_iter().take(2) {
            if let Ok(batch) = self.query_once(&url, lang, &variant, limit).await {
                for h in batch {
                    if seen.insert(h.url.clone()) {
                        hits.push(h);
                    }
                }
            }
            if hits.len() >= limit {
                break;
            }
        }
        hits.truncate(limit);
        Ok(hits)
    }
}

impl WikivoyageProvider {
    async fn query_once(
        &self,
        url: &str,
        lang: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<RawHit>> {
        let limit_s = limit.to_string();
        let resp = self
            .client
            .get(url)
            .query(&[
                ("action", "query"),
                ("list", "search"),
                ("format", "json"),
                ("utf8", "1"),
                ("srsearch", query),
                ("srlimit", limit_s.as_str()),
            ])
            .send()
            .await
            .map_err(|e| KrillError::Provider {
                provider: "wikivoyage".into(),
                message: e.to_string(),
            })?;

        if !resp.status().is_success() {
            return Err(KrillError::Provider {
                provider: "wikivoyage".into(),
                message: format!("HTTP {}", resp.status()),
            });
        }

        let body: WikiResp = resp.json().await.map_err(|e| KrillError::Provider {
            provider: "wikivoyage".into(),
            message: format!("decode json: {e}"),
        })?;

        let items = body.query.map(|w| w.search).unwrap_or_default();
        Ok(items
            .into_iter()
            .map(|item| {
                let slug = utf8_percent_encode(&item.title.replace(' ', "_"), PATH_SET).to_string();
                let published_at = item
                    .timestamp
                    .as_deref()
                    .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
                    .map(|dt| dt.with_timezone(&Utc));
                RawHit {
                    url: format!("https://{lang}.wikivoyage.org/wiki/{slug}"),
                    title: item.title,
                    snippet: strip_html(&item.snippet),
                    published_at,
                }
            })
            .collect())
    }
}

fn strip_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&#039;", "'")
}
