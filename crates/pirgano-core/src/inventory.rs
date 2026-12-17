//! What this Pirgano install has: every provider, whether it is on, which key it needs and how to
//! turn it on. Shown by `pirgano config` and returned by `web_capabilities` so an agent (or a
//! person) can ask Pirgano what it can search and what is missing.

use crate::PirganoConfig;
use schemars::JsonSchema;
use serde::Serialize;
use std::path::PathBuf;

/// Whether a provider needs credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyNeed {
    /// Works without any key.
    None,
    /// Works without a key; a free key raises quotas or quality.
    Optional,
    /// Off until a key is set.
    Required,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ProviderStatus {
    pub name: &'static str,
    /// Searches it serves well, in plain words.
    pub what: &'static str,
    /// On for searches with the current config and keys.
    pub active: bool,
    pub key: KeyNeed,
    /// A key (or credentials) was found in the environment or the secrets directory.
    pub key_set: bool,
    /// How to turn it on (when off) or to add its key; empty when nothing is needed.
    pub how_to_enable: String,
}

/// Where Pirgano reads its configuration and keys.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ConfigPaths {
    /// The config file in use, if any (else built-in defaults).
    pub config_file: Option<PathBuf>,
    /// Where `pirgano setup` writes the config file.
    pub default_config_file: Option<PathBuf>,
    /// Key files (`ourrs.key`, `bluesky.key`...), one secret per file, mode 0600.
    pub secrets_dir: Option<PathBuf>,
    pub cache_dir: PathBuf,
}

impl ConfigPaths {
    pub fn resolve(cfg: &PirganoConfig, explicit: Option<&std::path::Path>) -> Self {
        let default_config_file = PirganoConfig::default_config_file();
        let config_file = explicit
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("PIRGANO_CONFIG").map(PathBuf::from))
            .or_else(|| default_config_file.clone())
            .filter(|p| p.exists());
        Self {
            config_file,
            default_config_file,
            secrets_dir: PirganoConfig::secrets_dir(),
            cache_dir: cfg.resolved_cache_dir(),
        }
    }
}

fn secret(file: &str, env: &str, url: &str) -> String {
    format!(
        "free key from {url}; put it in the secrets dir as `{file}` (`pirgano setup` does it) or set {env}"
    )
}

/// Every provider Pirgano knows, with its status under `cfg`.
pub fn providers(cfg: &PirganoConfig) -> Vec<ProviderStatus> {
    let p = &cfg.providers;
    let simple = |name: &'static str, what: &'static str, enabled: bool| ProviderStatus {
        name,
        what,
        active: enabled,
        key: KeyNeed::None,
        key_set: false,
        how_to_enable: if enabled {
            String::new()
        } else {
            format!("set `[providers.{name}] enabled = true`")
        },
    };
    let ourrs_key = p
        .ourrs
        .api_key
        .as_deref()
        .is_some_and(|k| !k.trim().is_empty());
    let bsky_key = p.bluesky.handle.is_some() && p.bluesky.app_password.is_some();
    let se_key = p.stackexchange.api_key.is_some();
    let marg_key = p.marginalia.has_personal_key();
    let hp_key = p.hotpepper.has_api_key();
    let gem_key = p.gemini_search.has_api_key();
    vec![
        ProviderStatus {
            name: "ourrs",
            what: "European Open Web Index: 1.4B web pages, the main general web source",
            active: p.ourrs.enabled && ourrs_key,
            key: KeyNeed::Required,
            key_set: ourrs_key,
            how_to_enable: if ourrs_key {
                String::new()
            } else {
                secret("ourrs.key", "OURRS_API_KEY", "https://ourrs.eu")
            },
        },
        ProviderStatus {
            name: "ourrs_conversations",
            what: "Forums, Q&A and reviews from the same index (uses the OURRS key)",
            active: p.ourrs.enabled && ourrs_key,
            key: KeyNeed::Required,
            key_set: ourrs_key,
            how_to_enable: if ourrs_key {
                String::new()
            } else {
                "comes with the OURRS key".into()
            },
        },
        simple(
            "domain_probe",
            "Checks a place's likely official site directly",
            true,
        ),
        ProviderStatus {
            name: "bluesky",
            what: "Bluesky posts and the articles they link (news, local and live topics)",
            active: p.bluesky.enabled && bsky_key,
            key: KeyNeed::Required,
            key_set: bsky_key,
            how_to_enable: if bsky_key {
                String::new()
            } else {
                "free app password from https://bsky.app/settings/app-passwords; put `handle:app-password` in the secrets dir as `bluesky.key` (`pirgano setup` does it) or set BLUESKY_HANDLE and BLUESKY_APP_PASSWORD".into()
            },
        },
        simple(
            "wikipedia",
            "Encyclopedia articles, any language",
            p.wikipedia.enabled,
        ),
        simple(
            "wikidata",
            "Structured facts: official sites, coordinates, identifiers",
            p.wikidata.enabled,
        ),
        simple(
            "osm",
            "OpenStreetMap places: address, hours, phone, website",
            p.osm.enabled,
        ),
        simple(
            "wikivoyage",
            "Travel guides for cities and regions",
            p.wikivoyage.enabled,
        ),
        simple("wikinews", "Open news archive", p.wikinews.enabled),
        simple(
            "heritage",
            "Official heritage registries (monuments)",
            p.heritage.enabled,
        ),
        simple(
            "japan_search",
            "Japanese cultural heritage",
            p.japan_search.enabled,
        ),
        ProviderStatus {
            name: "stackexchange",
            what: "Stack Overflow and other Q&A sites",
            active: p.stackexchange.enabled,
            key: KeyNeed::Optional,
            key_set: se_key,
            how_to_enable: if se_key {
                String::new()
            } else {
                format!(
                    "works without a key (300 requests/day); {}",
                    secret(
                        "stackexchange.key",
                        "STACKEXCHANGE_API_KEY",
                        "https://stackapps.com/apps/oauth/register"
                    )
                )
            },
        },
        simple("github", "Code repositories", p.github.enabled),
        simple(
            "official_docs",
            "Official software documentation indexes",
            p.official_docs.enabled,
        ),
        simple("mdn", "MDN web docs (JavaScript, CSS, HTTP)", p.mdn.enabled),
        simple(
            "releases",
            "Software release lines and support dates from endoflife.date",
            p.releases.enabled,
        ),
        simple(
            "medlineplus",
            "MedlinePlus.gov health topics (English and Spanish)",
            p.medlineplus.enabled,
        ),
        simple("devto", "DEV.to developer articles", p.devto.enabled),
        simple(
            "hackernews",
            "Hacker News discussions",
            p.hackernews.enabled,
        ),
        simple("lobsters", "Lobsters tech discussions", p.lobsters.enabled),
        simple("lemmy", "Lemmy communities", p.lemmy.enabled),
        simple("discourse", "Public Discourse forums", p.discourse.enabled),
        simple("mastodon", "Mastodon posts", p.mastodon.enabled),
        simple("gdelt", "Global news index", p.gdelt.enabled),
        simple(
            "rss",
            "Curated press, science and security feeds",
            p.rss.enabled,
        ),
        simple("openalex", "Scientific papers", p.openalex.enabled),
        simple("arxiv", "arXiv preprints", p.arxiv.enabled),
        simple("doaj", "Open access articles", p.doaj.enabled),
        simple(
            "clinicaltrials",
            "ClinicalTrials.gov study records",
            p.clinicaltrials.enabled,
        ),
        simple(
            "datacite",
            "Research datasets with DOIs",
            p.datacite.enabled,
        ),
        simple(
            "europepmc",
            "Europe PMC biomedical literature",
            p.europepmc.enabled,
        ),
        simple("crossref", "Publication metadata", p.crossref.enabled),
        simple("openlibrary", "Books", p.openlibrary.enabled),
        simple(
            "archive_org",
            "Internet Archive collections",
            p.archive_org.enabled,
        ),
        simple("ietf", "IETF RFCs and drafts", p.ietf.enabled),
        simple(
            "huggingface",
            "Hugging Face models and datasets",
            p.huggingface.enabled,
        ),
        simple("osv", "Open source vulnerabilities", p.osv.enabled),
        simple(
            "packages",
            "Package registries (crates, npm, PyPI...)",
            p.packages.enabled,
        ),
        ProviderStatus {
            name: "marginalia",
            what: "Independent small-web search engine",
            active: p.marginalia.enabled && marg_key,
            key: KeyNeed::Required,
            key_set: marg_key,
            how_to_enable: if marg_key {
                String::new()
            } else {
                secret(
                    "marginalia.key",
                    "MARGINALIA_API_KEY",
                    "https://about.marginalia-search.com/article/api/",
                )
            },
        },
        ProviderStatus {
            name: "hotpepper",
            what: "Restaurants in Japan",
            active: p.hotpepper.enabled && hp_key,
            key: KeyNeed::Required,
            key_set: hp_key,
            how_to_enable: if hp_key {
                String::new()
            } else {
                secret(
                    "hotpepper.key",
                    "HOTPEPPER_API_KEY",
                    "https://webservice.recruit.co.jp/register/",
                )
            },
        },
        ProviderStatus {
            name: "gemini_search",
            what: "Google Search through the Gemini API (a Google service; off by design)",
            active: p.gemini_search.enabled && gem_key,
            key: KeyNeed::Required,
            key_set: gem_key,
            how_to_enable: if p.gemini_search.enabled && gem_key {
                String::new()
            } else {
                "off by default so Pirgano stays independent of Google; to use it set PIRGANO_ENABLE_GEMINI_ORACLE=1 and a key in `gemini.key` or GEMINI_API_KEY".into()
            },
        },
        ProviderStatus {
            name: "mwmbl",
            what: "Mwmbl open non-profit web index (public API, no scraping)",
            active: p.web_engines.mwmbl.enabled,
            key: KeyNeed::None,
            key_set: false,
            how_to_enable: if p.web_engines.mwmbl.enabled {
                String::new()
            } else {
                "set `[providers.web_engines.mwmbl] enabled = true`".into()
            },
        },
        ProviderStatus {
            name: "web_engines",
            what: "Add-on: DuckDuckGo, Bing, Seznam and RightDAO result pages (scraped)",
            active: p.web_engines.enabled,
            key: KeyNeed::None,
            key_set: false,
            how_to_enable: if p.web_engines.enabled {
                String::new()
            } else {
                "off by default (these engines block or poison automated clients); turn on with `pirgano config enable web-engines` or PIRGANO_ENABLE_WEB_ENGINES=1".into()
            },
        },
        ProviderStatus {
            name: "bing_images",
            what: "Add-on: Bing Images results as links to third-party pages with unknown rights",
            active: p.bing_images.enabled,
            key: KeyNeed::None,
            key_set: false,
            how_to_enable: if p.bing_images.enabled {
                String::new()
            } else {
                "off by default (images link to third-party pages with unknown rights and results depend on the network); turn on with `pirgano config enable bing_images` or PIRGANO_ENABLE_BING_IMAGES=1".into()
            },
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_without_keys() {
        let ps = providers(&PirganoConfig::default());
        let get = |n: &str| ps.iter().find(|p| p.name == n).unwrap();
        assert!(!get("ourrs").active && get("ourrs").key == KeyNeed::Required);
        assert!(get("wikipedia").active);
        assert!(!get("web_engines").active, "web engines are off by default");
        assert!(
            get("web_engines")
                .how_to_enable
                .contains("PIRGANO_ENABLE_WEB_ENGINES")
        );
        assert!(
            !get("bing_images").active,
            "Bing Images is off by default"
        );
        assert!(
            get("bing_images")
                .how_to_enable
                .contains("PIRGANO_ENABLE_BING_IMAGES")
        );
        assert!(!get("gemini_search").active);
    }

    #[test]
    fn a_key_turns_ourrs_on() {
        let mut cfg = PirganoConfig::default();
        cfg.providers.ourrs.api_key = Some("k".into());
        let ps = providers(&cfg);
        let ourrs = ps.iter().find(|p| p.name == "ourrs").unwrap();
        assert!(ourrs.active && ourrs.key_set && ourrs.how_to_enable.is_empty());
    }
}
