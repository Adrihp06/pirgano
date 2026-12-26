use crate::types::{RerankMode, SearchCategory};
use crate::{PirganoError, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PirganoConfig {
    pub general: GeneralConfig,
    pub fetch: FetchConfig,
    pub search: SearchConfig,
    pub providers: ProvidersConfig,
    pub retrieval: RetrievalConfig,
    pub synthesizer: SynthesizerConfig,
    pub server: ServerConfig,
    pub documents: DocumentsConfig,
    pub places_batch: PlacesBatchConfig,
    pub research: ResearchConfig,
}

/// `pirgano places-batch --sources`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlacesBatchConfig {
    /// Requests in flight at once, never more than one per site.
    pub concurrency: usize,
    /// Slow official sites need longer here than in an interactive read.
    pub robots_timeout_ms: u64,
    pub wikidata_url: String,
    pub wikidata_query_url: String,
    /// Its rules must allow batches: overpass-api.de keeps its servers for the OSM community.
    /// Empty to go without the map.
    pub overpass_url: String,
    /// Pages handed over per place.
    pub pages: usize,
    /// Longest text of each page, twice as long when that keeps opening hours whole.
    pub page_chars: usize,
}

impl Default for PlacesBatchConfig {
    fn default() -> Self {
        Self {
            concurrency: 10,
            robots_timeout_ms: 9_000,
            wikidata_url: "https://www.wikidata.org/w/api.php".into(),
            wikidata_query_url: "https://query.wikidata.org/sparql".into(),
            overpass_url: "https://overpass.private.coffee/api/interpreter".into(),
            pages: 4,
            page_chars: 8_000,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DocumentsConfig {
    /// Operator opt-in for public index results on unscoped place queries.
    pub public_place_reads: bool,
    /// Optional operator-reviewed HTTPS article prefixes, keyed by explicit request language.
    /// Each accepts a single title segment with underscores for spaces.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub public_title_bases: std::collections::BTreeMap<String, String>,
    /// Operator exclusions apply to publisher hosts and their subdomains before selection.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub excluded_publisher_hosts: Vec<String>,
    /// Explicit operator permission for exact hosts on name + locality discovery.
    /// Used only when neither request-level sources nor a registry entry applies.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub publisher_hosts: Vec<String>,
    /// Operator-reviewed sources for exact entity/locality combinations.
    pub sources: Vec<DocumentSourceConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentSourceConfig {
    pub entity: String,
    pub locality: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub authority: DocumentAuthority,
    #[serde(default)]
    pub urls: Vec<String>,
    #[serde(default)]
    pub indexes: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentAuthority {
    Official,
    Independent,
    #[default]
    Unspecified,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    /// Do not load provider credentials, even when present in the environment or on disk.
    pub keyless: bool,
    pub user_agent: String,
    pub cache_dir: Option<PathBuf>,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            keyless: false,
            user_agent: concat!(
                "pirgano/",
                env!("CARGO_PKG_VERSION"),
                " (+https://github.com/Adrihp06/pirgano)"
            )
            .to_owned(),
            cache_dir: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FetchConfig {
    pub timeout_ms: u64,
    pub max_body_bytes: usize,
    pub max_redirects: usize,
    pub max_concurrency: usize,
    pub respect_robots: bool,
    /// Longest wait for a site's robots.txt before giving up on the page (not used by `documents`).
    pub robots_timeout_ms: u64,
    /// Extra attempts for transient scrape/watch failures (0 by default, capped at 2).
    pub scrape_retries: u8,
    pub per_domain_rps: u32,
    /// Maximum accumulated requests per host. Defaults to one second of quota.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_domain_burst: Option<std::num::NonZeroU32>,
    pub cache_ttl_secs: u64,
    pub allow_private_ips: bool,
    /// Optional local Playwright microservice endpoint (e.g. `http://127.0.0.1:3000/scrape` or
    /// `PIRGANO_PLAYWRIGHT_URL`) used ONLY as automatic fallback when static HTTP returns an empty
    /// JS/SPA shell.
    pub playwright_url: Option<String>,
    /// Loopback endpoint of the policy-enforcing document renderer. Not the legacy Playwright URL.
    #[serde(skip_serializing)]
    pub document_renderer_url: Option<String>,
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            timeout_ms: 8_000,
            max_body_bytes: 5 * 1024 * 1024,
            max_redirects: 5,
            max_concurrency: 8,
            respect_robots: true,
            robots_timeout_ms: 2_500,
            scrape_retries: 0,
            per_domain_rps: 2,
            per_domain_burst: None,
            cache_ttl_secs: 3_600,
            allow_private_ips: false,
            playwright_url: None,
            document_renderer_url: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchConfig {
    pub provider_timeout_ms: u64,
    /// Allow a second, reformulated text search after a sparse answer.
    /// Independent of structured place enrichment and the HTML engine pool.
    pub query_variants: bool,
    pub cache_ttl_secs: u64,
    pub circuit_breaker_failures: u32,
    pub circuit_breaker_cooldown_secs: u64,
    /// Search-level latency budget for the categories in `budget_categories`: providers still
    /// running then are dropped and reported as `late` (0 = wait for every provider).
    pub max_latency_ms: u64,
    /// Per-category override of `max_latency_ms` (default `general = 1200`).
    pub max_latency_ms_by_category: std::collections::HashMap<String, u64>,
    /// Once every `early_exit` provider of the category has answered, wait at most this long
    /// for the others.
    pub grace_ms: u64,
    /// Places second passes (Wikidata QID enrichment, prose rescue when no page matched) get at
    /// most this long after the first pass, for budgeted categories.
    pub rescue_ms: u64,
    /// Categories that use `max_latency_ms` and `early_exit` (default: `places`, `general`).
    pub budget_categories: Vec<String>,
    /// Per category: the providers whose answers are enough to finish early (after `grace_ms`).
    /// Default `places = ["web_engines", "wikidata", "ourrs", "osm"]` (the providers whose pages
    /// callers keep most). General waits for active web indexes, Wikipedia and any routed
    /// catalogues. Only providers running for the current search count.
    pub early_exit: std::collections::HashMap<String, Vec<String>>,
    /// Per category: when the budget runs out while one of these providers is still running,
    /// wait for it up to `extend_ms_by_category` more, and finish as soon as it answers.
    /// General queries include the active native index and relevant reference sources.
    pub extend_for: std::collections::HashMap<String, Vec<String>>,
    /// Per category: the longest extension in ms (default `general = 500`). 0 or absent: none.
    pub extend_ms_by_category: std::collections::HashMap<String, u64>,
    /// Per category: the RRF constant k (default 60). A smaller k makes a provider's own rank
    /// count more, so its deep results weigh less than another provider's first ones.
    pub rrf_k_by_category: std::collections::HashMap<String, f64>,
    /// Per category, per provider: RRF weight (default 1; `gemini_search` 2.2). A provider
    /// missing from a search (e.g. `web_engines` when the add-on is off) simply adds nothing.
    pub provider_weights: std::collections::HashMap<String, std::collections::HashMap<String, f64>>,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            provider_timeout_ms: 2_800,
            query_variants: false,
            cache_ttl_secs: 0,
            circuit_breaker_failures: 5,
            circuit_breaker_cooldown_secs: 30,
            // 1 s kept the same places quality as 1.5 s at 1 search/s (bench 2026-12-10).
            max_latency_ms: 1_000,
            max_latency_ms_by_category: std::collections::HashMap::from([(
                "general".to_string(),
                1_200,
            )]),
            grace_ms: 250,
            rescue_ms: 800,
            budget_categories: vec!["places".to_string(), "general".to_string()],
            extend_for: std::collections::HashMap::from([
                (
                    "general".to_string(),
                    ["ourrs", "mwmbl", "official_docs", "releases"]
                        .map(String::from)
                        .to_vec(),
                ),
                ("places".into(), vec!["web_engines".into()]),
            ]),
            extend_ms_by_category: std::collections::HashMap::from([
                ("general".to_string(), 500),
                ("places".into(), 400),
            ]),
            early_exit: std::collections::HashMap::from([
                (
                    "places".to_string(),
                    ["web_engines", "wikidata", "ourrs", "osm"]
                        .map(String::from)
                        .to_vec(),
                ),
                (
                    "general".to_string(),
                    [
                        "ourrs",
                        "wikipedia",
                        "web_engines",
                        "mwmbl",
                        "official_docs",
                        "releases",
                        "medlineplus",
                    ]
                    .map(String::from)
                    .to_vec(),
                ),
            ]),
            rrf_k_by_category: std::collections::HashMap::new(),
            provider_weights: std::collections::HashMap::new(),
        }
    }
}

impl SearchConfig {
    /// The latency budget of a category: `(max_latency, grace, early-exit providers)`, or `None`
    /// when the category waits for every provider.
    pub fn budget_for(&self, category: SearchCategory) -> Option<(u64, u64, Vec<String>)> {
        let name = category_name(category);
        if self.max_latency_ms == 0
            || !self
                .budget_categories
                .iter()
                .any(|c| c.eq_ignore_ascii_case(name))
        {
            return None;
        }
        let early = self
            .early_exit
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.iter().map(|p| p.to_ascii_lowercase()).collect())
            .unwrap_or_default();
        let max_ms = self
            .max_latency_ms_by_category
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map_or(self.max_latency_ms, |(_, v)| *v);
        if max_ms == 0 {
            return None;
        }
        Some((max_ms, self.grace_ms, early))
    }

    /// The budget extension of a category: `(extra ms, providers worth waiting for)`, or `None`.
    pub fn extension_for(&self, category: SearchCategory) -> Option<(u64, Vec<String>)> {
        let name = category_name(category);
        let ms = self
            .extend_ms_by_category
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| *v)
            .filter(|v| *v > 0)?;
        let providers: Vec<String> = self
            .extend_for
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.iter().map(|p| p.to_ascii_lowercase()).collect())
            .filter(|v: &Vec<String>| !v.is_empty())?;
        Some((ms, providers))
    }
}

/// RRF parameters of one search: k and per-provider weights for its category.
#[derive(Debug, Clone)]
pub struct Fusion {
    pub k: f64,
    pub weights: std::collections::HashMap<String, f64>,
}

impl Default for Fusion {
    fn default() -> Self {
        Self {
            k: 60.0,
            weights: std::collections::HashMap::new(),
        }
    }
}

impl Fusion {
    /// Weight of a fusion source (`web_engines:bing` counts as `web_engines`). Built-in defaults:
    /// Gemini grounding 2.2, and DuckDuckGo 2.0 however it is routed (`duckduckgo` in `all` mode,
    /// `web_engines:duckduckgo` in rotate mode): a full web index ranked by relevance, whose order
    /// beat the rest of the fusion (replay of 139 searches, DCG@10 6.70 -> 7.16, 2026-12-11).
    pub fn weight(&self, source: &str) -> f64 {
        let base = source.split(':').next().unwrap_or(source);
        let engine = source.rsplit(':').next().unwrap_or(source);
        self.weights
            .get(source)
            .or_else(|| self.weights.get(base))
            .copied()
            .unwrap_or(match engine {
                "gemini_search" => 2.2,
                "duckduckgo" => 2.0,
                _ => 1.0,
            })
    }
}

impl SearchConfig {
    /// The RRF parameters for `category`.
    pub fn fusion_for(&self, category: SearchCategory) -> Fusion {
        let name = category_name(category);
        let k = self
            .rrf_k_by_category
            .iter()
            .find(|(c, _)| c.eq_ignore_ascii_case(name))
            .map_or(60.0, |(_, v)| *v);
        let weights = self
            .provider_weights
            .iter()
            .find(|(c, _)| c.eq_ignore_ascii_case(name))
            .map(|(_, w)| {
                w.iter()
                    .map(|(p, v)| (p.to_ascii_lowercase(), *v))
                    .collect()
            })
            .unwrap_or_default();
        Fusion { k, weights }
    }
}

/// The config name of a category (`places`, `travel`, ...).
pub fn category_name(category: SearchCategory) -> &'static str {
    match category {
        SearchCategory::Auto => "auto",
        SearchCategory::General => "general",
        SearchCategory::News => "news",
        SearchCategory::Academic => "academic",
        SearchCategory::Tech => "tech",
        SearchCategory::Travel => "travel",
        SearchCategory::Places => "places",
        SearchCategory::All => "all",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProvidersConfig {
    pub ourrs: OurrsConfig,
    pub marginalia: MarginaliaConfig,
    pub wikidata: SimpleProviderConfig,
    pub wikipedia: SimpleProviderConfig,
    pub wikivoyage: SimpleProviderConfig,
    pub wikinews: SimpleProviderConfig,
    pub osm: SimpleProviderConfig,
    /// Town lookup at `near` for Places searches (Nominatim reverse geocoding).
    pub reverse_geocode: ReverseGeocodeConfig,
    pub stackexchange: StackExchangeConfig,
    pub mdn: SimpleProviderConfig,
    pub official_docs: SimpleProviderConfig,
    /// Software release and support data. Sends only a known product slug.
    pub releases: SimpleProviderConfig,
    /// Opt in to passing English/Spanish health searches to NLM.
    pub medlineplus: OptInProviderConfig,
    pub github: SimpleProviderConfig,
    pub gdelt: SimpleProviderConfig,
    pub openalex: OpenAlexConfig,
    pub hackernews: SimpleProviderConfig,
    pub rss: RssProviderConfig,
    pub lemmy: LemmyConfig,
    pub discourse: DiscourseConfig,
    pub bluesky: BlueskyConfig,
    pub devto: SimpleProviderConfig,
    pub archive_org: SimpleProviderConfig,
    pub japan_search: SimpleProviderConfig,
    pub hotpepper: HotPepperConfig,
    pub lobsters: SimpleProviderConfig,
    pub mastodon: MastodonConfig,
    pub ietf: SimpleProviderConfig,
    pub huggingface: SimpleProviderConfig,
    pub osv: SimpleProviderConfig,
    pub packages: SimpleProviderConfig,
    pub arxiv: SimpleProviderConfig,
    pub crossref: SimpleProviderConfig,
    pub doaj: OptInProviderConfig,
    pub clinicaltrials: OptInProviderConfig,
    pub datacite: OptInProviderConfig,
    pub europepmc: OptInProviderConfig,

    pub openlibrary: SimpleProviderConfig,
    pub heritage: SimpleProviderConfig,
    /// Optional Google Gemini API Grounding with Google Search (`GEMINI_API_KEY` or `secrets/gemini.key`).
    pub gemini_search: GeminiSearchConfig,
    /// Opt-in "web engines" add-on: secondary public web search engines (DuckDuckGo HTML, Bing,
    /// Mwmbl, Seznam, RightDAO) queried directly from the binary. Disabled by default.
    pub web_engines: WebEnginesConfig,
    /// Declarative local or remote HTTP plugin providers (e.g. Travel Ruter Places API, DuckDB Plane 1).
    pub http_plugins: Vec<HttpPluginConfig>,
}

/// Places searches with `near`: look up the municipality at those coordinates (Nominatim reverse,
/// no key, shared 1 req/s limit with the `osm` provider, cached by coordinates rounded to 3
/// decimals). The town counts as a locality match in `entity_match`, and web engine queries that
/// do not name it get it added. On by default; env override `PIRGANO_REVERSE_GEOCODE=0`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ReverseGeocodeConfig {
    pub enabled: bool,
    /// Time budget for the lookup, including the wait for a Nominatim slot (default 1500 ms).
    /// On timeout the search goes on without the town.
    pub budget_ms: u64,
    /// How long the web engines wait for the town before sending their query without it
    /// (default 250 ms; a cached town is ready at once). The lookup itself goes on within
    /// `budget_ms` and is cached for the next search at that point.
    pub engine_wait_ms: u64,
    /// How long a resolved town stays cached (default 30 days).
    pub cache_ttl_secs: u64,
}

impl Default for ReverseGeocodeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            budget_ms: 1_500,
            engine_wait_ms: 250,
            cache_ttl_secs: 30 * 24 * 3_600,
        }
    }
}

/// Per-engine settings for the opt-in web engines add-on.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WebEngineConfig {
    pub enabled: bool,
    /// Minimum spacing between two requests to this engine. In `all` mode calls arriving sooner
    /// are skipped (non-blocking, reported as `paced`); in `rotate` mode they fall over to another
    /// engine, or wait up to `pacing_wait_ms` when the whole pool is paced.
    pub min_interval_ms: u64,
    /// Overrides `[providers.web_engines] cooldown_secs` for this engine when set.
    pub cooldown_secs: Option<u64>,
}

impl WebEngineConfig {
    fn with_interval(min_interval_ms: u64) -> Self {
        Self {
            enabled: true,
            min_interval_ms,
            cooldown_secs: None,
        }
    }
}

impl Default for WebEngineConfig {
    fn default() -> Self {
        Self::with_interval(4_000)
    }
}

/// How the web engines add-on is exposed to the search fusion.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WebEnginesMode {
    /// One pooled provider (`web_engines`) over the category's engine pool. It asks the category's
    /// fanout of engines per search in parallel (one by default), falls over to the next engine on a block, pacing skip or transport
    /// error, and hands each engine's list to fusion as its own source (`web_engines:<engine>`).
    #[default]
    Rotate,
    /// Each enabled engine is its own provider and all of them fan out in parallel.
    All,
}

/// Engine names of the web engines add-on, in `pirgano engines test all` order.
pub const WEB_ENGINE_NAMES: [&str; 5] = ["duckduckgo", "bing", "mwmbl", "seznam", "rightdao"];

/// The engine with an open API (Mwmbl): its own `mwmbl` provider, on even with the add-on off
/// (`[providers.web_engines.mwmbl] enabled = false` turns it off), and never part of a pool.
pub const STANDALONE_ENGINE: &str = "mwmbl";

/// One optional value per search category. Used for `[providers.web_engines.pools]` (engine
/// lists) and `[providers.web_engines.fanouts]` (engines asked per search).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerCategory<T> {
    pub auto: Option<T>,
    pub general: Option<T>,
    pub news: Option<T>,
    pub academic: Option<T>,
    pub tech: Option<T>,
    pub travel: Option<T>,
    pub places: Option<T>,
    pub all: Option<T>,
}

impl<T> Default for PerCategory<T> {
    fn default() -> Self {
        Self {
            auto: None,
            general: None,
            news: None,
            academic: None,
            tech: None,
            travel: None,
            places: None,
            all: None,
        }
    }
}

impl<T> PerCategory<T> {
    pub fn get(&self, category: SearchCategory) -> Option<&T> {
        match category {
            SearchCategory::Auto => self.auto.as_ref(),
            SearchCategory::General => self.general.as_ref(),
            SearchCategory::News => self.news.as_ref(),
            SearchCategory::Academic => self.academic.as_ref(),
            SearchCategory::Tech => self.tech.as_ref(),
            SearchCategory::Travel => self.travel.as_ref(),
            SearchCategory::Places => self.places.as_ref(),
            SearchCategory::All => self.all.as_ref(),
        }
    }
}

/// Per-category engine pools (`[providers.web_engines.pools]`). A pool lists the engines that may
/// answer a search of that category: the pooled provider picks only from it, `all` mode routes
/// only its engines. Unset categories use the built-in defaults; unknown or disabled names are
/// ignored.
pub type WebEnginePools = PerCategory<Vec<String>>;

/// Per-category fanout (`[providers.web_engines.fanouts]`): engines asked per search. `0` means
/// every engine of the pool. Unset categories inherit `fanout`.
pub type WebEngineFanouts = PerCategory<usize>;

impl PerCategory<Vec<String>> {
    /// Built-in pool for a category. Order matters: rotation walks it and the last engine is the
    /// last fallback. Seznam (Czech-centric index) is only in `general` and `all`. Mwmbl is never
    /// pooled: it runs as its own provider (see `STANDALONE_ENGINE`).
    pub fn default_pool(category: SearchCategory) -> &'static [&'static str] {
        match category {
            SearchCategory::Travel => &["bing", "duckduckgo", "rightdao"],
            SearchCategory::Places => &["duckduckgo", "bing", "rightdao"],
            SearchCategory::Tech => &["duckduckgo", "bing", "rightdao"],
            SearchCategory::General => &["duckduckgo", "bing", "rightdao", "seznam"],
            SearchCategory::Auto | SearchCategory::News | SearchCategory::Academic => {
                &["duckduckgo", "bing", "rightdao"]
            }
            SearchCategory::All => &["duckduckgo", "bing", "seznam", "rightdao"],
        }
    }
}

/// Every search category, for code that resolves all pools at once.
pub const SEARCH_CATEGORIES: [SearchCategory; 8] = [
    SearchCategory::Auto,
    SearchCategory::General,
    SearchCategory::News,
    SearchCategory::Academic,
    SearchCategory::Tech,
    SearchCategory::Travel,
    SearchCategory::Places,
    SearchCategory::All,
];

/// Opt-in add-on querying secondary public web search engines directly (no Docker/SearXNG).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WebEnginesConfig {
    /// Allow social keyword searches to fall back to these HTML indexes.
    pub social_fallback: bool,
    /// Master switch for the scraped engines (default `false`). Env override:
    /// `PIRGANO_ENABLE_WEB_ENGINES=1`. Does not affect Mwmbl, which has an open API and is on by
    /// default as its own provider.
    pub enabled: bool,
    /// `rotate` (default) or `all`.
    pub mode: WebEnginesMode,
    /// Pooled mode: engines asked per search for categories without a `fanouts` entry or a
    /// built-in default (default 1 = rotate). `0` = every engine of the pool.
    pub fanout: usize,
    /// Pooled mode: maximum real engine requests per search, including fallbacks (default 3).
    /// Never lower than the search's fanout.
    pub max_attempts: usize,
    /// Cooldown after an engine answers with 429/403/202 or a captcha page (default 600s).
    pub cooldown_secs: u64,
    /// Rotate mode: when every usable engine of the pool is paced, wait up to this long for the
    /// first free slot instead of skipping (default 0 = skip at once; waiting slowed a 150-place
    /// bench from 286 s to 435 s with no quality gain). Concurrent
    /// searches queue in arrival order. Never extends past the provider deadline.
    pub pacing_wait_ms: u64,
    /// Pooled mode: `false` (default) always starts at the pool's first engine and uses the
    /// rest only as fallbacks, in pool order (places: DuckDuckGo, then Bing, then Right Dao);
    /// `true` spreads searches round-robin over the pool. Engines did not block a 150-place
    /// bench (2026-12-10), and the best engine first gives the steadiest results.
    pub rotate: bool,
    /// With `rotate`: spread searches over only the first N engines of each pool; the rest are
    /// fallbacks, asked in pool order after the rotated ones (default 0 = the whole pool). With
    /// places = ["bing", "duckduckgo", "rightdao"] and `rotate_over = 2`, half the searches start
    /// at Bing and half at DuckDuckGo, each falling back to the other, then Right Dao.
    pub rotate_over: usize,
    /// Connect to the scraped engines (not Mwmbl) with a real Chrome TLS and HTTP/2 fingerprint
    /// (default `true`; needs the `impersonate` build feature). A browser User-Agent over a
    /// library TLS handshake is what bot checks flag first: DuckDuckGo answered 202 to every
    /// search after ~45, and 200 again with the fingerprint (2026-12-11).
    pub impersonate: bool,
    pub duckduckgo: WebEngineConfig,
    pub bing: WebEngineConfig,
    pub mwmbl: WebEngineConfig,
    /// Off by default: Czech-centric index, poor for non-Czech queries.
    #[serde(deserialize_with = "deserialize_seznam")]
    pub seznam: WebEngineConfig,
    pub rightdao: WebEngineConfig,
    /// Per-category engine pools; see [`WebEnginePools`].
    pub pools: WebEnginePools,
    /// Per-category fanout overrides; see [`WebEngineFanouts`].
    pub fanouts: WebEngineFanouts,
}

fn seznam_default() -> WebEngineConfig {
    WebEngineConfig {
        enabled: false,
        ..WebEngineConfig::with_interval(4_000)
    }
}

/// A partial `[providers.web_engines.seznam]` table (e.g. only `min_interval_ms`) keeps Seznam
/// disabled unless it says `enabled = true`.
fn deserialize_seznam<'de, D>(d: D) -> std::result::Result<WebEngineConfig, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    struct Partial {
        enabled: Option<bool>,
        min_interval_ms: Option<u64>,
        cooldown_secs: Option<u64>,
    }
    let p = Partial::deserialize(d)?;
    let base = seznam_default();
    Ok(WebEngineConfig {
        enabled: p.enabled.unwrap_or(base.enabled),
        min_interval_ms: p.min_interval_ms.unwrap_or(base.min_interval_ms),
        cooldown_secs: p.cooldown_secs.or(base.cooldown_secs),
    })
}

impl WebEnginesConfig {
    pub fn engine(&self, name: &str) -> Option<&WebEngineConfig> {
        match name {
            "duckduckgo" => Some(&self.duckduckgo),
            "bing" => Some(&self.bing),
            "mwmbl" => Some(&self.mwmbl),
            "seznam" => Some(&self.seznam),
            "rightdao" => Some(&self.rightdao),
            _ => None,
        }
    }

    fn is_engine_enabled(&self, name: &str) -> bool {
        self.engine(name).is_some_and(|e| e.enabled)
    }

    /// Enabled engines that may answer a `category` search, in rotation order: the configured
    /// pool, or the built-in default, minus unknown, duplicate and disabled names.
    pub fn pool(&self, category: SearchCategory) -> Vec<&'static str> {
        let wanted: Vec<String> = match self.pools.get(category) {
            Some(list) => list.iter().map(|n| n.trim().to_ascii_lowercase()).collect(),
            None => WebEnginePools::default_pool(category)
                .iter()
                .map(|n| n.to_string())
                .collect(),
        };
        let mut out: Vec<&'static str> = Vec::new();
        for name in &wanted {
            if let Some(known) = WEB_ENGINE_NAMES.iter().find(|k| **k == name.as_str())
                && *known != STANDALONE_ENGINE
                && self.is_engine_enabled(known)
                && !out.contains(known)
            {
                out.push(known);
            }
        }
        out
    }

    /// Engines the pooled provider asks per `category` search, before clamping to the pool size:
    /// the `[fanouts]` entry, else `fanout` (default 1: one engine, the others as fallbacks).
    /// `0` means the whole pool.
    pub fn fanout_for(&self, category: SearchCategory) -> usize {
        let raw = self.fanouts.get(category).copied().unwrap_or(self.fanout);
        if raw == 0 { usize::MAX } else { raw }
    }

    /// Provider names the router should add for a `category` search. Rotate mode: `web_engines`
    /// when the pool is not empty. All mode: the pool's engines, except that Bing is dropped when
    /// DuckDuckGo is also in the pool (DuckDuckGo HTML is mostly Bing, so both would double-count
    /// the same URLs in RRF); the `all` category keeps every engine.
    pub fn routed_providers(&self, category: SearchCategory) -> Vec<&'static str> {
        if !self.enabled {
            return Vec::new();
        }
        let mut pool = self.pool(category);
        match self.mode {
            WebEnginesMode::Rotate if pool.is_empty() => Vec::new(),
            WebEnginesMode::Rotate => vec!["web_engines"],
            WebEnginesMode::All => {
                if category != SearchCategory::All && pool.contains(&"duckduckgo") {
                    pool.retain(|n| *n != "bing");
                }
                pool
            }
        }
    }
}

impl Default for WebEnginesConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            social_fallback: false,
            mode: WebEnginesMode::Rotate,
            fanout: 1,
            max_attempts: 3,
            cooldown_secs: 600,
            pacing_wait_ms: 0,
            rotate: false,
            rotate_over: 0,
            impersonate: true,
            // 3 s: a 60-search burst at that pace got 52 answers, with blocks of ~10 s (2026-12-11).
            duckduckgo: WebEngineConfig::with_interval(3_000),
            // Bing took ~160 requests at 1/s from 40 concurrent place searches without a block;
            // DuckDuckGo and RightDAO answered 429 at that rate (bench 2026-12-10).
            bing: WebEngineConfig::with_interval(1_000),
            mwmbl: WebEngineConfig::with_interval(1_500),
            seznam: seznam_default(),
            rightdao: WebEngineConfig::with_interval(2_000),
            pools: WebEnginePools::default(),
            fanouts: WebEngineFanouts::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MastodonConfig {
    pub enabled: bool,
    /// Public Mastodon instances supporting unauthenticated `/api/v1/timelines/tag/{tag}`.
    pub instances: Vec<String>,
}

impl Default for MastodonConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            instances: vec!["https://mastodon.social".to_string()],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LemmyConfig {
    pub enabled: bool,
    pub base_url: String,
}

impl Default for LemmyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            base_url: "https://lemmy.world".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscourseConfig {
    pub enabled: bool,
    /// Extra public Discourse forum hostnames (e.g. `["forum.example.org"]`) added alongside
    /// the category-routed defaults (`community.openstreetmap.org`, `users.rust-lang.org`, etc.).
    pub extra_hosts: Vec<String>,
}

impl Default for DiscourseConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            extra_hosts: Vec::new(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BlueskyConfig {
    pub enabled: bool,
    pub service_url: String,
    pub handle: Option<String>,
    #[serde(skip_serializing)]
    pub app_password: Option<String>,
}

impl std::fmt::Debug for BlueskyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlueskyConfig")
            .field("enabled", &self.enabled)
            .field("service_url", &self.service_url)
            .field("handle", &self.handle)
            .field(
                "app_password",
                &self.app_password.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl BlueskyConfig {
    pub fn has_credentials(&self) -> bool {
        self.handle.as_deref().is_some_and(|h| !h.trim().is_empty())
            && self
                .app_password
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty())
    }
}

impl Default for BlueskyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            service_url: "https://bsky.social".to_string(),
            handle: None,
            app_password: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HotPepperConfig {
    pub enabled: bool,
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
}

impl std::fmt::Debug for HotPepperConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HotPepperConfig")
            .field("enabled", &self.enabled)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl HotPepperConfig {
    pub fn has_api_key(&self) -> bool {
        self.api_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty())
    }
}

impl Default for HotPepperConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            api_key: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeminiSearchConfig {
    pub enabled: bool,
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
    /// Gemini model used for Grounding with Google Search (default: `gemini-3.5-flash-lite`).
    pub model: String,
    /// Hard UTC daily request cap so free-tier quotas (e.g. 500 RPD) are never exceeded.
    /// Set `0` to disable the local cap.
    pub daily_limit: u32,
}

impl std::fmt::Debug for GeminiSearchConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeminiSearchConfig")
            .field("enabled", &self.enabled)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("model", &self.model)
            .field("daily_limit", &self.daily_limit)
            .finish()
    }
}

impl GeminiSearchConfig {
    pub fn has_api_key(&self) -> bool {
        self.api_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty())
    }
}

impl Default for GeminiSearchConfig {
    fn default() -> Self {
        Self {
            // Opt-in diagnostic oracle only (`PIRGANO_ENABLE_GEMINI_ORACLE=1` or config `enabled = true`)
            // so Pirgano stays 100% independent/sovereign by default.
            enabled: false,
            api_key: None,
            model: "gemini-3.5-flash-lite".to_string(),
            daily_limit: 450,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HttpPluginConfig {
    pub name: String,
    pub url: String,
    /// Categories where this plugin runs (`["places", "travel"]`, or empty = all categories).
    pub categories: Vec<String>,
    pub timeout_ms: u64,
    pub enabled: bool,
    /// Optional API key sent as `Authorization: Bearer <api_key>` (or custom `auth_header`).
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
    /// Optional custom auth header name (e.g. `"X-API-Key"`). Defaults to `Authorization: Bearer`.
    pub auth_header: Option<String>,
}

impl std::fmt::Debug for HttpPluginConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpPluginConfig")
            .field("name", &self.name)
            .field("url", &self.url)
            .field("categories", &self.categories)
            .field("timeout_ms", &self.timeout_ms)
            .field("enabled", &self.enabled)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("auth_header", &self.auth_header)
            .finish()
    }
}

impl Default for HttpPluginConfig {
    fn default() -> Self {
        Self {
            name: "http_plugin".to_string(),
            url: String::new(),
            categories: Vec::new(),
            timeout_ms: 1_500,
            enabled: true,
            api_key: None,
            auth_header: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StackExchangeConfig {
    pub enabled: bool,
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
}

impl std::fmt::Debug for StackExchangeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StackExchangeConfig")
            .field("enabled", &self.enabled)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl Default for StackExchangeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            api_key: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OurrsConfig {
    pub enabled: bool,
    pub base_url: String,
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
    pub corpus: String,
    pub ranking: String,
    pub latency_mode: String,
}

impl std::fmt::Debug for OurrsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OurrsConfig")
            .field("enabled", &self.enabled)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("corpus", &self.corpus)
            .field("ranking", &self.ranking)
            .field("latency_mode", &self.latency_mode)
            .finish()
    }
}

impl OurrsConfig {
    pub fn has_api_key(&self) -> bool {
        self.api_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty())
    }
}

impl Default for OurrsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            base_url: "https://ourrs.eu".to_string(),
            api_key: None,
            corpus: "owi".to_string(),
            ranking: "balanced".to_string(),
            latency_mode: "adaptive".to_string(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MarginaliaConfig {
    pub enabled: bool,
    pub base_url: String,
    #[serde(skip_serializing)]
    pub api_key: String,
}

impl std::fmt::Debug for MarginaliaConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarginaliaConfig")
            .field("enabled", &self.enabled)
            .field("base_url", &self.base_url)
            .field(
                "api_key",
                &if self.api_key.is_empty() || self.api_key == "public" {
                    self.api_key.as_str()
                } else {
                    "[REDACTED]"
                },
            )
            .finish()
    }
}

impl MarginaliaConfig {
    pub fn has_personal_key(&self) -> bool {
        let k = self.api_key.trim();
        !k.is_empty() && !k.eq_ignore_ascii_case("public")
    }
}

impl Default for MarginaliaConfig {
    fn default() -> Self {
        Self {
            // Disabled by default until a personal (free non-commercial) API key is provided,
            // because the shared "public" key is persistently rate-limited (429 QPM).
            enabled: false,
            base_url: "https://api2.marginalia-search.com".to_string(),
            api_key: "public".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SimpleProviderConfig {
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct OptInProviderConfig {
    pub enabled: bool,
}

impl Default for SimpleProviderConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenAlexConfig {
    pub enabled: bool,
    pub mailto: Option<String>,
}

impl Default for OpenAlexConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mailto: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RssProviderConfig {
    pub enabled: bool,
    pub feeds: Vec<String>,
    pub cache_ttl_secs: u64,
}

impl Default for RssProviderConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            feeds: vec![
                // World & European Press (EN)
                "https://feeds.bbci.co.uk/news/world/rss.xml".to_string(),
                "https://feeds.bbci.co.uk/news/technology/rss.xml".to_string(),
                "https://www.theguardian.com/world/rss".to_string(),
                "https://www.theguardian.com/uk/technology/rss".to_string(),
                "https://www.euronews.com/rss".to_string(),
                "https://www.france24.com/en/rss".to_string(),
                "https://rss.dw.com/rdf/rss-en-all".to_string(),
                // Spanish Press & Science (ES)
                "https://feeds.elpais.com/mrss-s/pages/ep/site/elpais.com/portada".to_string(),
                "https://www.eldiario.es/rss/".to_string(),
                "https://api2.rtve.es/rss/temas_noticias.xml".to_string(),
                "https://es.euronews.com/rss".to_string(),
                "https://feeds.bbci.co.uk/mundo/rss.xml".to_string(),
                "https://rss.dw.com/rdf/rss-sp-all".to_string(),
                "https://www.agenciasinc.es/feed/noticias".to_string(),
                "https://www.xataka.com/feedburner.xml".to_string(),
                // Tech, AI & Science
                "https://feeds.arstechnica.com/arstechnica/index".to_string(),
                "https://news.mit.edu/rss/topic/artificial-intelligence2".to_string(),
                "https://huggingface.co/blog/feed.xml".to_string(),
                "https://www.sciencedaily.com/rss/all.xml".to_string(),
                "https://www.nature.com/nature.rss".to_string(),
                // Security & Cryptography
                "https://www.schneier.com/feed/atom/".to_string(),
                "https://feeds.feedburner.com/TheHackersNews".to_string(),
                "https://www.bleepingcomputer.com/feed/".to_string(),
                "https://krebsonsecurity.com/feed/".to_string(),
                "https://www.cisa.gov/cybersecurity-advisories/all.xml".to_string(),
                "https://lobste.rs/rss".to_string(),
            ],
            cache_ttl_secs: 900,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RetrievalConfig {
    pub default_rerank: RerankMode,
    /// Absolute local model2vec directory. Empty disables the model.
    pub static_embed_model: String,
    /// Absolute local cross-encoder directory. Empty disables the model.
    pub neural_rerank_model: String,
    pub chunk_target_tokens: usize,
    pub chunk_overlap_tokens: usize,
    pub mmr_lambda: f64,
    pub max_chunks_per_domain: usize,
}

impl Default for RetrievalConfig {
    fn default() -> Self {
        Self {
            default_rerank: RerankMode::Fast,
            static_embed_model: String::new(),
            neural_rerank_model: String::new(),
            chunk_target_tokens: 280,
            chunk_overlap_tokens: 40,
            mmr_lambda: 0.72,
            max_chunks_per_domain: 3,
        }
    }
}

/// Guided research (`pirgano research` with guide options, `web_investigate`).
/// No credentials are stored here: Pi uses its own external configuration and
/// local Cauce-compatible servers are normally keyless; an optional bearer
/// token is read only from the named environment variable.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ResearchConfig {
    /// `auto`, `pi`, `cauce` or `none`. `auto` picks Cauce when a local endpoint
    /// and model are configured, else Pi when a model is configured.
    pub engine: String,
    /// Pi model identifier (e.g. the configured DeepSeek or Qwen entry). Empty
    /// keeps Pi's own default only when `engine = "pi"` is explicit.
    pub model: String,
    /// Optional second Pi model tried when the first call fails.
    pub fallback_model: String,
    /// Pi compatible executable on PATH.
    pub pi_command: String,
    /// Pi reasoning level: off, minimal, low, medium or high.
    pub thinking: String,
    /// OpenAI-compatible local Cauce endpoint base URL (e.g. http://127.0.0.1:8080/v1).
    pub cauce_base_url: String,
    /// Local Cauce model identifier.
    pub cauce_model: String,
    /// Name of an environment variable holding an optional Cauce bearer token.
    /// The value itself is never read from or written to the config file.
    pub cauce_api_key_env: String,
    /// Per-request model timeout in seconds.
    pub timeout_secs: u64,
    /// Concurrent page reads for guided research (bounded).
    pub max_concurrent_reads: usize,
    /// Concurrent model calls: per-run extraction worker cap and process-wide
    /// shared limit across every guided research run.
    pub max_concurrent_models: usize,
    /// Process-wide concurrent guided research runs (HTTP/MCP/CLI share it).
    pub max_concurrent_runs: usize,
    /// Process-wide concurrent child processes spawned for research models/Pi.
    pub max_concurrent_processes: usize,
    /// Maximum source characters stored and sent for extraction per page
    /// (depth gives smaller defaults when this is zero).
    pub max_source_chars: usize,
    /// Extra official hosts preferred during source selection.
    pub official_domains: Vec<String>,
    /// Default output language when neither the request nor the schema/query
    /// supplies one; empty detects it.
    pub default_language: String,
}

impl Default for ResearchConfig {
    fn default() -> Self {
        Self {
            engine: "auto".into(),
            model: String::new(),
            fallback_model: String::new(),
            pi_command: "pi".into(),
            thinking: "low".into(),
            cauce_base_url: String::new(),
            cauce_model: String::new(),
            cauce_api_key_env: String::new(),
            timeout_secs: 120,
            max_concurrent_reads: 4,
            max_concurrent_models: 2,
            max_concurrent_runs: 2,
            max_concurrent_processes: 2,
            max_source_chars: 0,
            official_domains: Vec::new(),
            default_language: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SynthesizerConfig {
    pub enabled: bool,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind: String,
    pub enable_metrics: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8080".to_string(),
            enable_metrics: true,
        }
    }
}

impl PirganoConfig {
    fn remove_credentials(&mut self) {
        let p = &mut self.providers;
        p.ourrs.api_key = None;
        p.marginalia.api_key.clear();
        p.hotpepper.api_key = None;
        p.gemini_search.api_key = None;
        p.bluesky.handle = None;
        p.bluesky.app_password = None;
        p.stackexchange.api_key = None;
        p.http_plugins.retain(|plugin| plugin.api_key.is_none());
        self.synthesizer.api_key = None;
    }

    pub fn load(path: Option<&Path>) -> Result<Self> {
        let candidate = path
            .map(PathBuf::from)
            .or_else(|| std::env::var("PIRGANO_CONFIG").ok().map(PathBuf::from))
            .or_else(|| Self::default_config_file().filter(|p| p.exists()));

        let mut cfg = match candidate {
            Some(p) if p.exists() => {
                let raw = std::fs::read_to_string(&p)
                    .map_err(|e| PirganoError::Config(format!("reading {}: {e}", p.display())))?;
                toml::from_str::<PirganoConfig>(&raw)
                    .map_err(|e| PirganoError::Config(format!("parsing {}: {e}", p.display())))?
            }
            Some(p) if path.is_some() => {
                return Err(PirganoError::Config(format!(
                    "config file not found: {}",
                    p.display()
                )));
            }
            _ => Self::default(),
        };

        if let Ok(cache_dir) = std::env::var("PIRGANO_CACHE_DIR") {
            cfg.general.cache_dir = Some(PathBuf::from(cache_dir));
        }

        if let Some(pw_url) = std::env::var("PIRGANO_PLAYWRIGHT_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            cfg.fetch.playwright_url = Some(pw_url);
        }
        if let Ok(url) = std::env::var("PIRGANO_DOCUMENT_RENDERER_URL")
            && !url.trim().is_empty()
        {
            cfg.fetch.document_renderer_url = Some(url.trim().to_owned());
        }

        if matches!(
            std::env::var("PIRGANO_KEYLESS").as_deref(),
            Ok("1" | "true" | "yes")
        ) {
            cfg.general.keyless = true;
        }
        if cfg.general.keyless {
            cfg.remove_credentials();
        } else {
            // Load OURRS key from env var or secure 0600 file (~/.config/pirgano/secrets/ourrs.key)
            if let Ok(ourrs_url) = std::env::var("PIRGANO_OURRS_URL") {
                cfg.providers.ourrs.base_url = ourrs_url;
            }
            if let Some(ourrs_key) = std::env::var("OURRS_API_KEY")
                .ok()
                .or_else(|| std::env::var("PIRGANO_OURRS_API_KEY").ok())
                .or_else(|| read_secret_file("ourrs.key"))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                cfg.providers.ourrs.api_key = Some(ourrs_key);
            }

            // Load Marginalia personal key from env var or secure 0600 file
            if let Some(marg_key) = std::env::var("PIRGANO_MARGINALIA_KEY")
                .ok()
                .or_else(|| std::env::var("MARGINALIA_API_KEY").ok())
                .or_else(|| read_secret_file("marginalia.key"))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                cfg.providers.marginalia.api_key = marg_key;
                if cfg.providers.marginalia.has_personal_key() {
                    cfg.providers.marginalia.enabled = true;
                }
            }

            // Optional free StackApps key (raises Stack Exchange daily quota from 300 to 10,000/day)
            if let Some(se_key) = std::env::var("STACKEXCHANGE_API_KEY")
                .ok()
                .or_else(|| std::env::var("PIRGANO_STACKEXCHANGE_KEY").ok())
                .or_else(|| read_secret_file("stackexchange.key"))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                cfg.providers.stackexchange.api_key = Some(se_key);
            }

            // Optional free Bluesky credentials (`BLUESKY_HANDLE` + `BLUESKY_APP_PASSWORD`, or
            // `~/.config/pirgano/secrets/bluesky.key` containing `handle:app-password` or 2 lines).
            if let Some(raw_bsky) = read_secret_file("bluesky.key") {
                let trimmed = raw_bsky.trim();
                if let Some((h, p)) = trimmed.split_once('\n').or_else(|| trimmed.split_once(':')) {
                    let h = h.trim();
                    let p = p.trim();
                    if !h.is_empty() && !p.is_empty() {
                        cfg.providers.bluesky.handle = Some(h.to_string());
                        cfg.providers.bluesky.app_password = Some(p.to_string());
                    }
                }
            }
            if let Some(h) = std::env::var("BLUESKY_HANDLE")
                .ok()
                .or_else(|| std::env::var("PIRGANO_BLUESKY_HANDLE").ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                cfg.providers.bluesky.handle = Some(h);
            }
            if let Some(p) = std::env::var("BLUESKY_APP_PASSWORD")
                .ok()
                .or_else(|| std::env::var("PIRGANO_BLUESKY_APP_PASSWORD").ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                cfg.providers.bluesky.app_password = Some(p);
            }

            // Optional free Recruit HotPepper Gourmet API key (Japan dining/cafes/izakayas with hours)
            if let Some(hp_key) = std::env::var("HOTPEPPER_API_KEY")
                .ok()
                .or_else(|| std::env::var("PIRGANO_HOTPEPPER_KEY").ok())
                .or_else(|| read_secret_file("hotpepper.key"))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                cfg.providers.hotpepper.api_key = Some(hp_key);
            }

            // Optional Google Gemini API key for Grounding with Google Search (`GEMINI_API_KEY` or
            // `~/.config/pirgano/secrets/gemini.key`). Stays disabled by default unless explicitly
            // enabled via `PIRGANO_ENABLE_GEMINI_ORACLE=1` or `[providers.gemini_search] enabled = true`.
            if matches!(
                std::env::var("PIRGANO_ENABLE_GEMINI_ORACLE")
                    .ok()
                    .as_deref()
                    .map(str::trim),
                Some("1" | "true" | "TRUE" | "yes")
            ) {
                cfg.providers.gemini_search.enabled = true;
            }
            if let Some(gem_key) = std::env::var("GEMINI_API_KEY")
                .ok()
                .or_else(|| std::env::var("PIRGANO_GEMINI_API_KEY").ok())
                .or_else(|| read_secret_file("gemini.key"))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                cfg.providers.gemini_search.api_key = Some(gem_key);
            }
            if let Some(gem_model) = std::env::var("PIRGANO_GEMINI_MODEL")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                cfg.providers.gemini_search.model = gem_model;
            }
            if let Some(gem_limit) = std::env::var("PIRGANO_GEMINI_DAILY_LIMIT")
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
            {
                cfg.providers.gemini_search.daily_limit = gem_limit;
            }
        }

        // Opt-in web engines add-on (DuckDuckGo/Bing/Mwmbl/Seznam/RightDAO), disabled by default.
        match std::env::var("PIRGANO_ENABLE_WEB_ENGINES")
            .as_deref()
            .map(str::trim)
        {
            Ok("1" | "true" | "TRUE" | "yes") => cfg.providers.web_engines.enabled = true,
            Ok("0" | "false" | "FALSE" | "no") => cfg.providers.web_engines.enabled = false,
            _ => {}
        }

        match std::env::var("PIRGANO_REVERSE_GEOCODE")
            .as_deref()
            .map(str::trim)
        {
            Ok("1" | "true" | "TRUE" | "yes") => cfg.providers.reverse_geocode.enabled = true,
            Ok("0" | "false" | "FALSE" | "no") => cfg.providers.reverse_geocode.enabled = false,
            _ => {}
        }

        // Quick 1-line env plugin: `PIRGANO_PLUGIN_URL=http://127.0.0.1:9001/search`
        if !cfg.general.keyless
            && let Some(plugin_url) = std::env::var("PIRGANO_PLUGIN_URL")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        {
            if !cfg
                .providers
                .http_plugins
                .iter()
                .any(|p| p.url == plugin_url)
            {
                let plugin_key = std::env::var("PIRGANO_PLUGIN_API_KEY")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                cfg.providers.http_plugins.push(HttpPluginConfig {
                    name: "local_plugin".to_string(),
                    url: plugin_url,
                    categories: Vec::new(),
                    timeout_ms: 1_500,
                    enabled: true,
                    api_key: plugin_key,
                    auth_header: None,
                });
            }
        }

        Ok(cfg)
    }

    /// `config.toml` in the OS config dir (`~/.config/pirgano/` on Linux).
    pub fn default_config_file() -> Option<PathBuf> {
        ProjectDirs::from("dev", "pirgano", "pirgano").map(|d| d.config_dir().join("config.toml"))
    }

    pub fn secrets_dir() -> Option<PathBuf> {
        ProjectDirs::from("dev", "pirgano", "pirgano").map(|d| d.config_dir().join("secrets"))
    }

    pub fn resolved_cache_dir(&self) -> PathBuf {
        if let Some(dir) = &self.general.cache_dir {
            return dir.clone();
        }
        ProjectDirs::from("dev", "pirgano", "pirgano")
            .map(|d| d.cache_dir().to_path_buf())
            .unwrap_or_else(|| std::env::temp_dir().join("pirgano-cache"))
    }
}

fn read_secret_file(filename: &str) -> Option<String> {
    let path = PirganoConfig::secrets_dir()?.join(filename);
    std::fs::read_to_string(path).ok()
}

#[cfg(test)]
mod web_engines_tests {
    use super::*;

    fn parse(raw: &str) -> WebEnginesConfig {
        toml::from_str::<PirganoConfig>(raw)
            .unwrap()
            .providers
            .web_engines
    }

    #[test]
    fn seznam_is_off_by_default() {
        let cfg = WebEnginesConfig::default();
        assert!(!cfg.seznam.enabled);
        assert!(
            !SEARCH_CATEGORIES
                .iter()
                .any(|c| cfg.pool(*c).contains(&"seznam"))
        );
        // A partial table does not switch it on.
        let partial = parse("[providers.web_engines.seznam]\nmin_interval_ms = 5000\n");
        assert!(!partial.seznam.enabled);
        assert_eq!(partial.seznam.min_interval_ms, 5000);
    }

    #[test]
    fn enabled_seznam_joins_only_general_and_all() {
        let cfg = parse("[providers.web_engines.seznam]\nenabled = true\n");
        assert!(cfg.seznam.enabled);
        for c in SEARCH_CATEGORIES {
            let has = cfg.pool(c).contains(&"seznam");
            assert_eq!(
                has,
                matches!(c, SearchCategory::General | SearchCategory::All),
                "{c:?}"
            );
        }
    }

    #[test]
    fn default_pools_per_category() {
        let cfg = WebEnginesConfig::default();
        assert_eq!(
            cfg.pool(SearchCategory::Travel),
            vec!["bing", "duckduckgo", "rightdao"]
        );
        assert_eq!(
            cfg.pool(SearchCategory::Places),
            vec!["duckduckgo", "bing", "rightdao"]
        );
        assert_eq!(
            cfg.pool(SearchCategory::Tech),
            vec!["duckduckgo", "bing", "rightdao"]
        );
        for c in [
            SearchCategory::General,
            SearchCategory::Auto,
            SearchCategory::News,
        ] {
            assert_eq!(cfg.pool(c), vec!["duckduckgo", "bing", "rightdao"], "{c:?}");
        }
        assert_eq!(
            cfg.pool(SearchCategory::All),
            vec!["duckduckgo", "bing", "rightdao"]
        );
        // Mwmbl is its own provider, never pooled, even when a pool names it.
        let named = parse("[providers.web_engines.pools]\ntech = [\"mwmbl\", \"bing\"]\n");
        assert_eq!(named.pool(SearchCategory::Tech), vec!["bing"]);
    }

    #[test]
    fn configured_pool_ignores_unknown_and_disabled_engines() {
        let cfg = parse(
            "[providers.web_engines.pools]\ntravel = [\"Bing\", \"google\", \"mwmbl\", \"bing\", \"seznam\"]\n\
             [providers.web_engines.mwmbl]\nenabled = false\n",
        );
        assert_eq!(cfg.pool(SearchCategory::Travel), vec!["bing"]);
        // Other categories keep their defaults (minus the disabled engine).
        assert_eq!(
            cfg.pool(SearchCategory::Tech),
            vec!["duckduckgo", "bing", "rightdao"]
        );
    }

    #[test]
    fn fanout_defaults_to_one_engine_in_fixed_order() {
        let cfg = WebEnginesConfig::default();
        assert_eq!(cfg.fanout, 1);
        assert!(!cfg.rotate);
        for c in [
            SearchCategory::Places,
            SearchCategory::Travel,
            SearchCategory::General,
            SearchCategory::Tech,
            SearchCategory::News,
            SearchCategory::All,
        ] {
            assert_eq!(cfg.fanout_for(c), 1, "{c:?}");
        }
        // Per-category overrides; 0 = whole pool; the global fanout covers the rest.
        let cfg = parse(
            "[providers.web_engines]\nfanout = 2\n[providers.web_engines.fanouts]\nplaces = 1\ntech = 0\n",
        );
        assert_eq!(cfg.fanout_for(SearchCategory::Places), 1);
        assert_eq!(cfg.fanout_for(SearchCategory::Travel), 2);
        assert_eq!(cfg.fanout_for(SearchCategory::Tech), usize::MAX);
        assert_eq!(cfg.fanout_for(SearchCategory::General), 2);
    }

    #[test]
    fn reverse_geocode_is_on_by_default() {
        let cfg = PirganoConfig::default().providers.reverse_geocode;
        assert!(cfg.enabled);
        assert_eq!(cfg.budget_ms, 1_500);
        let off = toml::from_str::<PirganoConfig>("[providers.reverse_geocode]\nenabled = false\n")
            .unwrap();
        assert!(!off.providers.reverse_geocode.enabled);
        assert_eq!(off.providers.reverse_geocode.budget_ms, 1_500);
    }

    #[test]
    fn routed_providers_per_mode() {
        let mut cfg = WebEnginesConfig::default();
        assert!(
            cfg.routed_providers(SearchCategory::Places).is_empty(),
            "off by default"
        );
        cfg.enabled = true;
        assert_eq!(
            cfg.routed_providers(SearchCategory::Places),
            vec!["web_engines"]
        );
        cfg.pools.places = Some(vec![]);
        assert!(
            cfg.routed_providers(SearchCategory::Places).is_empty(),
            "empty pool, no route"
        );

        let mut all = WebEnginesConfig {
            enabled: true,
            mode: WebEnginesMode::All,
            ..WebEnginesConfig::default()
        };
        assert_eq!(
            all.routed_providers(SearchCategory::Travel),
            vec!["duckduckgo", "rightdao"]
        );
        assert_eq!(
            all.routed_providers(SearchCategory::Places),
            vec!["duckduckgo", "rightdao"]
        );
        assert_eq!(
            all.routed_providers(SearchCategory::Tech),
            vec!["duckduckgo", "rightdao"]
        );
        assert_eq!(
            all.routed_providers(SearchCategory::General),
            vec!["duckduckgo", "rightdao"]
        );
        assert_eq!(
            all.routed_providers(SearchCategory::Auto),
            vec!["duckduckgo", "rightdao"]
        );
        // Without DuckDuckGo, Bing is routed.
        all.duckduckgo.enabled = false;
        assert_eq!(
            all.routed_providers(SearchCategory::Travel),
            vec!["bing", "rightdao"]
        );
    }
}

#[cfg(test)]
mod fusion_weight_tests {
    use super::*;

    #[test]
    fn duckduckgo_weighs_double_however_it_is_routed() {
        let f = Fusion::default();
        assert_eq!(f.weight("duckduckgo"), 2.0);
        assert_eq!(f.weight("web_engines:duckduckgo"), 2.0);
        assert_eq!(f.weight("web_engines:bing"), 1.0);
        assert_eq!(f.weight("wikipedia"), 1.0);
        let mut custom = Fusion::default();
        custom.weights.insert("duckduckgo".into(), 1.0);
        assert_eq!(
            custom.weight("duckduckgo"),
            1.0,
            "config overrides the default"
        );
    }
}

#[cfg(test)]
mod keyless_tests {
    use super::*;
    #[test]
    fn explicit_credentials_are_ignored_in_keyless_mode() {
        let mut cfg = PirganoConfig::default();
        let p = &mut cfg.providers;
        p.ourrs.api_key = Some("test".into());
        p.marginalia.api_key = "test".into();
        p.bluesky.app_password = Some("test".into());
        p.stackexchange.api_key = Some("test".into());
        p.http_plugins.push(HttpPluginConfig {
            api_key: Some("test".into()),
            ..Default::default()
        });
        cfg.remove_credentials();
        let p = &cfg.providers;
        assert!(!p.ourrs.has_api_key() && !p.marginalia.has_personal_key());
        assert!(
            p.stackexchange.api_key.is_none()
                && p.bluesky.app_password.is_none()
                && p.http_plugins.is_empty()
        );
    }
}
