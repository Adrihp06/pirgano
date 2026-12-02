pub mod gdelt;
pub mod github;
pub mod hackernews;
pub mod marginalia;
pub mod mosaic;
pub mod openalex;
pub mod osm;
pub mod rss;
pub mod wikinews;
pub mod wikipedia;
pub mod wikivoyage;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use krill_core::{Freshness, Result};

#[derive(Debug, Clone)]
pub struct ProviderQuery {
    pub query: String,
    pub lang: String,
    pub freshness: Freshness,
    pub limit: usize,
}

#[derive(Debug, Clone)]
pub struct RawHit {
    pub url: String,
    pub title: String,
    pub snippet: String,
    pub published_at: Option<DateTime<Utc>>,
}

#[async_trait]
pub trait SearchProvider: Send + Sync {
    fn name(&self) -> &'static str;
    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>>;
}
