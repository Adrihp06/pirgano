pub mod archive_org;
pub mod arxiv;
#[cfg(feature = "bing-images")]
pub(crate) mod bing_images;
pub mod bluesky;
pub(crate) mod budget;
pub mod crossref;
pub mod devto;
pub mod discourse;
pub mod domain_probe;
#[cfg(feature = "web-engines")]
pub(crate) mod domain_search;
pub mod gdelt;
pub mod gemini_search;
pub mod github;
pub mod hackernews;
pub mod heritage;
pub mod hotpepper;
pub mod http_plugin;
pub mod huggingface;
pub mod ietf;
pub mod japan_search;
pub mod lemmy;
pub mod literature;
pub mod lobsters;
pub mod marginalia;
pub mod mastodon;
pub mod mdn;
pub(crate) mod medlineplus;
pub mod official_docs;
pub mod openalex;
pub mod openlibrary;
pub mod osm;
pub mod osv;
pub mod ourrs;
pub mod packages;
#[cfg(any(feature = "web-engines", feature = "bing-images"))]
pub(crate) mod poison;
pub(crate) mod releases;
pub mod rss;
#[cfg(feature = "web-engines")]
pub(crate) mod social;
pub mod stackexchange;
#[cfg(feature = "web-engines")]
pub mod web_engines;
pub mod wikidata;
pub mod wikinews;
pub mod wikipedia;
pub mod wikivoyage;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pirgano_core::{Freshness, GeoNear, PlaceMetadata, Result, SearchCategory};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct ProviderQuery {
    pub query: String,
    pub lang: String,
    /// True when the caller explicitly passed `lang`; false when auto-detected.
    pub lang_explicit: bool,
    pub freshness: Freshness,
    pub category: SearchCategory,
    pub near: Option<GeoNear>,
    pub limit: usize,
    /// When the caller stops waiting for this provider. Providers that may wait (web engines
    /// pacing) use it to bound the wait, and providers made of independent sources (heritage,
    /// wikidata) return what they have by then; `None` means no caller deadline.
    pub deadline: Option<Instant>,
}

/// Runs `fut` until `deadline` (if any); `T::default()` when the deadline passes first, so one
/// slow source never costs a provider its other results.
pub async fn until_deadline<T: Default>(
    deadline: Option<Instant>,
    fut: impl std::future::Future<Output = T>,
) -> T {
    match deadline {
        Some(d) => tokio::time::timeout_at(d.into(), fut)
            .await
            .unwrap_or_default(),
        None => fut.await,
    }
}

/// Hits plus, for aggregating providers, the underlying engines that answered.
#[derive(Debug, Clone, Default)]
pub struct ProviderAnswer {
    pub hits: Vec<RawHit>,
    pub served_by: Vec<&'static str>,
    /// Aggregating providers: each underlying engine's own ranked list. When not empty, fusion
    /// ranks every list as a separate source (`<provider>:<engine>`) instead of `hits`, so two
    /// engines agreeing on a URL boost it in RRF.
    pub ranked_lists: Vec<(&'static str, Vec<RawHit>)>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RawHit {
    pub url: String,
    pub title: String,
    pub snippet: String,
    pub published_at: Option<DateTime<Utc>>,
    pub place: Option<PlaceMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub social: Option<Box<pirgano_core::SocialSource>>,
}

impl RawHit {
    pub fn simple(
        url: String,
        title: String,
        snippet: String,
        published_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            url,
            title,
            snippet,
            published_at,
            social: None,
            place: None,
        }
    }
}

/// Strip OURRS-style search operators (`"`, leading `+`/`-`, `title:`, `host:`) for
/// providers that expect plain entity/text strings (e.g. OSM Photon, MediaWiki).
pub fn strip_search_operators(raw: &str) -> String {
    raw.split_whitespace()
        .filter(|tok| !tok.starts_with('-'))
        .filter_map(|tok| {
            let t = tok.trim_matches('"').trim_start_matches('+');
            if let Some((_, val)) = t.split_once(':') {
                let prefix = t.split(':').next().unwrap_or("");
                if matches!(prefix.to_ascii_lowercase().as_str(), "title" | "host") {
                    let v = val.trim_matches('"');
                    return (!v.is_empty()).then(|| v.to_string());
                }
            }
            (!t.is_empty()).then(|| t.to_string())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Request-scoped context for providers that can share one discovery query.
#[derive(Default)]
pub struct ProviderGroup {
    #[cfg(feature = "web-engines")]
    pub(crate) social: social::Batch,
    #[cfg(feature = "web-engines")]
    pub(crate) scope: domain_search::Scope,
}

#[async_trait]
pub trait SearchProvider: Send + Sync {
    fn name(&self) -> &'static str;
    /// Optional queue outside the interactive provider budget. No network I/O.
    async fn pace_places_batch(&self, _town_wait: std::time::Duration) {}
    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>>;

    async fn search_grouped(
        &self,
        q: &ProviderQuery,
        _group: &ProviderGroup,
    ) -> Result<ProviderAnswer> {
        self.search_report(q).await
    }

    /// A pool can spend its remaining attempts when an index has no usable links.
    #[cfg(feature = "web-engines")]
    async fn search_filtered(
        &self,
        q: &ProviderQuery,
        _excluded: &[String],
        _accept: &(dyn for<'hit> Fn(&'hit RawHit) -> bool + Sync),
    ) -> Result<ProviderAnswer> {
        self.search_report(q).await
    }

    /// Like [`search`](Self::search), also reporting which underlying engines served the call.
    async fn search_report(&self, q: &ProviderQuery) -> Result<ProviderAnswer> {
        Ok(ProviderAnswer {
            hits: self.search(q).await?,
            ..ProviderAnswer::default()
        })
    }
}
