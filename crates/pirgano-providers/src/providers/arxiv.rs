use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::clean_query;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::{Freshness, PirganoError, Result};
use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::Client;
use std::time::Duration;

/// Official arXiv Atom Search API (`https://export.arxiv.org/api/query`).
/// Keyless, fast (~480 ms), returns preprints across CS, Cryptography, AI, Physics, Math.
pub struct ArxivProvider {
    client: Client,
}

impl ArxivProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl SearchProvider for ArxivProvider {
    fn name(&self) -> &'static str {
        "arxiv"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let cleaned = clean_query(&q.query);
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }

        let search_expr = format!("all:{cleaned}");
        let max_res = q.limit.clamp(3, 10).to_string();
        let sort_by = if q.freshness == Freshness::Any {
            "relevance"
        } else {
            "submittedDate"
        };

        let req = self
            .client
            .get("https://export.arxiv.org/api/query")
            .query(&[
                ("search_query", search_expr.as_str()),
                ("start", "0"),
                ("max_results", max_res.as_str()),
                ("sortBy", sort_by),
                ("sortOrder", "descending"),
            ]);

        let resp = tokio::time::timeout(Duration::from_millis(1_800), req.send())
            .await
            .map_err(|_| PirganoError::Provider {
                provider: "arxiv".into(),
                message: "timeout".into(),
            })?
            .map_err(|e| PirganoError::Provider {
                provider: "arxiv".into(),
                message: e.to_string(),
            })?;

        if !resp.status().is_success() {
            return Err(PirganoError::Provider {
                provider: "arxiv".into(),
                message: format!("HTTP {}", resp.status()),
            });
        }

        let xml = resp.text().await.map_err(|e| PirganoError::Provider {
            provider: "arxiv".into(),
            message: format!("body: {e}"),
        })?;

        Ok(parse_arxiv_atom(&xml, q.limit))
    }
}

fn parse_arxiv_atom(xml: &str, limit: usize) -> Vec<RawHit> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut out = Vec::new();
    let mut in_entry = false;
    let mut in_author = false;
    let mut current_tag = String::new();

    let mut id_url = String::new();
    let mut title = String::new();
    let mut summary = String::new();
    let mut published = String::new();
    let mut authors: Vec<String> = Vec::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if tag == "entry" {
                    in_entry = true;
                    id_url.clear();
                    title.clear();
                    summary.clear();
                    published.clear();
                    authors.clear();
                } else if in_entry && tag == "author" {
                    in_author = true;
                }
                current_tag = tag;
            }
            Ok(Event::Text(e)) => {
                if !in_entry {
                    buf.clear();
                    continue;
                }
                let txt = e
                    .unescape()
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if txt.is_empty() {
                    buf.clear();
                    continue;
                }
                match current_tag.as_str() {
                    "id" if id_url.is_empty() => {
                        id_url = txt.replace("http://arxiv.org/", "https://arxiv.org/");
                    }
                    "title" => {
                        if !title.is_empty() {
                            title.push(' ');
                        }
                        title.push_str(&txt);
                    }
                    "summary" => {
                        if !summary.is_empty() {
                            summary.push(' ');
                        }
                        summary.push_str(&txt);
                    }
                    "published" if published.is_empty() => published = txt,
                    "name" if in_author && authors.len() < 4 => authors.push(txt),
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if tag == "author" {
                    in_author = false;
                } else if tag == "entry" && in_entry {
                    if id_url.starts_with("http") && !title.is_empty() {
                        let clean_title = title.split_whitespace().collect::<Vec<_>>().join(" ");
                        let clean_sum = summary.split_whitespace().collect::<Vec<_>>().join(" ");
                        let author_prefix = if authors.is_empty() {
                            String::new()
                        } else {
                            format!("{} — ", authors.join(", "))
                        };
                        let snippet = format!(
                            "{}{}",
                            author_prefix,
                            clean_sum.chars().take(320).collect::<String>()
                        );
                        let dt = DateTime::parse_from_rfc3339(&published)
                            .ok()
                            .map(|d| d.with_timezone(&Utc));
                        out.push(RawHit::simple(id_url.clone(), clean_title, snippet, dt));
                    }
                    in_entry = false;
                    if out.len() >= limit {
                        break;
                    }
                }
                current_tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_arxiv_atom_feed() {
        let sample = r#"<?xml version="1.0" encoding="UTF-8"?>
        <feed xmlns="http://www.w3.org/2005/Atom">
          <entry>
            <id>http://arxiv.org/abs/2612.00123v1</id>
            <published>2026-12-01T14:00:00Z</published>
            <title>Fast Lattice Post-Quantum Signatures</title>
            <summary>We present an optimized ML-DSA implementation.</summary>
            <author><name>Alice Crypt</name></author>
          </entry>
        </feed>"#;
        let hits = parse_arxiv_atom(sample, 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://arxiv.org/abs/2612.00123v1");
        assert!(hits[0].snippet.contains("Alice Crypt"));
        assert!(hits[0].published_at.is_some());
    }
}
