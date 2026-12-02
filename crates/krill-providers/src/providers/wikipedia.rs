use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::{clean_query, extract_focused_terms};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use krill_core::{KrillError, Result};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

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
use reqwest::Client;
use serde::Deserialize;

pub struct WikipediaProvider {
    client: Client,
}

impl WikipediaProvider {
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
impl SearchProvider for WikipediaProvider {
    fn name(&self) -> &'static str {
        "wikipedia"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let lang = match q.lang.as_str() {
            "es" | "en" | "fr" | "de" | "pt" | "it" | "nl" | "pl" | "ru" | "ja" | "zh" | "ko"
            | "ar" | "ca" => q.lang.as_str(),
            _ => "en",
        };
        let url = format!("https://{lang}.wikipedia.org/w/api.php");
        let limit = q.limit.clamp(1, 15);
        let cleaned = clean_query(&q.query);
        let word_count = cleaned.split_whitespace().count();

        let mut hits = self.query_once(&url, lang, &cleaned, limit).await?;
        // Only relax long conversational queries (>4 words). Never relax short POI/entity names
        // like "Hola Coffee Roastery" or "Small Caffe", which would drop the brand and match Starbucks!
        if hits.len() < 3 && word_count > 4 {
            let focused = extract_focused_terms(&q.query, 3).join(" ");
            if !focused.is_empty() && focused != cleaned {
                if let Ok(extra) = self.query_once(&url, lang, &focused, limit).await {
                    let mut seen: std::collections::HashSet<String> =
                        hits.iter().map(|h| h.url.clone()).collect();
                    for h in extra {
                        if seen.insert(h.url.clone()) {
                            hits.push(h);
                        }
                    }
                }
            }
        }

        // Entity coherence guard: discard false-positive Wikipedia hits (e.g. "Starbucks" for
        // "Hola Coffee Roastery", or generic city article "Baena" when it doesn't mention "Parque").
        let query_terms = fold_terms(&cleaned);
        if query_terms.len() >= 2 {
            let min_required = 2usize;
            hits.retain(|h| {
                let hay = fold_str(&format!("{} {}", h.title, h.snippet));
                let matched = query_terms.iter().filter(|t| hay.contains(t.as_str())).count();
                let title_lc = fold_str(&h.title);
                let title_matches_exact = query_terms.iter().all(|t| title_lc.contains(t.as_str()));
                title_matches_exact || matched >= min_required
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

impl WikipediaProvider {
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
                provider: "wikipedia".into(),
                message: e.to_string(),
            })?;

        if !resp.status().is_success() {
            return Err(KrillError::Provider {
                provider: "wikipedia".into(),
                message: format!("HTTP {}", resp.status()),
            });
        }

        let body: WikiResp = resp.json().await.map_err(|e| KrillError::Provider {
            provider: "wikipedia".into(),
            message: format!("decode json: {e}"),
        })?;

        let items = body.query.map(|w| w.search).unwrap_or_default();
        Ok(items
            .into_iter()
            .map(|item| {
                let slug = utf8_percent_encode(&item.title.replace(' ', "_"), WIKI_PATH_SET)
                    .to_string();
                let clean_snippet = strip_html_tags(&item.snippet);
                let published_at = item
                    .timestamp
                    .as_deref()
                    .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
                    .map(|dt| dt.with_timezone(&Utc));
                RawHit {
                    url: format!("https://{lang}.wikipedia.org/wiki/{slug}"),
                    title: item.title,
                    snippet: clean_snippet,
                    published_at,
                }
            })
            .collect())
    }
}

fn strip_html_tags(input: &str) -> String {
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
