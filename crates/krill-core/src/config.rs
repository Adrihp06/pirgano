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
            provider_timeout_ms: 2_000,
            cache_ttl_secs: 600,
            circuit_breaker_failures: 2,
            circuit_breaker_cooldown_secs: 60,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProvidersConfig {
    pub mosaic: MosaicConfig,
    pub marginalia: MarginaliaConfig,
    pub wikipedia: SimpleProviderConfig,
    pub wikivoyage: SimpleProviderConfig,
    pub wikinews: SimpleProviderConfig,
    pub osm: SimpleProviderConfig,
    pub github: SimpleProviderConfig,
    pub gdelt: SimpleProviderConfig,
    pub openalex: OpenAlexConfig,
    pub hackernews: SimpleProviderConfig,
    pub rss: RssProviderConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MosaicConfig {
    pub enabled: bool,
    pub base_url: String,
    pub search_index: Option<String>,
}

impl Default for MosaicConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            base_url: "https://mosaic.ows.eu/service/api".to_string(),
            search_index: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MarginaliaConfig {
    pub enabled: bool,
    pub base_url: String,
    pub api_key: String,
}

impl Default for MarginaliaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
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
                "https://es.euronews.com/rss".to_string(),
                "https://www.euronews.com/rss".to_string(),
                "https://feeds.bbci.co.uk/news/world/rss.xml".to_string(),
                "https://feeds.bbci.co.uk/mundo/rss.xml".to_string(),
                "https://feeds.elpais.com/mrss-s/pages/ep/site/elpais.com/portada".to_string(),
                "https://www.theguardian.com/world/rss".to_string(),
                "https://feeds.arstechnica.com/arstechnica/index".to_string(),
                "https://news.mit.edu/rss/topic/artificial-intelligence2".to_string(),
                "https://huggingface.co/blog/feed.xml".to_string(),
                "https://www.sciencedaily.com/rss/all.xml".to_string(),
                "https://www.nature.com/nature.rss".to_string(),
                "https://export.arxiv.org/rss/cs.AI".to_string(),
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
        if let Ok(mosaic_url) = std::env::var("KRILL_MOSAIC_URL") {
            cfg.providers.mosaic.base_url = mosaic_url;
        }
        if let Ok(marg_key) = std::env::var("KRILL_MARGINALIA_KEY") {
            cfg.providers.marginalia.api_key = marg_key;
        }

        Ok(cfg)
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
