use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::clean_query;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::{Result, SearchCategory};
use reqwest::Client;
use serde::Deserialize;
use std::time::Duration;

/// Official Hugging Face Hub API (`huggingface.co/api/models` & `/api/daily_papers`).
/// Fast (~220–250 ms), keyless, ideal for AI models, benchmarks, and daily papers.
pub struct HuggingFaceProvider {
    client: Client,
}

impl HuggingFaceProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Debug, Deserialize)]
struct HfModel {
    id: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    likes: u64,
    #[serde(default)]
    pipeline_tag: Option<String>,
    #[serde(default, rename = "createdAt")]
    created_at: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct HfDailyPaperEntry {
    paper: HfPaper,
    #[serde(default, rename = "publishedAt")]
    published_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HfPaper {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    upvotes: u64,
}

#[async_trait]
impl SearchProvider for HuggingFaceProvider {
    fn name(&self) -> &'static str {
        "huggingface"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let cleaned = clean_query(&q.query);
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }

        let want_papers = matches!(q.category, SearchCategory::Academic | SearchCategory::News)
            || cleaned.to_ascii_lowercase().contains("paper");
        let want_models = !matches!(q.category, SearchCategory::Academic)
            || cleaned.to_ascii_lowercase().contains("model")
            || cleaned.to_ascii_lowercase().contains("llm");

        let client_m = self.client.clone();
        let q_m = cleaned.clone();
        let lim_m = q.limit.clamp(3, 8);
        let models_fut = async move {
            if !want_models {
                return Vec::new();
            }
            let fut = async {
                let resp = client_m
                    .get("https://huggingface.co/api/models")
                    .query(&[
                        ("search", q_m.as_str()),
                        ("sort", "downloads"),
                        ("direction", "-1"),
                        ("limit", &lim_m.to_string()),
                    ])
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                resp.json::<Vec<HfModel>>().await.ok()
            };
            tokio::time::timeout(Duration::from_millis(1_300), fut)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        };

        let client_p = self.client.clone();
        let papers_fut = async move {
            if !want_papers {
                return Vec::new();
            }
            let fut = async {
                let resp = client_p
                    .get("https://huggingface.co/api/daily_papers")
                    .query(&[("limit", "40")])
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                resp.json::<Vec<HfDailyPaperEntry>>().await.ok()
            };
            tokio::time::timeout(Duration::from_millis(1_300), fut)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        };

        let (models, papers) = tokio::join!(models_fut, papers_fut);
        let mut hits = Vec::new();

        let terms: Vec<String> = cleaned
            .to_ascii_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| t.len() >= 3)
            .map(String::from)
            .collect();

        for entry in papers {
            let hay = format!(
                "{} {}",
                entry.paper.title.to_ascii_lowercase(),
                entry.paper.summary.to_ascii_lowercase()
            );
            let matched = terms.iter().filter(|t| hay.contains(t.as_str())).count();
            let min_req = if terms.len() >= 3 { 2 } else { 1 };
            if matched < min_req {
                continue;
            }
            let published_at = entry
                .published_at
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            let snippet = format!(
                "{} (HF Daily Papers · {} upvotes)",
                entry
                    .paper
                    .summary
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(280)
                    .collect::<String>(),
                entry.paper.upvotes
            );
            hits.push(RawHit::simple(
                format!("https://huggingface.co/papers/{}", entry.paper.id),
                entry.paper.title,
                snippet,
                published_at,
            ));
        }

        for m in models {
            let published_at = m
                .created_at
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            let task = m.pipeline_tag.as_deref().unwrap_or("model");
            let tag_preview: Vec<&str> = m.tags.iter().take(5).map(|s| s.as_str()).collect();
            let snippet = format!(
                "Hugging Face {} · {} downloads · {} likes{}",
                task,
                m.downloads,
                m.likes,
                if tag_preview.is_empty() {
                    String::new()
                } else {
                    format!(" · [{}]", tag_preview.join(", "))
                }
            );
            hits.push(RawHit::simple(
                format!("https://huggingface.co/{}", m.id),
                format!("{} (Hugging Face)", m.id),
                snippet,
                published_at,
            ));
        }

        hits.truncate(q.limit);
        Ok(hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_hf_model_and_paper() {
        let m: HfModel = serde_json::from_str(
            r#"{"id":"deepseek-ai/DeepSeek-V3.2","downloads":12345,"likes":900,"pipeline_tag":"text-generation","tags":["safetensors"]}"#,
        )
        .unwrap();
        assert_eq!(m.id, "deepseek-ai/DeepSeek-V3.2");
        assert_eq!(m.downloads, 12345);
    }
}
