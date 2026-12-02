use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum SearchCategory {
    #[default]
    Auto,
    General,
    News,
    Academic,
    Tech,
    Travel,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Day,
    Week,
    Month,
    #[default]
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum RerankMode {
    /// Pure Rust BM25F + proximity + recency + SimHash/MMR (<5 ms, 0 MB models)
    #[default]
    Fast,
    /// Hybrid BM25F + model2vec-rs static multilingual embeddings + semantic MMR (<15 ms)
    Balanced,
    /// Balanced + mmBERT/ModernBERT INT8 cross-encoder on top candidates (~80 ms)
    Precision,
    /// Automatically chooses highest available compiled/cached tier
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum FetchFormat {
    #[default]
    Markdown,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FetchStatus {
    Ok,
    Cached,
    NotModified,
    JsRequired,
    Blocked,
    RobotsDisallowed,
    SsrfBlocked,
    Timeout,
    TooLarge,
    UnsupportedContentType,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum SourceTrust {
    #[default]
    UntrustedWeb,
}

// ---------------------------------------------------------------------------
// web_search
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SearchRequest {
    /// One or more search queries executed in parallel and fused via RRF.
    pub queries: Vec<String>,
    /// Target vertical or "auto" to let the query router choose orthogonal providers.
    #[serde(default)]
    pub category: SearchCategory,
    /// Optional ISO 639-1 language code (e.g. "es", "en"). Auto-detected if omitted.
    #[serde(default)]
    pub lang: Option<String>,
    /// Maximum number of deduplicated results to return (default: 10).
    #[serde(default = "default_max_results")]
    pub max_results: usize,
    /// Recency filter for news/time-sensitive queries.
    #[serde(default)]
    pub freshness: Freshness,
    /// Restrict results to these domains (e.g. ["wikipedia.org", "docs.rs"]).
    #[serde(default)]
    pub allow_domains: Vec<String>,
    /// Exclude results from these domains.
    #[serde(default)]
    pub deny_domains: Vec<String>,
    /// Explicitly select provider names (overrides automatic router if non-empty).
    #[serde(default)]
    pub providers: Vec<String>,
}

fn default_max_results() -> usize {
    10
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SearchHit {
    pub url: String,
    pub canonical_url: String,
    pub domain: String,
    pub title: String,
    pub snippet: String,
    pub sources: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<DateTime<Utc>>,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProviderStat {
    pub provider: String,
    pub status: String,
    pub hits: usize,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SearchResponse {
    pub queries: Vec<String>,
    pub detected_lang: String,
    pub results: Vec<SearchHit>,
    pub provider_stats: Vec<ProviderStat>,
    pub latency_ms: u64,
    pub source_trust: SourceTrust,
}

// ---------------------------------------------------------------------------
// web_fetch
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FetchRequest {
    /// One or more HTTP(S) URLs to fetch and clean in parallel.
    pub urls: Vec<String>,
    /// Output format ("markdown" or "text").
    #[serde(default)]
    pub format: FetchFormat,
    /// Optional token budget per page (truncates cleanly, or reranks when `query` is set).
    #[serde(default)]
    pub max_tokens: Option<usize>,
    /// Optional focus query: chunks and reranks the page to return only relevant sections.
    #[serde(default)]
    pub query: Option<String>,
    /// Reranking tier used when `query` is set ("fast", "balanced", "precision", "auto").
    #[serde(default)]
    pub rerank: RerankMode,
    /// Optional CSS selector (e.g. "main", "article", "table") to extract a specific region.
    #[serde(default)]
    pub selector: Option<String>,
    /// Include discovered outgoing links for agent drill-down.
    #[serde(default)]
    pub extract_links: bool,
    /// Bypass local cache and revalidate against origin.
    #[serde(default)]
    pub force_refresh: bool,
    /// Skip robots.txt check ONLY for user-supplied explicit URLs (default: false; SSRF always enforced).
    #[serde(default)]
    pub ignore_robots: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExtractedLink {
    pub url: String,
    pub text: String,
    pub internal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FetchedPage {
    pub url: String,
    pub final_url: String,
    pub domain: String,
    pub status: FetchStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_type: Option<String>,
    pub extraction_quality: f64,
    pub content: String,
    pub token_count: usize,
    pub cached: bool,
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<ExtractedLink>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub source_trust: SourceTrust,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FetchResponse {
    pub pages: Vec<FetchedPage>,
    pub latency_ms: u64,
    pub source_trust: SourceTrust,
}

// ---------------------------------------------------------------------------
// web_research
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ResearchRequest {
    /// One or more queries (agents can supply decomposed sub-queries directly).
    pub queries: Vec<String>,
    #[serde(default)]
    pub category: SearchCategory,
    #[serde(default)]
    pub lang: Option<String>,
    #[serde(default)]
    pub freshness: Freshness,
    /// Total token budget across all returned context chunks (default: 4000).
    #[serde(default = "default_research_tokens")]
    pub max_tokens: usize,
    /// Maximum number of top search result pages to fetch and extract (default: 6).
    #[serde(default = "default_max_pages")]
    pub max_pages: usize,
    /// Reranking tier: "fast", "balanced", "precision", or "auto".
    #[serde(default)]
    pub rerank: RerankMode,
    /// Optional LLM synthesis (OFF by default — AI-first!).
    #[serde(default)]
    pub include_answer: bool,
    #[serde(default)]
    pub allow_domains: Vec<String>,
    #[serde(default)]
    pub deny_domains: Vec<String>,
    #[serde(default)]
    pub providers: Vec<String>,
}

fn default_research_tokens() -> usize {
    4_000
}

fn default_max_pages() -> usize {
    6
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ContextChunk {
    pub citation_id: usize,
    pub url: String,
    pub domain: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<DateTime<Utc>>,
    /// Structural breadcrumb + clean chunk text ready for LLM grounding.
    pub content: String,
    pub score: f64,
    pub token_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SkippedUrl {
    pub url: String,
    pub status: FetchStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
pub struct ResearchTimings {
    pub search_ms: u64,
    pub fetch_ms: u64,
    pub rerank_ms: u64,
    pub synthesize_ms: u64,
    pub total_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ResearchResponse {
    pub queries: Vec<String>,
    pub detected_lang: String,
    pub rerank_used: String,
    pub total_tokens: usize,
    pub chunks: Vec<ContextChunk>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_urls: Vec<SkippedUrl>,
    pub provider_stats: Vec<ProviderStat>,
    pub timings_ms: ResearchTimings,
    pub source_trust: SourceTrust,
}

// ---------------------------------------------------------------------------
// web_map
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MapRequest {
    /// Target domain or base URL (e.g. "docs.rs" or "https://example.com").
    pub domain: String,
    /// Optional substring/path filter.
    #[serde(default)]
    pub filter: Option<String>,
    /// Maximum URLs to return (default: 50).
    #[serde(default = "default_map_limit")]
    pub limit: usize,
    /// Also query Common Crawl CDX API if sitemaps/llms.txt are sparse.
    #[serde(default)]
    pub include_common_crawl: bool,
}

fn default_map_limit() -> usize {
    50
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MappedUrl {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lastmod: Option<String>,
    pub discovered_via: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MapResponse {
    pub domain: String,
    pub urls: Vec<MappedUrl>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub llms_txt_preview: Option<String>,
    pub latency_ms: u64,
    pub source_trust: SourceTrust,
}
