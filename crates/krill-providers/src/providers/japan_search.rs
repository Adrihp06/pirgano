use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use krill_core::{GeoNear, Result};
use reqwest::Client;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

/// Japan Search official RDF/SPARQL endpoint (`https://jpsearch.go.jp/rdf/sparql`, 0 EUR, zero key).
/// Aggregates 30M+ Japanese cultural heritage items, shrines, temples, gardens, and museum collections.
/// Automatically skips non-Japan queries in 0 ms so it adds zero overhead elsewhere.
pub struct JapanSearchProvider {
    client: Client,
}

impl JapanSearchProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl SearchProvider for JapanSearchProvider {
    fn name(&self) -> &'static str {
        "japan_search"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        if !is_japan_query(&q.query, q.near) {
            return Ok(Vec::new());
        }
        let Some(term) = extract_jp_search_term(&q.query) else {
            return Ok(Vec::new());
        };

        let escaped = term.replace('\\', "\\\\").replace('"', "\\\"");
        let sparql = format!(
            "SELECT ?item ?label ?desc ?url WHERE {{ \
               ?item rdfs:label ?label . \
               FILTER(CONTAINS(?label, \"{escaped}\")) \
               OPTIONAL {{ ?item <http://schema.org/description> ?desc }} \
               OPTIONAL {{ ?item <http://schema.org/url> ?url }} \
             }} LIMIT 6"
        );

        let fut = async {
            let resp = self
                .client
                .get("https://jpsearch.go.jp/rdf/sparql")
                .header("Accept", "application/sparql-results+json")
                .query(&[("query", sparql.as_str())])
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let val: Value = resp.json().await.ok()?;
            Some(parse_japan_search_resp(&val))
        };

        Ok(tokio::time::timeout(Duration::from_millis(1_600), fut)
            .await
            .ok()
            .flatten()
            .unwrap_or_default())
    }
}

fn is_japan_query(query: &str, near: Option<GeoNear>) -> bool {
    if let Some(n) = near {
        if (24.0..=46.0).contains(&n.lat) && (122.0..=146.0).contains(&n.lon) {
            return true;
        }
    }
    query.chars().any(|c| {
        matches!(
            c as u32,
            0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        )
    })
}

fn extract_jp_search_term(query: &str) -> Option<String> {
    // Prefer the first CJK/Japanese entity token (at least 2 chars)
    for tok in query.split_whitespace() {
        let clean: String = tok
            .chars()
            .filter(|c| !matches!(c, '"' | '+' | '-' | '(' | ')' | ',' | '.'))
            .collect();
        let has_jp = clean.chars().any(|c| {
            matches!(
                c as u32,
                0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
            )
        });
        if has_jp && clean.chars().count() >= 2 {
            // Take leading up to 4 chars if long compound (e.g. "梅宮神苑" -> "梅宮" or exact)
            let chars: Vec<char> = clean.chars().collect();
            if chars.len() >= 4 {
                return Some(chars[..2].iter().collect());
            }
            return Some(clean);
        }
    }
    None
}

fn parse_japan_search_resp(val: &Value) -> Vec<RawHit> {
    let Some(bindings) = val
        .get("results")
        .and_then(|r| r.get("bindings"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for row in bindings {
        let Some(item_uri) = row.get("item").and_then(|v| v.get("value")).and_then(Value::as_str) else {
            continue;
        };
        let label = row
            .get("label")
            .and_then(|v| v.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if label.is_empty() {
            continue;
        }
        let target_url = row
            .get("url")
            .and_then(|v| v.get("value"))
            .and_then(Value::as_str)
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            .unwrap_or(item_uri);
        if !seen.insert(target_url.to_string()) {
            continue;
        }
        let desc = row
            .get("desc")
            .and_then(|v| v.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let snippet = if desc.is_empty() {
            format!("Japan Search Cultural Heritage | {item_uri}")
        } else {
            format!("Japan Search | {}", desc.chars().take(260).collect::<String>())
        };
        out.push(RawHit::simple(
            target_url.to_string(),
            label.to_string(),
            snippet,
            None,
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_japan_and_extracts_stem() {
        assert!(is_japan_query("梅宮神苑 京都市", None));
        assert!(!is_japan_query("Hola Coffee Madrid", None));
        assert_eq!(extract_jp_search_term("梅宮神苑 京都市").as_deref(), Some("梅宮"));
    }
}
