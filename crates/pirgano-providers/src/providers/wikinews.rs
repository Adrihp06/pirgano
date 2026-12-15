use crate::providers::{ProviderQuery, RawHit, SearchProvider};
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

/// Open multilingual news index (Wikinews — Wikimedia API, zero API keys).
pub struct WikinewsProvider {
    client: Client,
}

impl WikinewsProvider {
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
impl SearchProvider for WikinewsProvider {
    fn name(&self) -> &'static str {
        "wikinews"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let lang = match q.lang.as_str() {
            "es" | "en" | "fr" | "de" | "pt" | "it" | "pl" | "ru" | "ja" | "zh" => q.lang.as_str(),
            _ => "en",
        };
        let url = format!("https://{lang}.wikinews.org/w/api.php");
        let limit = q.limit.clamp(1, 10).to_string();

        let resp = self
            .client
            .get(&url)
            .query(&[
                ("action", "query"),
                ("list", "search"),
                ("format", "json"),
                ("utf8", "1"),
                ("srsort", "create_timestamp_desc"),
                ("srsearch", q.query.as_str()),
                ("srlimit", limit.as_str()),
            ])
            .send()
            .await
            .map_err(|e| PirganoError::Provider {
                provider: "wikinews".into(),
                message: e.to_string(),
            })?;

        if !resp.status().is_success() {
            return Err(PirganoError::Provider {
                provider: "wikinews".into(),
                message: format!("HTTP {}", resp.status()),
            });
        }

        let body: WikiResp = resp.json().await.map_err(|e| PirganoError::Provider {
            provider: "wikinews".into(),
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
                    url: format!("https://{lang}.wikinews.org/wiki/{slug}"),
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
