use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::{clean_query, extract_focused_terms, extract_proper_nouns};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use pirgano_core::{PirganoError, Result};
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
    variants: bool,
    budget: super::budget::RequestBudget,
}

impl WikivoyageProvider {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            variants: false,
            budget: super::budget::RequestBudget::new("wikivoyage"),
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

        // Only relax long conversational travel queries (>4 words, e.g. "qué ver en Kioto en 3 días...").
        // Never relax short specific POI names like "Hola Coffee Roastery" or "Small Caffe Milan",
        // otherwise MediaWiki matches generic "Coffee" pages (Coffee Bay, Boquete, etc.).
        let cleaned = clean_query(&q.query);
        let word_count = cleaned.split_whitespace().count();
        let mut search_variants: Vec<String> = Vec::new();
        if word_count > 4 {
            let proper = extract_proper_nouns(&q.query);
            if let Some(first_place) = proper.first() {
                search_variants.push(first_place.clone());
            }
            let focused = extract_focused_terms(&q.query, 3).join(" ");
            if !focused.is_empty()
                && !search_variants
                    .iter()
                    .any(|v| v.eq_ignore_ascii_case(&focused))
            {
                search_variants.push(focused);
            }
        } else if !cleaned.is_empty() {
            search_variants.push(cleaned.clone());
        } else {
            search_variants.push(q.query.clone());
        }

        let mut hits = Vec::new();
        let mut seen = std::collections::HashSet::new();

        if search_variants.is_empty() {
            search_variants.push(cleaned.clone());
        }
        for variant in search_variants
            .into_iter()
            .take(1 + usize::from(self.variants))
        {
            let batch = match self.query_once(&url, lang, &variant, limit).await {
                Ok(batch) => batch,
                Err(err) if hits.is_empty() => return Err(err),
                Err(_) => break,
            };
            for h in batch {
                if seen.insert(h.url.clone()) {
                    hits.push(h);
                }
            }
            if hits.len() >= limit {
                break;
            }
        }

        // Entity coherence guard ALWAYS applied so Wikivoyage never returns unrelated destinations
        // (e.g. Washington, Mariana Islands, Tokyo) when only one generic word like "coffee" matches.
        let q_terms = fold_terms(&cleaned);
        if q_terms.len() >= 2 {
            let min_required = 2usize;
            hits.retain(|h| {
                let hay = fold_str(&format!("{} {}", h.title, h.snippet));
                let matched = q_terms.iter().filter(|t| hay.contains(t.as_str())).count();
                let title_lc = fold_str(&h.title);
                let title_is_place = q_terms.iter().any(|t| t.len() >= 4 && title_lc == *t);
                title_is_place || matched >= min_required
            });
        }

        hits.truncate(limit);
        Ok(hits)
    }
}

fn fold_str(s: &str) -> String {
    s.chars()
        .map(|c| match c.to_lowercase().next().unwrap_or(c) {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            other => other,
        })
        .collect()
}

fn fold_terms(cleaned: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for tok in fold_str(cleaned).split(|c: char| !c.is_alphanumeric()) {
        if tok.len() >= 3 && seen.insert(tok.to_string()) {
            out.push(tok.to_string());
        }
    }
    out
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
        let request = self.client.get(url).query(&[
            ("action", "query"),
            ("list", "search"),
            ("format", "json"),
            ("utf8", "1"),
            ("srsearch", query),
            ("srlimit", limit_s.as_str()),
        ]);
        let resp = self.budget.send(request, true).await?;
        let body: WikiResp = resp.json().await.map_err(|e| PirganoError::Provider {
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
                    social: None,
                    place: None,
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
