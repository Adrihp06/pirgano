use super::budget::RequestBudget;
use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use pirgano_core::{PirganoError, Result};
use reqwest::{Client, Url};
use serde::Deserialize;

/// MDN Web Docs open search API (`developer.mozilla.org/api/v1/search`, zero API keys, ~150 ms).
/// High-precision official reference for Web APIs, JavaScript, TypeScript, HTTP, CSS, HTML, WASM.
pub struct MdnProvider {
    client: Client,
    budget: RequestBudget,
}

impl MdnProvider {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            budget: RequestBudget::new("mdn"),
        }
    }
}

#[derive(Deserialize)]
struct MdnResp {
    #[serde(default)]
    documents: Vec<MdnDoc>,
}

#[derive(Deserialize)]
struct MdnDoc {
    #[serde(default)]
    title: String,
    #[serde(default)]
    mdn_url: String,
    #[serde(default)]
    summary: String,
}

// A scope such as "JavaScript" can bury both sides of a comparison under
// the language overview. Keep both names for this single search, and leave
// literal expressions, compound names and comparisons of languages alone.
fn literal(query: &str) -> bool {
    query.contains(['"', '\'', ':', '/', '+', '=', '|', '(', ')'])
        || query
            .split_whitespace()
            .any(|t| t.starts_with('-') || matches!(t, "OR" | "NOT" | "AND"))
}

fn pair(terms: &str) -> Option<String> {
    let mut comparison = false;
    let mut concepts = Vec::new();
    for token in terms.split_whitespace() {
        match token.to_ascii_lowercase().as_str() {
            "vs" | "versus" | "difference" | "differences" | "compare" => comparison = true,
            "between" | "entre" | "in" | "javascript" | "js" | "css" | "html" => {}
            _ => concepts.push(token),
        }
    }
    (comparison && concepts.len() == 2).then(|| concepts.join(" "))
}

pub(crate) fn comparison(query: &str) -> Option<String> {
    if literal(query) {
        return None;
    }
    pair(&crate::query_focus::localize_technical_query(query))
}

fn search_terms(query: &str) -> String {
    if literal(query) {
        query.to_owned()
    } else {
        let terms = crate::query_focus::localize_technical_query(query);
        pair(&terms).unwrap_or(terms)
    }
}

#[async_trait]
impl SearchProvider for MdnProvider {
    fn name(&self) -> &'static str {
        "mdn"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let size = q.limit.clamp(1, 8);
        let terms = search_terms(&q.query);
        let request = self
            .client
            .get("https://developer.mozilla.org/api/v1/search")
            .query(&[("q", terms), ("size", size.to_string())]);
        let response = self.budget.send(request, true).await?;
        let data = self.budget.body(response, 512 * 1024).await?;
        parse(&data, size)
    }
}

fn parse(data: &[u8], limit: usize) -> Result<Vec<RawHit>> {
    let body: MdnResp = serde_json::from_slice(data).map_err(|_| PirganoError::Provider {
        provider: "mdn".into(),
        message: "invalid search response".into(),
    })?;
    let origin = Url::parse("https://developer.mozilla.org/").unwrap();
    Ok(body
        .documents
        .into_iter()
        .filter_map(|doc| {
            if !doc.mdn_url.starts_with('/') || doc.title.trim().is_empty() {
                return None;
            }
            let url = origin.join(&doc.mdn_url).ok()?;
            if url.origin() != origin.origin()
                || !url.username().is_empty()
                || url.password().is_some()
                || !url.path().contains("/docs/")
            {
                return None;
            }
            Some(RawHit::simple(
                url.to_string(),
                doc.title,
                doc.summary.chars().take(400).collect(),
                None,
            ))
        })
        .take(limit)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparisons_keep_the_two_concepts() {
        assert_eq!(
            comparison("JavaScript compare Map and Set").as_deref(),
            Some("Map Set")
        );
        assert!(comparison("CSS vs HTML").is_none());
        assert!(comparison("JavaScript \"foo bar\" vs baz").is_none());
        assert_eq!(
            search_terms("JavaScript debounce vs throttle difference"),
            "debounce throttle"
        );
        assert_eq!(
            search_terms("diferencia entre Map y Set en JavaScript"),
            "Map Set"
        );
        assert_eq!(
            search_terms("difference between grid and flexbox in CSS"),
            "grid flexbox"
        );
        for raw in [
            "CSS vs HTML",
            "HTML vs XHTML",
            "box sizing border box vs content box",
            "JavaScript array length",
        ] {
            assert_eq!(
                search_terms(raw),
                crate::query_focus::localize_technical_query(raw)
            );
        }
        for raw in ["JavaScript \"foo bar\" vs baz", "a vs b -c", "CSS x OR y"] {
            assert_eq!(search_terms(raw), raw);
        }
    }

    #[test]
    fn only_mdn_documents_survive() {
        let data = br#"{"documents":[
            {"title":"misleading","mdn_url":"@example.org/en-US/docs/fake"},
            {"title":"third party","mdn_url":"//example.org/en-US/docs/fake"},
            {"title":"credential","mdn_url":"//x@developer.mozilla.org/en-US/docs/fake"},
            {"title":"API","mdn_url":"/api/v1/search"},
            {"title":"Fetch","mdn_url":"/es/docs/Web/API/Fetch_API","summary":"A web API"},
            {"title":"Next","mdn_url":"/en-US/docs/next"}
        ]}"#;
        let hits = parse(data, 1).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].url,
            "https://developer.mozilla.org/es/docs/Web/API/Fetch_API"
        );
        assert_eq!(hits[0].snippet, "A web API");
        assert!(parse(b"<html>", 2).is_err());
    }
}
