use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::clean_query;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::stream::{self, StreamExt};
use pirgano_core::Result;
use pirgano_core::config::RssProviderConfig;
use pirgano_fetch::CacheStore;
use pirgano_fetch::extract::parse_date_flexible;
use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::Client;
use serde::{Deserialize, Serialize};

pub struct RssProvider {
    client: Client,
    cfg: RssProviderConfig,
    cache: CacheStore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FeedEntry {
    url: String,
    title: String,
    summary: String,
    published_at: Option<DateTime<Utc>>,
}

impl RssProvider {
    pub fn new(client: Client, cfg: RssProviderConfig, cache: CacheStore) -> Self {
        Self { client, cfg, cache }
    }

    async fn load_feed(&self, feed_url: &str) -> Vec<FeedEntry> {
        let key = format!("rss:{feed_url}");
        if let Some(cached) = self.cache.get_kv(&key).await {
            if let Ok(entries) = serde_json::from_str::<Vec<FeedEntry>>(&cached) {
                return entries;
            }
        }

        let fut = async {
            let resp = self.client.get(feed_url).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            resp.text().await.ok()
        };
        let Some(xml) = tokio::time::timeout(std::time::Duration::from_millis(1_200), fut)
            .await
            .ok()
            .flatten()
        else {
            return Vec::new();
        };

        let entries = parse_feed_xml(&xml);
        if let Ok(json) = serde_json::to_string(&entries) {
            self.cache
                .put_kv(&key, &json, self.cfg.cache_ttl_secs)
                .await;
        }
        entries
    }
}

#[async_trait]
impl SearchProvider for RssProvider {
    fn name(&self) -> &'static str {
        "rss"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        if self.cfg.feeds.is_empty() {
            return Ok(Vec::new());
        }

        let selected_feeds = select_feeds(&self.cfg.feeds, &q.lang, q.category);
        let all_entries: Vec<FeedEntry> = stream::iter(selected_feeds)
            .map(|url| async move { self.load_feed(&url).await })
            .buffer_unordered(32)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .flatten()
            .collect();

        let cleaned = clean_query(&q.query);
        let terms: Vec<String> = fold_str(&cleaned)
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 3)
            .map(String::from)
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }

        // Strict multi-term threshold so unrelated RSS articles never pollute niche queries.
        let min_matches = if terms.len() >= 3 { 2 } else { 1 };

        let mut scored: Vec<(usize, FeedEntry)> = all_entries
            .into_iter()
            .filter_map(|entry| {
                let title_words: std::collections::HashSet<String> = fold_str(&entry.title)
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| w.len() >= 3)
                    .map(String::from)
                    .collect();
                let body_words: std::collections::HashSet<String> = fold_str(&entry.summary)
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| w.len() >= 3)
                    .map(String::from)
                    .collect();

                let mut matched = 0usize;
                let mut weighted = 0usize;
                for t in &terms {
                    let in_title = title_words.contains(t);
                    let in_body = body_words.contains(t);
                    if in_title || in_body {
                        matched += 1;
                        weighted += if in_title { 3 } else { 1 };
                    }
                }
                if matched >= min_matches {
                    Some((weighted * 10 + matched, entry))
                } else {
                    None
                }
            })
            .collect();

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.published_at.cmp(&a.1.published_at))
        });

        Ok(scored
            .into_iter()
            .take(q.limit)
            .map(|(_, e)| RawHit {
                url: e.url,
                title: e.title,
                snippet: e.summary.chars().take(400).collect(),
                published_at: e.published_at,
                social: None,
                place: None,
            })
            .collect())
    }
}

fn select_feeds(
    feeds: &[String],
    lang: &str,
    category: pirgano_core::SearchCategory,
) -> Vec<String> {
    let is_es = lang.eq_ignore_ascii_case("es");
    let is_tech = matches!(category, pirgano_core::SearchCategory::Tech);
    let mut picked: Vec<String> = feeds
        .iter()
        .filter(|u| {
            let ul = u.to_ascii_lowercase();
            let feed_is_es = ul.contains("elpais.com")
                || ul.contains("eldiario.es")
                || ul.contains("rtve.es")
                || ul.contains("es.euronews.com")
                || ul.contains("bbc.co.uk/mundo")
                || ul.contains("rss-sp-all")
                || ul.contains("agenciasinc.es")
                || ul.contains("xataka.com");
            let feed_is_tech_sec = ul.contains("arstechnica")
                || ul.contains("mit.edu")
                || ul.contains("huggingface.co")
                || ul.contains("sciencedaily")
                || ul.contains("nature.com")
                || ul.contains("schneier.com")
                || ul.contains("thehackersnews")
                || ul.contains("bleepingcomputer")
                || ul.contains("krebsonsecurity")
                || ul.contains("cisa.gov")
                || ul.contains("lobste.rs")
                || ul.contains("technology")
                || ul.contains("xataka.com");
            if is_tech {
                feed_is_tech_sec
            } else if is_es {
                // Spanish queries: Spanish press + tech/sec + global feeds
                true
            } else {
                // Non-Spanish queries: skip ES-only general news portals to keep cold fetch fast
                !feed_is_es
            }
        })
        .cloned()
        .collect();
    if picked.is_empty() {
        picked = feeds.to_vec();
    }
    picked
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

fn parse_feed_xml(xml: &str) -> Vec<FeedEntry> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut out = Vec::new();
    let mut in_entry = false;
    let mut current_tag = String::new();
    let mut title = String::new();
    let mut link = String::new();
    let mut summary = String::new();
    let mut date = String::new();

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if name == "item" || name == "entry" {
                    in_entry = true;
                    title.clear();
                    link.clear();
                    summary.clear();
                    date.clear();
                } else if in_entry && name == "link" {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"href" {
                            if let Ok(v) = attr.unescape_value() {
                                link = v.into_owned();
                            }
                        }
                    }
                }
                current_tag = name;
            }
            Ok(Event::Empty(e)) => {
                if in_entry {
                    let name =
                        String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                    if name == "link" {
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"href" {
                                if let Ok(v) = attr.unescape_value() {
                                    link = v.into_owned();
                                }
                            }
                        }
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if in_entry {
                    let txt = e
                        .unescape()
                        .map(|s| s.trim().to_string())
                        .unwrap_or_default();
                    assign_field(
                        &current_tag,
                        txt,
                        &mut title,
                        &mut link,
                        &mut summary,
                        &mut date,
                    );
                }
            }
            Ok(Event::CData(e)) => {
                if in_entry {
                    let txt = String::from_utf8_lossy(e.as_ref()).trim().to_string();
                    assign_field(
                        &current_tag,
                        txt,
                        &mut title,
                        &mut link,
                        &mut summary,
                        &mut date,
                    );
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if (name == "item" || name == "entry") && in_entry {
                    if link.starts_with("http") && !title.is_empty() {
                        out.push(FeedEntry {
                            url: link.clone(),
                            title: title.clone(),
                            summary: summary.clone(),
                            published_at: parse_date_flexible(&date),
                        });
                    }
                    in_entry = false;
                }
                current_tag.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
        if out.len() >= 100 {
            break;
        }
    }
    out
}

fn assign_field(
    tag: &str,
    txt: String,
    title: &mut String,
    link: &mut String,
    summary: &mut String,
    date: &mut String,
) {
    match tag {
        "title" if title.is_empty() => *title = txt,
        "link" if link.is_empty() => *link = txt,
        "description" | "summary" | "content" if summary.is_empty() => *summary = txt,
        "pubdate" | "published" | "updated" | "date" if date.is_empty() => *date = txt,
        _ => {}
    }
}
