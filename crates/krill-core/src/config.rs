use crate::types::RerankMode;
use crate::{KrillError, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct KrillConfig {
    pub general: GeneralConfig,
    pub fetch: FetchConfig,
    pub search: SearchConfig,
    pub providers: ProvidersConfig,
    pub retrieval: RetrievalConfig,
    pub synthesizer: SynthesizerConfig,
    pub server: ServerConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub user_agent: String,
    pub cache_dir: Option<PathBuf>,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            user_agent: "krill/0.1 (+https://github.com/krill-search/krill)".to_string(),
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
    pub per_domain_rps: u32,
    pub cache_ttl_secs: u64,
    pub allow_private_ips: bool,
    /// Optional local Playwright microservice endpoint (e.g. `http://127.0.0.1:3000/scrape` or
    /// `KRILL_PLAYWRIGHT_URL`) used ONLY as automatic fallback when static HTTP returns an empty
    /// JS/SPA shell.
    pub playwright_url: Option<String>,
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            timeout_ms: 8_000,
            max_body_bytes: 5 * 1024 * 1024,
            max_redirects: 5,
            max_concurrency: 8,
            respect_robots: true,
            per_domain_rps: 2,
            cache_ttl_secs: 3_600,
            allow_private_ips: false,
            playwright_url: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchConfig {
    pub provider_timeout_ms: u64,
    pub cache_ttl_secs: u64,
    pub circuit_breaker_failures: u32,
    pub circuit_breaker_cooldown_secs: u64,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            provider_timeout_ms: 2_800,
            cache_ttl_secs: 600,
            circuit_breaker_failures: 5,
            circuit_breaker_cooldown_secs: 30,
        }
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
    pub stackexchange: StackExchangeConfig,
    pub mdn: SimpleProviderConfig,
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

/// Per-engine settings for the opt-in web engines add-on.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WebEngineConfig {
    pub enabled: bool,
    /// Minimum spacing between two requests to this engine. Calls arriving sooner are skipped
    /// (non-blocking, reported as `paced`) instead of sleeping.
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
    /// One provider (`web_engines`) that asks `fanout` engines per search, round-robin, and
    /// falls over to the next engine on a block, pacing skip or transport error.
    #[default]
    Rotate,
    /// Each enabled engine is its own provider and all of them fan out in parallel.
    All,
}

/// Opt-in add-on querying secondary public web search engines directly (no Docker/SearXNG).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WebEnginesConfig {
    /// Master switch (default `false`). Env override: `KRILL_ENABLE_WEB_ENGINES=1`.
    pub enabled: bool,
    /// `rotate` (default) or `all`.
    pub mode: WebEnginesMode,
    /// Rotate mode: engines queried per search (default 1).
    pub fanout: usize,
    /// Rotate mode: maximum engine attempts per search, including fallbacks (default 3).
    pub max_attempts: usize,
    /// Cooldown after an engine answers with 429/403/202 or a captcha page (default 600s).
    pub cooldown_secs: u64,
    pub duckduckgo: WebEngineConfig,
    pub bing: WebEngineConfig,
    pub mwmbl: WebEngineConfig,
    pub seznam: WebEngineConfig,
    pub rightdao: WebEngineConfig,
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
}

impl Default for WebEnginesConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: WebEnginesMode::Rotate,
            fanout: 1,
            max_attempts: 3,
            cooldown_secs: 600,
            duckduckgo: WebEngineConfig::with_interval(4_000),
            bing: WebEngineConfig::with_interval(4_000),
            mwmbl: WebEngineConfig::with_interval(1_500),
            seznam: WebEngineConfig::with_interval(4_000),
            rightdao: WebEngineConfig::with_interval(2_000),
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
            // Opt-in diagnostic oracle only (`KRILL_ENABLE_GEMINI_ORACLE=1` or config `enabled = true`)
            // so Krill stays 100% independent/sovereign by default.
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
            .field(
                "api_key",
                &self.api_key.as_ref().map(|_| "[REDACTED]"),
            )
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
    pub static_embed_model: String,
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
            static_embed_model: "minishlab/potion-multilingual-128M".to_string(),
            neural_rerank_model: "Horizon-Labs/multilingual-reranker-small".to_string(),
            chunk_target_tokens: 280,
            chunk_overlap_tokens: 40,
            mmr_lambda: 0.72,
            max_chunks_per_domain: 3,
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

impl KrillConfig {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let candidate = path
            .map(PathBuf::from)
            .or_else(|| std::env::var("KRILL_CONFIG").ok().map(PathBuf::from))
            .or_else(|| {
                ProjectDirs::from("dev", "krill", "krill")
                    .map(|d| d.config_dir().join("config.toml"))
                    .filter(|p| p.exists())
            });

        let mut cfg = match candidate {
            Some(p) if p.exists() => {
                let raw = std::fs::read_to_string(&p)
                    .map_err(|e| KrillError::Config(format!("reading {}: {e}", p.display())))?;
                toml::from_str::<KrillConfig>(&raw)
                    .map_err(|e| KrillError::Config(format!("parsing {}: {e}", p.display())))?
            }
            Some(p) if path.is_some() => {
                return Err(KrillError::Config(format!(
                    "config file not found: {}",
                    p.display()
                )));
            }
            _ => Self::default(),
        };

        if let Ok(cache_dir) = std::env::var("KRILL_CACHE_DIR") {
            cfg.general.cache_dir = Some(PathBuf::from(cache_dir));
        }

        if let Some(pw_url) = std::env::var("KRILL_PLAYWRIGHT_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            cfg.fetch.playwright_url = Some(pw_url);
        }

        // Load OURRS key from env var or secure 0600 file (~/.config/krill/secrets/ourrs.key)
        if let Ok(ourrs_url) = std::env::var("KRILL_OURRS_URL") {
            cfg.providers.ourrs.base_url = ourrs_url;
        }
        if let Some(ourrs_key) = std::env::var("OURRS_API_KEY")
            .ok()
            .or_else(|| std::env::var("KRILL_OURRS_API_KEY").ok())
            .or_else(|| read_secret_file("ourrs.key"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            cfg.providers.ourrs.api_key = Some(ourrs_key);
        }

        // Load Marginalia personal key from env var or secure 0600 file
        if let Some(marg_key) = std::env::var("KRILL_MARGINALIA_KEY")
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
            .or_else(|| std::env::var("KRILL_STACKEXCHANGE_KEY").ok())
            .or_else(|| read_secret_file("stackexchange.key"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            cfg.providers.stackexchange.api_key = Some(se_key);
        }

        // Optional free Bluesky credentials (`BLUESKY_HANDLE` + `BLUESKY_APP_PASSWORD`, or
        // `~/.config/krill/secrets/bluesky.key` containing `handle:app-password` or 2 lines).
        if let Some(raw_bsky) = read_secret_file("bluesky.key") {
            let trimmed = raw_bsky.trim();
            if let Some((h, p)) = trimmed
                .split_once('\n')
                .or_else(|| trimmed.split_once(':'))
            {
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
            .or_else(|| std::env::var("KRILL_BLUESKY_HANDLE").ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            cfg.providers.bluesky.handle = Some(h);
        }
        if let Some(p) = std::env::var("BLUESKY_APP_PASSWORD")
            .ok()
            .or_else(|| std::env::var("KRILL_BLUESKY_APP_PASSWORD").ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            cfg.providers.bluesky.app_password = Some(p);
        }

        // Optional free Recruit HotPepper Gourmet API key (Japan dining/cafes/izakayas with hours)
        if let Some(hp_key) = std::env::var("HOTPEPPER_API_KEY")
            .ok()
            .or_else(|| std::env::var("KRILL_HOTPEPPER_KEY").ok())
            .or_else(|| read_secret_file("hotpepper.key"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            cfg.providers.hotpepper.api_key = Some(hp_key);
        }

        // Optional Google Gemini API key for Grounding with Google Search (`GEMINI_API_KEY` or
        // `~/.config/krill/secrets/gemini.key`). Stays disabled by default unless explicitly
        // enabled via `KRILL_ENABLE_GEMINI_ORACLE=1` or `[providers.gemini_search] enabled = true`.
        if matches!(
            std::env::var("KRILL_ENABLE_GEMINI_ORACLE")
                .ok()
                .as_deref()
                .map(str::trim),
            Some("1" | "true" | "TRUE" | "yes")
        ) {
            cfg.providers.gemini_search.enabled = true;
        }
        if let Some(gem_key) = std::env::var("GEMINI_API_KEY")
            .ok()
            .or_else(|| std::env::var("KRILL_GEMINI_API_KEY").ok())
            .or_else(|| read_secret_file("gemini.key"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            cfg.providers.gemini_search.api_key = Some(gem_key);
        }
        if let Some(gem_model) = std::env::var("KRILL_GEMINI_MODEL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            cfg.providers.gemini_search.model = gem_model;
        }
        if let Some(gem_limit) = std::env::var("KRILL_GEMINI_DAILY_LIMIT")
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
        {
            cfg.providers.gemini_search.daily_limit = gem_limit;
        }

        // Opt-in web engines add-on (DuckDuckGo/Bing/Mwmbl/Seznam/RightDAO), disabled by default.
        match std::env::var("KRILL_ENABLE_WEB_ENGINES").as_deref().map(str::trim) {
            Ok("1" | "true" | "TRUE" | "yes") => cfg.providers.web_engines.enabled = true,
            Ok("0" | "false" | "FALSE" | "no") => cfg.providers.web_engines.enabled = false,
            _ => {}
        }

        // Quick 1-line env plugin: `KRILL_PLUGIN_URL=http://127.0.0.1:9001/search`
        if let Some(plugin_url) = std::env::var("KRILL_PLUGIN_URL")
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
                let plugin_key = std::env::var("KRILL_PLUGIN_API_KEY")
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

    pub fn secrets_dir() -> Option<PathBuf> {
        ProjectDirs::from("dev", "krill", "krill").map(|d| d.config_dir().join("secrets"))
    }

    pub fn resolved_cache_dir(&self) -> PathBuf {
        if let Some(dir) = &self.general.cache_dir {
            return dir.clone();
        }
        ProjectDirs::from("dev", "krill", "krill")
            .map(|d| d.cache_dir().to_path_buf())
            .unwrap_or_else(|| std::env::temp_dir().join("krill-cache"))
    }
}

fn read_secret_file(filename: &str) -> Option<String> {
    let path = KrillConfig::secrets_dir()?.join(filename);
    std::fs::read_to_string(path).ok()
}
