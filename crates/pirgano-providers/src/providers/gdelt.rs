use super::budget::RequestBudget;
use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDateTime, Utc};
use pirgano_core::{Freshness, PirganoError, Result};
use reqwest::{Client, Url};
use serde::Deserialize;

pub struct GdeltProvider {
    client: Client,
    budget: RequestBudget,
}

impl GdeltProvider {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            budget: RequestBudget::new("gdelt"),
        }
    }
}

#[derive(Deserialize)]
struct GdeltResp {
    articles: Vec<GdeltArticle>,
}

#[derive(Deserialize)]
struct GdeltArticle {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    domain: String,
    #[serde(default)]
    seendate: String,
}

#[async_trait]
impl SearchProvider for GdeltProvider {
    fn name(&self) -> &'static str {
        "gdelt"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        // GDELT Doc API dislikes punctuation/quotes in raw queries; keep clean terms.
        let clean_q: String = q
            .query
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c.is_whitespace() {
                    c
                } else {
                    ' '
                }
            })
            .collect();
        let terms: Vec<&str> = clean_q
            .split_whitespace()
            .filter(|w| w.len() >= 2)
            .take(8)
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let gdelt_query = terms.join(" ");

        let timespan = match q.freshness {
            Freshness::Day => "1d",
            Freshness::Week => "1w",
            Freshness::Month => "1m",
            Freshness::Any => "3m",
        };
        let max_records = q.limit.clamp(1, 20).to_string();

        let request = self
            .client
            .get("https://api.gdeltproject.org/api/v2/doc/doc")
            .query(&[
                ("query", gdelt_query.as_str()),
                ("mode", "ArtList"),
                ("format", "json"),
                ("maxrecords", max_records.as_str()),
                ("timespan", timespan),
                ("sort", "HybridRel"),
            ])
            .timeout(std::time::Duration::from_millis(1800));
        let response = self.budget.send(request, true).await?;
        let data = self.budget.body(response, 512 * 1024).await?;
        parse_articles(&data, q.limit.min(20))
    }
}

fn parse_articles(data: &[u8], limit: usize) -> Result<Vec<RawHit>> {
    // A plaintext diagnostic sometimes comes back with HTTP 200. It is
    // important that exhausted or malformed searches show up in the stats.
    let response: GdeltResp = serde_json::from_slice(data).map_err(|_| PirganoError::Provider {
        provider: "gdelt".into(),
        message: "invalid news response".into(),
    })?;
    Ok(response
        .articles
        .into_iter()
        .filter_map(|a| {
            let url = Url::parse(&a.url).ok()?;
            if !matches!(url.scheme(), "http" | "https")
                || !url.has_host()
                || !url.username().is_empty()
                || url.password().is_some()
                || a.title.trim().is_empty()
            {
                return None;
            }
            let snippet = format!("{} ({})", a.title, a.domain);
            Some(RawHit::simple(
                url.to_string(),
                a.title,
                snippet,
                parse_gdelt_date(&a.seendate),
            ))
        })
        .take(limit)
        .collect())
}

fn parse_gdelt_date(s: &str) -> Option<DateTime<Utc>> {
    // Format: 20261202T101500Z
    NaiveDateTime::parse_from_str(s.trim(), "%Y%m%dT%H%M%SZ")
        .ok()
        .map(|ndt| ndt.and_utc())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_errors_from_empty_news() {
        for data in ["rate limit exceeded", "{\"error\":\"query too short\"}"] {
            assert!(parse_articles(data.as_bytes(), 3).is_err());
        }
        assert!(parse_articles(br#"{"articles":[]}"#, 3).unwrap().is_empty());
        let data = br#"{"articles":[
            {"url":"httpx:fake", "title":"fake"},
            {"url":"https://bad@example.org/", "title":"fake"},
            {"url":"https://example.org/a","title":"news","seendate":"20261202T101500Z"}
        ]}"#;
        let hits = parse_articles(data, 4).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].published_at.is_some());
    }
}
