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
    Places,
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
    /// Use the configured default. If that is also auto, use the highest available local tier.
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum FetchFormat {
    #[default]
    Markdown,
    Text,
}

/// Deterministic output format for `web_search` and `web_research` (0 EUR, zero LLM calls).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputFormat {
    /// Standard structured JSON response (default).
    #[default]
    Json,
    /// Populates `formatted` with token-efficient compact Markdown citations.
    CompactMarkdown,
    /// Populates `formatted` with `<sources><source id="1" ...>...</source></sources>` XML citations.
    XmlCitations,
}

/// Controls payload verbosity to save context tokens (`minimal` drops `provider_stats` & `agent_hints`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputVerbosity {
    Minimal,
    #[default]
    Standard,
    Full,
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
    Skipped,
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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct GeoNear {
    /// Latitude in decimal degrees (-90..=90)
    pub lat: f64,
    /// Longitude in decimal degrees (-180..=180)
    pub lon: f64,
    /// Search radius in kilometers (default: 10.0 km, clamped to 0.1..=100.0 km)
    #[serde(default = "default_radius_km")]
    pub radius_km: f64,
}

fn default_radius_km() -> f64 {
    10.0
}

impl GeoNear {
    pub fn clamped_radius_km(&self) -> f64 {
        if self.radius_km.is_finite() {
            self.radius_km.clamp(0.1, 100.0)
        } else {
            10.0
        }
    }

    /// Great-circle Haversine distance in kilometers from `(self.lat, self.lon)` to `(lat, lon)`.
    pub fn distance_km(&self, lat: f64, lon: f64) -> f64 {
        const EARTH_RADIUS_KM: f64 = 6_371.0088;
        let d_lat = (lat - self.lat).to_radians();
        let d_lon = (lon - self.lon).to_radians();
        let a = (d_lat / 2.0).sin().powi(2)
            + self.lat.to_radians().cos() * lat.to_radians().cos() * (d_lon / 2.0).sin().powi(2);
        let c = 2.0 * a.sqrt().atan2((1.0 - a).max(0.0).sqrt());
        EARTH_RADIUS_KM * c
    }

    pub fn contains(&self, lat: f64, lon: f64) -> bool {
        self.distance_km(lat, lon) <= self.clamped_radius_km()
    }
}

/// Structured place facts extracted directly from OpenStreetMap, Wikidata, or OURRS Places.
/// Allows downstream pipelines to persist verified websites, opening hours, phones, and IDs
/// without brittle snippet regexes.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PlaceMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opening_hours: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wikidata: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wikipedia: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub osm_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance_km: Option<f64>,
    /// Verified public image URLs (e.g. Wikimedia Commons P18, Travel Ruter CDN, HotPepper).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

impl PlaceMetadata {
    pub fn is_empty(&self) -> bool {
        self.website.is_none()
            && self.opening_hours.is_none()
            && self.phone.is_none()
            && self.address.is_none()
            && self.wikidata.is_none()
            && self.wikipedia.is_none()
            && self.osm_url.is_none()
            && self.lat.is_none()
            && self.images.is_empty()
    }

    pub fn merge_from(&mut self, other: &PlaceMetadata) {
        // Canonical URLs can be shared by multiple branches. Never combine
        // contact data across conflicting identifiers or clearly distant POIs.
        let conflict =
            |a: &Option<String>, b: &Option<String>| matches!((a,b),(Some(a),Some(b)) if a!=b);
        let distant = match (self.lat, self.lon, other.lat, other.lon) {
            (Some(lat), Some(lon), Some(y), Some(x)) => !(GeoNear {
                lat,
                lon,
                radius_km: 0.3,
            })
            .contains(y, x),
            _ => false,
        };
        if conflict(&self.wikidata, &other.wikidata)
            || conflict(&self.osm_url, &other.osm_url)
            || distant
        {
            if other
                .distance_km
                .is_some_and(|d| d < self.distance_km.unwrap_or(f64::INFINITY))
            {
                *self = other.clone();
            }
            return;
        }
        if self.website.is_none() {
            self.website = other.website.clone();
        }
        if self.opening_hours.is_none() {
            self.opening_hours = other.opening_hours.clone();
        }
        if self.phone.is_none() {
            self.phone = other.phone.clone();
        }
        if self.address.is_none() {
            self.address = other.address.clone();
        }
        if self.wikidata.is_none() {
            self.wikidata = other.wikidata.clone();
        }
        if self.wikipedia.is_none() {
            self.wikipedia = other.wikipedia.clone();
        }
        if self.osm_url.is_none() {
            self.osm_url = other.osm_url.clone();
        }
        if self.lat.is_none() {
            self.lat = other.lat;
            self.lon = other.lon;
            self.distance_km = other.distance_km;
        }
        for img in &other.images {
            if !self.images.contains(img) && self.images.len() < 8 {
                self.images.push(img.clone());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// web_search
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SearchRequest {
    /// Optional provider collection budget in milliseconds. Page reading is separate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_budget_ms: Option<u64>,
    /// One or more short, focused search queries executed in parallel and fused via RRF.
    /// Agent tips: send 1-2 concise queries (`["<Name> <Town>"]` for places) in the NATIVE LOCAL
    /// LANGUAGE of the country/region where the place is located (e.g. French in France
    /// `"Château de Chambord"`/`"Église Saint-Sulpice Paris"`, Italian in Italy, German in
    /// Germany/Austria, Portuguese in Portugal, Japanese in Japan, Catalan/Galician/Basque/Spanish
    /// in Spain — local Wikipedia editions and heritage registries have far higher coverage than
    /// translated names). Avoid redundant country suffixes or mixed Latin+CJK scripts. OURRS
    /// native syntax (`"exact phrase"`, `+required`, `-excluded`, `title:value`, `host:domain.tld`)
    /// is preserved for OURRS and automatically stripped for OSM/Wikipedia. Never invent unknown `field:` prefixes.
    pub queries: Vec<String>,
    /// Target vertical (strongly recommended over "auto"): "places" (POIs/venues/monuments via
    /// OURRS + OSM Photon/±60m bbox + Wikidata Geo-SPARQL + Wikipedia geosearch + Japan Search +
    /// optional HotPepper; excludes forums/social/academic), "travel" (guides + Travel/Outdoors SE
    /// + Lemmy + Bluesky + Discourse), "tech" (GitHub + HN + SO + Discourse + DEV.to + MDN + Lemmy),
    /// "academic" (OpenAlex + Archive.org + Wikipedia), "news" (RSS + GDELT + Bluesky + HN),
    /// "general", "all", or "auto".
    #[serde(default)]
    pub category: SearchCategory,
    /// Optional ISO 639-1 language code (e.g. "es", "en", "it", "ca", "ja"). Recommended to OMIT
    /// on `places` queries so script-first auto-detection picks the right local Wikipedia/Wikidata.
    #[serde(default)]
    pub lang: Option<String>,
    /// Maximum number of deduplicated results to return (default: 10).
    #[serde(default = "default_max_results")]
    pub max_results: usize,
    /// Recency filter for news/time-sensitive queries ("day", "week", "month", "any").
    #[serde(default)]
    pub freshness: Freshness,
    /// Restrict results to these domains (e.g. ["wikipedia.org", "docs.rs"]).
    #[serde(default)]
    pub allow_domains: Vec<String>,
    /// Exclude results from these domains.
    #[serde(default)]
    pub deny_domains: Vec<String>,
    /// Explicitly select provider names (e.g. ["osm", "wikipedia"], ["github", "hackernews"], ["openalex"]).
    /// Overrides automatic router when non-empty. Experimental providers people, pages and discussions require one allow_domains entry and enabled web engines.
    #[serde(default)]
    pub providers: Vec<String>,
    /// Explicitly exclude provider names (e.g. ["openalex", "rss"] for local place enrichment).
    #[serde(default)]
    pub exclude_providers: Vec<String>,
    /// Optional geographic anchor `{lat, lon, radius_km}`. Biases and filters OSM Photon,
    /// invokes Wikipedia `geosearch` and Wikidata Geo-SPARQL around these coordinates, so
    /// distant homonyms in other cities/countries are rejected automatically.
    #[serde(default)]
    pub near: Option<GeoNear>,
    /// Optional town or municipality of the place (`places` only), e.g. `"Rezzo"`. When given,
    /// it counts as a locality match and is added to web engine queries that lack it, and the
    /// reverse geocoding lookup at `near` is skipped (faster). Omit it to let Pirgano look the
    /// town up from `near`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locality: Option<String>,
    /// Optional venue type for places, e.g. restaurant, cafe, park, church or food.restaurant.
    /// Used for ranking and web retries. Unknown types have no effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_type: Option<String>,
    /// Opt in to queueing repeated places searches for the first available web engine.
    /// Skipped when a caller time budget or explicit providers are supplied.
    #[serde(default)]
    pub batch: bool,
    /// Optional 1-call Search+Fetch fusion (`0..=5`, default `0`). When `> 0`, fetches and cleans
    /// the top `fetch_top` non-OSM hits with `entity_match >= 0.55` in parallel and returns them
    /// in `fetched_pages` (with Markdown, candidate `images`, and `opening_hours_hints`).
    #[serde(default)]
    pub fetch_top: usize,
    /// When `fetch_top > 0`, also follow 1-hop internal place subpages (hours/visit/access/about)
    /// to extract opening hours and descriptions buried off the homepage.
    #[serde(default)]
    pub follow_place_links: bool,
    /// When `fetch_top > 0`, follow up to `1..=3` top query-relevant outgoing hyperlinks (1-hop,
    /// including Wikipedia external links & sibling language articles) from each fetched page.
    #[serde(default)]
    pub follow_links: usize,
    /// Optional domain diversity cap (e.g. `1` or `2`): limits how many results can come from the
    /// same domain so one source never monopolizes the top list.
    #[serde(default)]
    pub max_per_domain: Option<usize>,
    /// Optional minimum `entity_match` confidence threshold (`0.0..=1.0`, e.g. `0.60`) to drop weak hits.
    #[serde(default)]
    pub min_entity_match: Option<f32>,
    /// When `true`, filters out hits without a known `published_at` date (ideal for strict news pipelines).
    #[serde(default)]
    pub require_dated: bool,
    /// Deterministic response formatting (`json` | `compact_markdown` | `xml_citations`).
    /// When non-JSON, populates `formatted` for direct token-efficient LLM consumption.
    #[serde(default)]
    pub output_format: OutputFormat,
    /// Payload verbosity (`minimal` | `standard` | `full`). `minimal` omits `provider_stats`
    /// and `agent_hints` and shortens snippets to minimize context tokens.
    #[serde(default)]
    pub verbosity: OutputVerbosity,
}

fn default_max_results() -> usize {
    10
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SocialAccess {
    Direct,
    Indexed,
    Local,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SocialSource {
    /// Platform of publication. Cite the result URL on this platform.
    pub site: String,
    /// Public byline or account supplied by the page, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Where the displayed metadata came from. Discovery engines remain in sources.
    pub origin: String,
    pub access: SocialAccess,
    pub verified_at: Option<DateTime<Utc>>,
    pub stale: bool,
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
    /// Entity match confidence in `0.0..=1.0` measuring how well title/snippet/URL (and geo
    /// proximity when `near` is set) match the distinctive terms of the query.
    #[serde(default)]
    pub entity_match: f32,
    /// Structured place facts (website, opening_hours, phone, address, wikidata, wikipedia,
    /// coordinates, distance_km) when provided by OSM, Wikidata, or OURRS Places.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<PlaceMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub social: Option<Box<SocialSource>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProviderStat {
    pub provider: String,
    pub status: String,
    pub hits: usize,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Underlying engines that answered, for aggregating providers (`web_engines` in rotate
    /// mode). Empty, and omitted from JSON, for every other provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub served_by: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SearchResponse {
    pub queries: Vec<String>,
    pub detected_lang: String,
    pub results: Vec<SearchHit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provider_stats: Vec<ProviderStat>,
    /// Actionable AI-first hints (e.g. degraded providers, retry suggestions, entity tips).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_hints: Vec<String>,
    /// Clean fetched pages populated when `fetch_top > 0` in the request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fetched_pages: Vec<FetchedPage>,
    /// Pre-formatted deterministic output when `output_format` is `compact_markdown` or `xml_citations`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formatted: Option<String>,
    pub latency_ms: u64,
    pub source_trust: SourceTrust,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProviderCapability {
    pub name: String,
    pub specialty: String,
    pub health: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CapabilitiesResponse {
    pub version: String,
    pub categories: Vec<String>,
    pub rerank_modes: Vec<String>,
    pub providers: Vec<ProviderCapability>,
    pub agent_guidance: String,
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
    /// Extract clean candidate page images (`og:image`, `twitter:image`, JSON-LD, `<img>`/`srcset`)
    /// while filtering icons, logos, SVGs, and base64 blobs (default: true).
    #[serde(default = "default_true_flag")]
    pub extract_images: bool,
    /// Place-site 1-hop crawl: score internal links for opening hours / visit / access / contact
    /// pages (`horarios`, `hours`, `visit`, `orari`, `営業時間`, `アクセス`, etc.) and fetch up to
    /// 3 key subpages in parallel, merging text, `opening_hours_hints`, and candidate `images`.
    #[serde(default)]
    pub follow_place_links: bool,
    /// Smart 1-hop query-guided hyperlink navigation (`0..=5`, default `0`). Scores clean outgoing
    /// links (HTML `<a href>` + Wikipedia `extlinks` & sibling language articles) against `query`,
    /// anchor text, and primary-source signals, fetches top links in parallel (robots & SSRF safe),
    /// and merges their content, `images`, and `opening_hours_hints`.
    #[serde(default)]
    pub follow_links: usize,
    /// When `follow_links > 0`, also follow high-signal external-domain hyperlinks (e.g. from
    /// guides, directories, or Wikipedia external links; social/ad/login URLs are always excluded).
    /// Automatically enabled on Wikipedia & Wikimedia Commons pages when `follow_links > 0`.
    #[serde(default)]
    pub follow_external_links: bool,
    /// Allow automatic fallback to optional Playwright renderer (`PIRGANO_PLAYWRIGHT_URL`) ONLY when
    /// static HTTP extraction returns an empty JS/SPA shell (default: true).
    #[serde(default = "default_true_flag")]
    pub js_fallback: bool,
    /// Bypass local cache and revalidate against origin.
    #[serde(default)]
    pub force_refresh: bool,
    /// Skip robots.txt check ONLY for user-supplied explicit URLs (default: false; SSRF always enforced).
    #[serde(default)]
    pub ignore_robots: bool,
    /// Optional deterministic Schema.org / JSON-LD extraction filter (0 EUR, zero LLM calls).
    /// Pass type names such as `["Restaurant", "LocalBusiness", "Article", "Event", "Product"]`,
    /// or `["*"]` to return all JSON-LD objects embedded in the page inside `structured_data`.
    #[serde(default)]
    pub extract_schema: Vec<String>,
}

fn default_true_flag() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExtractedLink {
    pub url: String,
    pub text: String,
    pub internal: bool,
}

/// Candidate image extracted cleanly from a fetched page (`og:image`, `twitter:image`, JSON-LD,
/// or high-signal `<img>`/`srcset`), with relative URLs resolved and icons/pixels filtered out.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PageImage {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    /// Origin tag: `"og_image"`, `"twitter_image"`, `"jsonld"`, `"wikipedia"`, or `"img"`.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// Identifies a publisher's contribution to a multi-page response. Byte
/// offsets are zero-based, end-exclusive, and refer to returned UTF-8 content.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ContentSource {
    pub url: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub sha256: String,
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
    /// Candidate photos/images extracted from the page (OG, Twitter, JSON-LD, main images).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<PageImage>,
    /// Opening hours extracted from JSON-LD (`openingHours` / `openingHoursSpecification`) or
    /// multilingual text patterns across the homepage and any followed place subpages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opening_hours_hints: Vec<String>,
    /// Additional URLs read through link or place expansion.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subpages_fetched: Vec<String>,
    /// Per-source attribution when linked passages were merged or reranked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content_sources: Vec<ContentSource>,
    /// Set only when a long page was ranked for a query. False means the opening excerpt is returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_matched: Option<bool>,
    /// Extraction engine used (`"http"`, `"wikipedia_api"`, `"playwright"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_engine: Option<String>,
    /// Deterministically extracted Schema.org / JSON-LD objects matching `extract_schema`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub structured_data: Vec<serde_json::Value>,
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
    /// One or more queries (agents can supply decomposed sub-queries directly). For `places`,
    /// write the place name and locality in the native local language of the country/region
    /// (e.g. French in France, Italian in Italy, German in Germany, Japanese in Japan) for
    /// maximum Wikipedia and local registry coverage, and omit `lang`.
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
    /// Page budget across explicit URLs, search hits and followed links (default 6,
    /// maximum 15). Zero allows only search snippets. Failed page reads count.
    #[serde(default = "default_max_pages")]
    pub max_pages: usize,
    /// Reranking tier: "fast", "balanced", "precision", or "auto".
    #[serde(default)]
    pub rerank: RerankMode,
    /// Optional LLM synthesis (OFF by default — AI-first!).
    #[serde(default)]
    pub include_answer: bool,
    /// Limit result pages and each fetch redirect to these hosts or subdomains.
    /// Search provider requests are controlled separately by `providers`.
    #[serde(default)]
    pub allow_domains: Vec<String>,
    /// Exclude hosts and their subdomains, taking priority over allow_domains.
    #[serde(default)]
    pub deny_domains: Vec<String>,
    #[serde(default)]
    pub providers: Vec<String>,
    /// Explicitly exclude provider names (e.g. ["openalex", "rss"]).
    #[serde(default)]
    pub exclude_providers: Vec<String>,
    /// Optional geographic anchor `{lat, lon, radius_km}` for place/local queries.
    #[serde(default)]
    pub near: Option<GeoNear>,
    /// Follow up to three relevant outgoing links one hop within max_pages.
    /// Zero (default) disables link expansion, including encyclopedia stubs.
    #[serde(default)]
    pub follow_links: usize,
    /// Optional domain diversity cap per source domain during search & packing (e.g. `1` or `2`).
    #[serde(default)]
    pub max_per_domain: Option<usize>,
    /// Optional minimum `entity_match` threshold (`0.0..=1.0`) for search candidates.
    #[serde(default)]
    pub min_entity_match: Option<f32>,
    /// When `true`, restricts research candidates to dated items (`published_at` present).
    #[serde(default)]
    pub require_dated: bool,
    /// Deterministic response formatting (`json` | `compact_markdown` | `xml_citations`).
    #[serde(default)]
    pub output_format: OutputFormat,
    /// Payload verbosity (`minimal` | `standard` | `full`). `minimal` omits `provider_stats`
    /// and `skipped_urls` to save context tokens.
    #[serde(default)]
    pub verbosity: OutputVerbosity,
}

fn default_research_tokens() -> usize {
    4_000
}

fn default_max_pages() -> usize {
    6
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResearchSource {
    /// Legacy chunks did not record their origin.
    #[default]
    Unknown,
    Page,
    SearchSnippet,
}

impl ResearchSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Page => "page",
            Self::SearchSnippet => "search_snippet",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ContextChunk {
    pub citation_id: usize,
    /// Final page URL or the result URL for an unread search snippet.
    pub url: String,
    #[serde(default)]
    pub source_kind: ResearchSource,
    /// Lowercase hex SHA-256 of exactly the returned UTF-8 content, including its breadcrumb.
    #[serde(default)]
    pub content_sha256: String,
    /// Discovery sources, where known. The cited URL identifies the publisher.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<String>,
    /// The final excerpt was shortened to fit the response budget.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provider_stats: Vec<ProviderStat>,
    /// Pre-formatted deterministic output when `output_format` is `compact_markdown` or `xml_citations`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formatted: Option<String>,
    pub timings_ms: ResearchTimings,
    pub source_trust: SourceTrust,
}

// ---------------------------------------------------------------------------
// web_map
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MapRequest {
    /// Search this site's link titles and URL paths by keyword, ranked by term coverage.
    #[serde(default)]
    pub query: Option<String>,
    /// Target domain or base URL (e.g. "docs.rs" or "https://example.com").
    pub domain: String,
    /// Read only this page's same-origin links. Match the query locally and skip other indexes.
    #[serde(default)]
    pub from_page: bool,
    /// Optional substring/path filter.
    #[serde(default)]
    pub filter: Option<String>,
    /// Maximum URLs to return, from 1 to 1000 (default 50).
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
    /// Final page that supplied the links when from_page was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_url: Option<String>,
    pub urls: Vec<MappedUrl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub llms_txt_preview: Option<String>,
    pub latency_ms: u64,
    pub source_trust: SourceTrust,
}

// ---------------------------------------------------------------------------
// web_images (image discovery with source-reported license metadata)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum MediaType {
    #[default]
    Image,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImageOrientation {
    Landscape,
    Portrait,
    Square,
    #[default]
    Unknown,
}

impl ImageOrientation {
    pub fn from_dimensions(width: Option<u32>, height: Option<u32>) -> Self {
        match (width, height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => {
                let ratio = w as f64 / h as f64;
                if ratio > 1.08 {
                    Self::Landscape
                } else if ratio < 0.92 {
                    Self::Portrait
                } else {
                    Self::Square
                }
            }
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ImageLicense {
    /// Short normalized code (e.g. "cc0", "cc-by", "cc-by-sa", "cc-by-nc", "public_domain").
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A recognized license label indicates commercial use. Verify the source before reuse.
    pub commercial_ok: bool,
    /// Credit the creator when true, including when license metadata is uncertain.
    pub attribution_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attribution_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ImageSearchRequest {
    /// Search query describing the desired image(s).
    pub query: String,
    /// Maximum number of deduplicated images to return (default: 10).
    #[serde(default = "default_max_results")]
    pub max_results: usize,
    /// Optional orientation filter ("landscape", "portrait", "square").
    #[serde(default)]
    pub orientation: Option<ImageOrientation>,
    /// Optional minimum width in pixels.
    #[serde(default)]
    pub min_width: Option<u32>,
    /// Optional minimum height in pixels.
    #[serde(default)]
    pub min_height: Option<u32>,
    /// Require a recognized commercial-use license. Excludes unknown, conflicting and NASA metadata.
    #[serde(default)]
    pub commercial_only: bool,
    /// Optional MIME filter (e.g. ["image/jpeg", "image/png", "image/webp"]).
    #[serde(default)]
    pub mime_types: Vec<String>,
    /// Optional explicit source list ("openverse", "wikimedia_commons", "nasa",
    /// "web_images", "bing", "yandex", "duckduckgo"). "web_images" is the opt-in pool of the
    /// Bing, Yandex and DuckDuckGo image engines; an engine name queries only that engine
    /// with no fallback. The add-on is off by default: enable it with `pirgano config enable
    /// web_images` or PIRGANO_ENABLE_WEB_IMAGES=1. Its hits link to third-party pages with
    /// unknown rights, are skipped with commercial_only, and each engine may refuse or
    /// answer with nothing or unrelated results depending on the network.
    #[serde(default)]
    pub sources: Vec<String>,
    /// Download and check each web image candidate's real format and dimensions (default
    /// true). False skips the download check for web image engines and returns their own
    /// data; decoy and block detection still run.
    #[serde(default = "default_verify")]
    pub verify: bool,
    /// Optional exact subject name that must appear in a web engine hit's title, alt or
    /// percent-decoded URL. Yandex drops hits without it; Bing and DuckDuckGo keep all hits,
    /// set `name_match`, and rank matching hits first.
    #[serde(default)]
    pub subject: Option<String>,
}

fn default_verify() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ImageHit {
    pub media_type: MediaType,
    /// Direct full-resolution image URL.
    pub url: String,
    /// Lightweight preview/thumbnail URL if provided by the source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    /// Detected or reported MIME type (e.g. "image/jpeg", "image/png", "image/webp").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aspect_ratio: Option<f64>,
    pub orientation: ImageOrientation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub byte_size: Option<u64>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_page_url: Option<String>,
    pub license: ImageLicense,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Web image engines only: whether the request's `subject` matched this hit's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_match: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ImageSearchResponse {
    pub query: String,
    pub total_returned: usize,
    pub images: Vec<ImageHit>,
    pub provider_stats: Vec<ProviderStat>,
    pub latency_ms: u64,
    pub source_trust: SourceTrust,
}

// ---------------------------------------------------------------------------
// Deterministic Output Control formatting helpers (0 EUR, zero LLM calls)
// ---------------------------------------------------------------------------

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub const DOMAIN_CITATION_HINT: &str = "Cite the original URL and credit the author when available. Search index snippets may be outdated.";

pub const SOCIAL_CITATION_HINT: &str = "Cite the original post URL, platform and author when available. Identify unverified index snippets as such.";

impl SocialSource {
    pub fn credit(&self) -> String {
        let platform = match self.site.as_str() {
            "youtube" => "YouTube",
            "tiktok" => "TikTok",
            "reddit" => "Reddit",
            "instagram" => "Instagram",
            other => other,
        };
        match &self.author {
            Some(author) => format!("{author} · {platform}"),
            None => platform.to_owned(),
        }
    }
}

fn markdown_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
        .replace(['\n', '\r'], " ")
}

/// Deterministically formats search hits into compact Markdown or XML citations.
pub fn format_search_hits(hits: &[SearchHit], fmt: OutputFormat) -> Option<String> {
    match fmt {
        OutputFormat::Json => None,
        OutputFormat::CompactMarkdown => {
            let mut out = String::new();
            for (i, h) in hits.iter().enumerate() {
                let date = h
                    .published_at
                    .map(|d| d.format("%Y-%m-%d").to_string())
                    .unwrap_or_else(|| "undated".to_string());
                let srcs = match &h.social {
                    Some(source) => format!(
                        "{} · via {}",
                        markdown_label(&source.credit()),
                        h.sources.join(",")
                    ),
                    None => h.sources.join(","),
                };
                let snip: String = h.snippet.chars().take(240).collect();
                out.push_str(&format!(
                    "{}. [{}]({}) ({} · {} · match={:.2})\n   {}\n",
                    i + 1,
                    markdown_label(&h.title),
                    h.url.replace('(', "%28").replace(')', "%29"),
                    date,
                    srcs,
                    h.entity_match,
                    snip
                ));
            }
            Some(out)
        }
        OutputFormat::XmlCitations => {
            let mut out = String::from("<sources>\n");
            for (i, h) in hits.iter().enumerate() {
                let date = h
                    .published_at
                    .map(|d| d.format("%Y-%m-%d").to_string())
                    .unwrap_or_default();
                let mut attribution = String::new();
                if let Some(source) = &h.social {
                    attribution = format!(" site=\"{}\"", xml_escape(&source.site));
                    if let Some(author) = &source.author {
                        attribution.push_str(&format!(" author=\"{}\"", xml_escape(author)));
                    }
                }
                out.push_str(&format!(
                    "  <source id=\"{}\" url=\"{}\" title=\"{}\" date=\"{}\" providers=\"{}\"{attribution}>{}</source>\n",
                    i + 1,
                    xml_escape(&h.url),
                    xml_escape(&h.title),
                    xml_escape(&date),
                    xml_escape(&h.sources.join(",")),
                    xml_escape(&h.snippet)
                ));
            }
            out.push_str("</sources>");
            Some(out)
        }
    }
}

/// Deterministically formats research context chunks into compact Markdown or XML citations.
pub fn format_research_chunks(chunks: &[ContextChunk], fmt: OutputFormat) -> Option<String> {
    match fmt {
        OutputFormat::Json => None,
        OutputFormat::CompactMarkdown => {
            let mut out = String::new();
            for c in chunks {
                let date = c
                    .published_at
                    .map(|d| format!(" · {}", d.format("%Y-%m-%d")))
                    .unwrap_or_default();
                let head = c
                    .heading
                    .as_deref()
                    .map(|h| format!(" — {h}"))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "### [{}] {}{} ({}{} · {})\n{}\n\n",
                    c.citation_id,
                    c.title,
                    head,
                    c.url,
                    date,
                    c.source_kind.as_str(),
                    c.content
                ));
            }
            Some(out.trim_end().to_string())
        }
        OutputFormat::XmlCitations => {
            let mut out = String::from("<sources>\n");
            for c in chunks {
                let date = c
                    .published_at
                    .map(|d| d.format("%Y-%m-%d").to_string())
                    .unwrap_or_default();
                out.push_str(&format!(
                    "  <source id=\"{}\" url=\"{}\" title=\"{}\" date=\"{}\" kind=\"{}\" sha256=\"{}\">\n{}\n  </source>\n",
                    c.citation_id,
                    xml_escape(&c.url),
                    xml_escape(&c.title),
                    xml_escape(&date),
                    c.source_kind.as_str(),
                    xml_escape(&c.content_sha256),
                    xml_escape(&c.content)
                ));
            }
            out.push_str("</sources>");
            Some(out)
        }
    }
}

#[cfg(test)]
mod output_format_tests {
    use super::*;

    #[test]
    fn formats_search_hits_markdown_and_xml() {
        let hits = vec![SearchHit {
            url: "https://example.org/pqc".into(),
            canonical_url: "https://example.org/pqc".into(),
            domain: "example.org".into(),
            title: "PQC & TLS".into(),
            snippet: "Details <here>".into(),
            sources: vec!["rss".into()],
            published_at: None,
            score: 0.9,
            entity_match: 0.85,
            social: None,
            place: None,
        }];
        let md = format_search_hits(&hits, OutputFormat::CompactMarkdown).unwrap();
        assert!(md.contains("1. [PQC & TLS](https://example.org/pqc)"));
        let xml = format_search_hits(&hits, OutputFormat::XmlCitations).unwrap();
        assert!(xml.contains("title=\"PQC &amp; TLS\""));
        assert!(xml.contains("Details &lt;here&gt;"));
        assert!(format_search_hits(&hits, OutputFormat::Json).is_none());
    }
}

#[cfg(test)]
mod contact_tests {
    use super::*;
    #[test]
    fn one_chain_url_does_not_mix_branches() {
        let mut near = PlaceMetadata {
            wikidata: Some("Q1".into()),
            phone: Some("123".into()),
            distance_km: Some(0.01),
            ..Default::default()
        };
        let mut far = PlaceMetadata {
            wikidata: Some("Q2".into()),
            opening_hours: Some("24/7".into()),
            distance_km: Some(0.2),
            ..Default::default()
        };
        near.merge_from(&far);
        assert!(near.opening_hours.is_none());
        far.merge_from(&near);
        assert!(far.opening_hours.is_none());
        assert_eq!(far.phone.as_deref(), Some("123"));
    }
}
