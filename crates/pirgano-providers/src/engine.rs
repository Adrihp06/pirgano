use crate::circuit::CircuitBreaker;
use crate::geocode::{ReverseGeocoder, TownHint, localize_engine_query, new_nominatim_limiter};
use crate::latency::{Coalescer, Productivity};
use crate::providers::archive_org::ArchiveOrgProvider;
use crate::providers::arxiv::ArxivProvider;
use crate::providers::bluesky::BlueskyProvider;
use crate::providers::crossref::CrossrefProvider;
use crate::providers::devto::DevToProvider;
use crate::providers::discourse::DiscourseProvider;
use crate::providers::domain_probe::DomainProbeProvider;
use crate::providers::gdelt::GdeltProvider;
use crate::providers::gemini_search::GeminiSearchProvider;
use crate::providers::github::GitHubProvider;
use crate::providers::hackernews::HackerNewsProvider;
use crate::providers::heritage::HeritageProvider;
use crate::providers::hotpepper::HotPepperProvider;
use crate::providers::http_plugin::HttpPluginProvider;
use crate::providers::huggingface::HuggingFaceProvider;
use crate::providers::ietf::IetfProvider;
use crate::providers::japan_search::JapanSearchProvider;
use crate::providers::lemmy::LemmyProvider;
use crate::providers::lobsters::LobstersProvider;
use crate::providers::marginalia::MarginaliaProvider;
use crate::providers::mastodon::MastodonProvider;
use crate::providers::mdn::MdnProvider;
use crate::providers::openalex::OpenAlexProvider;
use crate::providers::openlibrary::OpenLibraryProvider;
use crate::providers::osm::OsmNominatimProvider;
use crate::providers::osv::OsvProvider;
use crate::providers::ourrs::{
    OurrsConversationsProvider, OurrsProvider, new_shared_ourrs_limiter,
};
use crate::providers::packages::PackagesProvider;
use crate::providers::rss::RssProvider;
use crate::providers::stackexchange::StackExchangeProvider;
use crate::providers::wikidata::WikidataProvider;
use crate::providers::wikinews::WikinewsProvider;
use crate::providers::wikipedia::WikipediaProvider;
use crate::providers::wikivoyage::WikivoyageProvider;
use crate::providers::{ProviderQuery, RawHit, SearchProvider, strip_search_operators};
use crate::router::route_providers;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use futures::stream::{FuturesUnordered, StreamExt};
use pirgano_core::tokens::detect_language;
use pirgano_core::url_norm::{domain_matches_filter, extract_domain, normalize_url};
use pirgano_core::{
    CapabilitiesResponse, PirganoConfig, PirganoError, ProviderCapability, ProviderStat, Result,
    SearchHit, SearchRequest, SearchResponse, SourceTrust,
};
use pirgano_fetch::CacheStore;
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tracing::debug;

#[derive(Clone)]
pub struct SearchEngine {
    cfg: Arc<PirganoConfig>,
    cache: CacheStore,
    providers: Arc<Vec<Arc<dyn SearchProvider>>>,
    wikidata: Option<Arc<WikidataProvider>>,
    document_osm: Option<Arc<OsmNominatimProvider>>,
    breaker: Arc<CircuitBreaker>,
    /// Town lookup at `near` for Places searches (`[providers.reverse_geocode]`).
    geocoder: Option<Arc<ReverseGeocoder>>,
    /// Stable digest of the registered provider set and the config that shapes provider
    /// selection. Part of the search cache key, so toggling providers never serves a stale hit.
    provider_fingerprint: Arc<str>,
    /// `PIRGANO_RECORD_DIR`: each search writes its fusion inputs here for `pirgano replay`.
    record_dir: Option<std::path::PathBuf>,
    inflight: Arc<Coalescer>,
    productivity: Arc<Productivity>,
}

#[derive(Debug, Clone)]
pub struct StreamedBatch {
    pub provider: String,
    pub hits: Vec<SearchHit>,
    pub stat: ProviderStat,
}

impl SearchEngine {
    pub fn new(cfg: Arc<PirganoConfig>, cache: CacheStore) -> Result<Self> {
        let client = Self::provider_client(&cfg)?;
        let mut providers: Vec<Arc<dyn SearchProvider>> = Vec::new();
        if cfg.providers.ourrs.enabled && cfg.providers.ourrs.has_api_key() {
            let shared_limiter = new_shared_ourrs_limiter();
            providers.push(Arc::new(OurrsProvider::new(
                client.clone(),
                cfg.providers.ourrs.clone(),
                shared_limiter.clone(),
            )));
            providers.push(Arc::new(OurrsConversationsProvider::new(
                client.clone(),
                cfg.providers.ourrs.clone(),
                shared_limiter,
            )));
        }
        if cfg.providers.marginalia.enabled && cfg.providers.marginalia.has_personal_key() {
            providers.push(Arc::new(MarginaliaProvider::new(
                client.clone(),
                cfg.providers.marginalia.clone(),
            )));
        }
        // Fixed API endpoints. Do not follow redirects with queries or keys.
        let direct = Client::builder()
            .user_agent(&cfg.general.user_agent)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_millis(
                cfg.search.provider_timeout_ms.max(4_000),
            ))
            .build()
            .map_err(|e| PirganoError::Http(format!("catalogue client: {e}")))?;
        let mut wikidata_provider: Option<Arc<WikidataProvider>> = None;
        if cfg.providers.wikidata.enabled {
            let wd = Arc::new(
                WikidataProvider::new(direct.clone()).with_variants(cfg.search.query_variants),
            );
            wikidata_provider = Some(wd.clone());
            providers.push(wd);
        }
        if cfg.providers.wikipedia.enabled {
            providers.push(Arc::new(
                WikipediaProvider::new(direct.clone()).with_variants(cfg.search.query_variants),
            ));
        }
        if cfg.providers.wikivoyage.enabled {
            providers.push(Arc::new(
                WikivoyageProvider::new(direct.clone()).with_variants(cfg.search.query_variants),
            ));
        }
        if cfg.providers.wikinews.enabled {
            providers.push(Arc::new(WikinewsProvider::new(direct.clone())));
        }
        // Forward and reverse geocoding share both the rate limit and Retry-After.
        let nominatim = Arc::new(crate::providers::budget::RequestBudget::with_limiter(
            "osm",
            new_nominatim_limiter(),
        ));
        let document_osm = cfg.providers.osm.enabled.then(|| {
            Arc::new(OsmNominatimProvider::with_nominatim_budget(
                direct.clone(),
                nominatim.clone(),
            ))
        });
        if let Some(osm) = &document_osm {
            providers.push(osm.clone());
        }
        let geocoder = cfg.providers.reverse_geocode.enabled.then(|| {
            Arc::new(ReverseGeocoder::with_budget(
                direct.clone(),
                nominatim,
                cache.clone(),
                cfg.providers.reverse_geocode.clone(),
            ))
        });
        if cfg.providers.stackexchange.enabled {
            providers.push(Arc::new(StackExchangeProvider::new(
                direct.clone(),
                cfg.providers.stackexchange.clone(),
            )));
        }
        if cfg.providers.official_docs.enabled {
            providers.push(Arc::new(crate::providers::official_docs::OfficialDocs(
                pirgano_fetch::Fetcher::new(cfg.clone(), cache.clone())?,
            )));
        }
        if cfg.providers.releases.enabled {
            providers.push(Arc::new(crate::providers::releases::Releases::new(
                direct.clone(),
                cache.clone(),
            )));
        }
        if cfg.providers.medlineplus.enabled {
            providers.push(Arc::new(crate::providers::medlineplus::MedlinePlus::new(
                direct.clone(),
                cache.clone(),
            )));
        }
        if cfg.providers.mdn.enabled {
            providers.push(Arc::new(MdnProvider::new(direct.clone())));
        }
        if cfg.providers.github.enabled {
            providers.push(Arc::new(
                GitHubProvider::new(direct.clone()).with_variants(cfg.search.query_variants),
            ));
        }
        if cfg.providers.gdelt.enabled {
            providers.push(Arc::new(GdeltProvider::new(direct.clone())));
        }
        if cfg.providers.openalex.enabled {
            providers.push(Arc::new(
                OpenAlexProvider::new(direct.clone(), cfg.providers.openalex.clone())
                    .with_variants(cfg.search.query_variants),
            ));
        }
        if cfg.providers.hackernews.enabled {
            providers.push(Arc::new(
                HackerNewsProvider::new(direct.clone()).with_variants(cfg.search.query_variants),
            ));
        }
        if cfg.providers.rss.enabled {
            providers.push(Arc::new(RssProvider::new(
                client.clone(),
                cfg.providers.rss.clone(),
                cache.clone(),
            )));
        }
        if cfg.providers.lemmy.enabled {
            providers.push(Arc::new(LemmyProvider::new(
                client.clone(),
                cfg.providers.lemmy.clone(),
            )));
        }
        if cfg.providers.discourse.enabled {
            providers.push(Arc::new(DiscourseProvider::new(
                client.clone(),
                cfg.providers.discourse.clone(),
            )));
        }
        if cfg.providers.bluesky.enabled && cfg.providers.bluesky.has_credentials() {
            providers.push(Arc::new(BlueskyProvider::new(
                client.clone(),
                cfg.providers.bluesky.clone(),
            )));
        }
        if cfg.providers.devto.enabled {
            providers.push(Arc::new(DevToProvider::new(client.clone())));
        }
        if cfg.providers.archive_org.enabled {
            providers.push(Arc::new(ArchiveOrgProvider::new(client.clone())));
        }
        if cfg.providers.japan_search.enabled {
            providers.push(Arc::new(JapanSearchProvider::new(client.clone())));
        }
        if cfg.providers.hotpepper.enabled && cfg.providers.hotpepper.has_api_key() {
            providers.push(Arc::new(HotPepperProvider::new(
                client.clone(),
                cfg.providers.hotpepper.clone(),
            )));
        }
        if cfg.providers.lobsters.enabled {
            providers.push(Arc::new(LobstersProvider::new(
                client.clone(),
                cache.clone(),
            )));
        }
        if cfg.providers.mastodon.enabled {
            providers.push(Arc::new(MastodonProvider::new(
                client.clone(),
                cfg.providers.mastodon.clone(),
            )));
        }
        if cfg.providers.ietf.enabled {
            providers.push(Arc::new(IetfProvider::new(client.clone())));
        }
        if cfg.providers.huggingface.enabled {
            providers.push(Arc::new(HuggingFaceProvider::new(client.clone())));
        }
        if cfg.providers.osv.enabled {
            providers.push(Arc::new(OsvProvider::new(client.clone())));
        }
        if cfg.providers.packages.enabled {
            providers.push(Arc::new(PackagesProvider::new(client.clone())));
        }
        if cfg.providers.arxiv.enabled {
            providers.push(Arc::new(ArxivProvider::new(client.clone())));
        }
        if cfg.providers.crossref.enabled {
            providers.push(Arc::new(CrossrefProvider::new(
                client.clone(),
                &cfg.providers.openalex,
            )));
        }
        providers.extend(crate::providers::literature::enabled(
            &cfg.providers,
            &client,
        ));
        if cfg.providers.openlibrary.enabled {
            providers.push(Arc::new(OpenLibraryProvider::new(client.clone())));
        }
        if cfg.providers.heritage.enabled {
            providers.push(Arc::new(HeritageProvider::new(client.clone())));
        }
        providers.push(Arc::new(DomainProbeProvider::new(client.clone())));
        if cfg.providers.gemini_search.enabled && cfg.providers.gemini_search.has_api_key() {
            providers.push(Arc::new(GeminiSearchProvider::new(
                client.clone(),
                cfg.providers.gemini_search.clone(),
            )));
        }
        #[cfg(feature = "web-engines")]
        providers.extend(crate::providers::web_engines::build_providers(
            &client,
            &cfg.providers.web_engines,
        ));
        #[cfg(feature = "web-engines")]
        crate::providers::social::register(&mut providers, &cfg, &cache)?;
        #[cfg(feature = "web-engines")]
        crate::providers::domain_search::register(&mut providers, &cfg);
        for plugin in &cfg.providers.http_plugins {
            if plugin.enabled && !plugin.url.trim().is_empty() {
                providers.push(Arc::new(HttpPluginProvider::new(
                    client.clone(),
                    plugin.clone(),
                )));
            }
        }

        Ok(Self::from_parts(
            cfg,
            cache,
            providers,
            wikidata_provider,
            document_osm,
            geocoder,
            crate::replay::record_dir_from_env(),
        ))
    }

    fn provider_client(cfg: &PirganoConfig) -> Result<Client> {
        Client::builder()
            .timeout(Duration::from_millis(
                cfg.search.provider_timeout_ms.max(4_000) + 1_500,
            ))
            .user_agent(&cfg.general.user_agent)
            .build()
            .map_err(|e| PirganoError::Http(format!("provider http client: {e}")))
    }

    /// Build just the explicitly selected web add-on. No federated providers,
    /// geocoder, external credential plugins or ambient replay directory.
    #[cfg(feature = "web-engines")]
    pub fn web_only(cfg: Arc<PirganoConfig>, cache: CacheStore) -> Result<Self> {
        let client = Self::provider_client(&cfg)?;
        let mut providers =
            crate::providers::web_engines::build_providers(&client, &cfg.providers.web_engines);
        // Even with every index disabled, explicit social providers can read public pages.
        crate::providers::social::register(&mut providers, &cfg, &cache)?;
        #[cfg(feature = "web-engines")]
        crate::providers::domain_search::register(&mut providers, &cfg);
        Ok(Self::from_parts(
            cfg, cache, providers, None, None, None, None,
        ))
    }

    fn from_parts(
        cfg: Arc<PirganoConfig>,
        cache: CacheStore,
        providers: Vec<Arc<dyn SearchProvider>>,
        wikidata_provider: Option<Arc<WikidataProvider>>,
        document_osm: Option<Arc<OsmNominatimProvider>>,
        geocoder: Option<Arc<ReverseGeocoder>>,
        record_dir: Option<std::path::PathBuf>,
    ) -> Self {
        let breaker = Arc::new(CircuitBreaker::new(
            cfg.search.circuit_breaker_failures,
            cfg.search.circuit_breaker_cooldown_secs,
        ));

        let names: Vec<&str> = providers.iter().map(|p| p.name()).collect();
        let provider_fingerprint: Arc<str> = provider_fingerprint(&names, &cfg).into();

        Self {
            cfg,
            cache,
            record_dir,
            provider_fingerprint,
            providers: Arc::new(providers),
            wikidata: wikidata_provider,
            document_osm,
            breaker,
            geocoder,
            inflight: Arc::default(),
            productivity: Arc::default(),
        }
    }

    pub async fn document_place(
        &self,
        entity: &str,
        locality: &str,
    ) -> Option<Result<pirgano_core::DocumentPlaceLookup>> {
        let osm = self.document_osm.as_ref()?;
        Some(osm.document_place(entity, locality).await)
    }

    pub fn available_providers(&self) -> Vec<&'static str> {
        self.providers.iter().map(|p| p.name()).collect()
    }

    /// Unknown or explicitly excluded providers cannot opt a local search into network I/O.
    pub fn social_local_only(&self, requested: &[String], excluded: &[String]) -> bool {
        if !requested
            .iter()
            .any(|p| p.eq_ignore_ascii_case("social_local"))
        {
            return false;
        }
        let selected = route_providers(
            &[],
            pirgano_core::SearchCategory::Auto,
            pirgano_core::Freshness::Any,
            requested,
            excluded,
            &self.available_providers(),
            &[],
        );
        selected.iter().all(|p| p == "social_local")
    }

    pub fn capabilities(&self) -> CapabilitiesResponse {
        let providers = self
            .providers
            .iter()
            .map(|p| {
                let name = p.name();
                let specialty = match name {
                    "osm" => "Local POIs, businesses, parks, monuments via Photon fuzzy OSM + OSM 0.6 tags (address, opening_hours, phone, official website, verified Wikipedia link)",
                    "wikivoyage" => "Multilingual city & region travel guides (transport, districts, sights, food)",
                    "wikipedia" => "Multilingual encyclopedic reference & entities",
                    "openalex" => "Scientific & medical papers (aggregates arXiv, PubMed, Crossref, journals)",
                    "github" => "Open-source repositories, SDKs, code frameworks",
                    "people" => "Experimental, explicit only. Public profile links from HTML indexes. Supply one domain in allow_domains. Identity is unverified.",
                    "discussions" => "Experimental, explicit only. Find indexed forum threads on one domain in allow_domains.",
                    "pages" => "Experimental, explicit only. Find indexed pages on a single site specified in allow_domains.",
                    "social_local" => "Explicit only: offline FTS5 search over social pages previously discovered in this profile",
                    "youtube" => "Explicit only: permitted @channel or video pages, optional indexed keyword search",
                    "tiktok" => "Explicit only: public @handle, video URL or best-effort keyword search",
                    "instagram" => "Explicit only: permitted pages or indexed posts/reels. Direct reads may be disallowed by robots.txt",
                    "reddit" => "Explicit only: indexed threads or permitted public Reddit pages. Direct reads may be disallowed by robots.txt",
                    "hackernews" => "Live tech, AI, and engineering discussions",
                    "rss" => "Curated real-time press, science & security feeds (BBC, Guardian, El Pais, elDiario.es, RTVE, Euronews, France24, DW, Agencia SINC, Xataka, Ars Technica, Nature, Schneier, BleepingComputer, Krebs, CISA, MIT AI, HF Blog)",
                    "lobsters" => "Lobsters high-signal engineering & security aggregator (0 EUR, zero key): hottest/newest/tag JSON feeds",
                    "mastodon" => "Fediverse / Mastodon public hashtag timelines (0 EUR, zero key): promotes external news cards on News queries",
                    "ietf" => "Official IETF Datatracker API (0 EUR, zero key): RFCs & Internet-Drafts (TLS, PQC, HTTP, DNS, OAuth)",
                    "huggingface" => "Hugging Face Hub API (0 EUR, zero key): Daily AI Papers & top models by downloads",
                    "osv" => "OSV.dev Open Source Vulnerability DB (0 EUR, zero key): direct CVE/GHSA/RUSTSEC lookup & package advisories",
                    "packages" => "Developer package registries (0 EUR, zero key): crates.io (Rust), npm (JS/TS), and PyPI (Python)",
                    "arxiv" => "Official arXiv Atom Search API (0 EUR, zero key): CS, cryptography, AI, physics & math preprints",
                    "doaj" => "Open access articles",
"clinicaltrials" => "ClinicalTrials.gov study records",
"datacite" => "Research datasets with DOIs",
"europepmc" => "Europe PMC biomedical literature",
"crossref" => "Official Crossref Works API (0 EUR, zero key): peer-reviewed DOIs, journals, citations & abstracts",
                    "openlibrary" => "Internet Archive Open Library API (0 EUR, zero key): books, authors & bibliography",
                    "heritage" => "Wikimedia Commons (text + 500m geosearch) & regional open heritage registers in native languages (Catalunya Medieval, Enciclopèdia Catalana / Catalunya Romànica, Docomomo Ibérico, All About Portugal, Patrimonio Galego, Sorapedia Euskadi, Scotland's Churches Trust, The Megalithic Portal, BeWeB Italia; plus HES/NHLE/SIPA/DGPC/Mérimée/IPAC via Wikidata)",
                    "gdelt" => "Global real-time news index",
                    "ourrs" => "European Open Web Index (1.4B+ web pages via /api/public/v1/search). Native syntax: \"exact phrase\", +required (extra unmatched words are dropped unless prefixed with +), -excluded, title:value, host:domain.tld (unknown fields return 0 hits), singular != plural.",
                    "ourrs_conversations" => "Forums, Q&A, reviews, and community threads indexed in the European Open Web Index (/api/public/v1/conversations, shares OURRS free key)",
                    "wikidata" => "CC0 structured entity graph: verified official websites (P856), coordinates (P625), and multilingual Wikipedia sitelinks for municipalities, museums, monuments, and organizations",
                    "stackexchange" => "Stack Exchange Q&A across Stack Overflow, Travel, Outdoors, Expatriates, Cooking, and SuperUser (300/day free keyless with auto-pacing, 10k/day with free StackApps key)",
                    "official_docs" => "Local keyword search over official software documentation indexes",
                    "releases" => "Release lines, LTS and support dates from the endoflife.date catalogue",
                    "medlineplus" => "Opt-in MedlinePlus.gov health topics from the National Library of Medicine (English and Spanish)",
                    "mdn" => "Official MDN Web Docs reference for JavaScript, TypeScript, Web APIs, HTTP, CSS, HTML, WASM",
                    "lemmy" => "Open-source federated Reddit alternative (ActivityPub / Lemmy v3 API, 0 EUR, zero key): community posts & discussions",
                    "discourse" => "Generic public Discourse forums (/search.json, 0 EUR, zero key): OSM community, Rust, Python + configurable extra_hosts",
                    "bluesky" => "Bluesky AT Protocol real-time social search (0 EUR with free account App Password): strong coverage in Japan, UK, Europe & live local tips",
                    "devto" => "DEV.to developer community articles & tutorials (0 EUR, zero key)",
                    "archive_org" => "Internet Archive 100M+ books, travel guides, local histories & cultural archives (0 EUR, zero key)",
                    "japan_search" => "Japan Search official jps-cross REST API (30M+ Japanese shrines, temples, gardens & cultural properties with coordinates, 0 EUR, zero key)",
                    "hotpepper" => "Recruit HotPepper Gourmet official API for Japan dining/cafes/izakayas with lat/lng, opening hours & URLs (0 EUR with free Recruit key)",
                    "domain_probe" => "Sovereign 0-EUR official-website domain-slug probe (2nd-pass rescue for Places without prose hits; SSRF-safe, parked-domain filtered)",
                    "gemini_search" => "Official Google Gemini API Grounding with Google Search (opt-in via GEMINI_API_KEY or secrets/gemini.key, daily cap default 450 RPD, 0-byte HEAD redirect resolution & RRF priority)",
                    "marginalia" => "Independent non-commercial text web & technical blogs (requires personal free API key)",
                    "duckduckgo" => "Opt-in web engines add-on: DuckDuckGo HTML results fetched directly (no key, no Docker); general web discovery",
                    "web_engines" => "Opt-in web engines add-on (pooled): DuckDuckGo, Bing, RightDAO and Seznam (no key, no Docker); one engine per query by default, with paced fallbacks and configurable parallelism",
                    "bing" => "Opt-in web engines add-on: Bing web results fetched directly (no key, no Docker); explicit or all-mode only",
                    "mwmbl" => "Mwmbl open non-profit web index via its public JSON API (no key, on by default); general, tech and travel searches",
                    "seznam" => "Opt-in web engines add-on: Seznam.cz results fetched directly (no key); strong Czech and Central European coverage",
                    "rightdao" => "Opt-in web engines add-on: RightDAO independent HTML index (no key)",
                    "wikinews" => "Open multilingual news archive",
                    _ => "Custom HTTP plugin or open search provider",
                };
                let health = if self.breaker.allow(name) {
                    "ok"
                } else {
                    "circuit_open"
                };
                ProviderCapability {
                    name: name.to_string(),
                    specialty: specialty.to_string(),
                    health: health.to_string(),
                }
            })
            .collect();

        CapabilitiesResponse {
            version: env!("CARGO_PKG_VERSION").to_string(),
            categories: vec![
                "auto".into(),
                "places".into(),
                "travel".into(),
                "general".into(),
                "tech".into(),
                "academic".into(),
                "news".into(),
                "all".into(),
            ],
            rerank_modes: vec!["fast".into(), "balanced".into(), "precision".into(), "auto".into()],
            providers,
            agent_guidance: concat!(
                "AI-FIRST PLAYBOOK FOR PIRGANO:\n",
                "1) TOOL SELECTION:\n",
                "   - `web_search`: Fast federated discovery returning URLs, snippets, `entity_match` (0..1), and structured `place` facts (`website`, `opening_hours`, `phone`, `wikidata`, `wikipedia`, `distance_km`). Set `fetch_top: 1..=3` (+ `follow_place_links: true` for places) to search AND read top pages in 1 call.\n",
                "   - `web_fetch`: Clean Markdown/Text/PDF extraction for known URLs. Use `follow_place_links: true` on official business/venue websites to auto-crawl up to 3 internal hours/visit/access/about subpages and return `opening_hours_hints[]` + clean `images[]`. Use `query: \"...\"` on long docs to rerank chunks instead of blind truncation. Wikipedia URLs auto-use the fast Wikipedia Action API.\n",
                "   - `web_research`: Multi-source research with speculative fetch, BM25F/model2vec reranking, and exact `max_tokens` packing.\n",
                "   - `web_map`: Discover URLs on a domain via `/llms.txt`, `/robots.txt`, `/sitemap.xml`, or Common Crawl CDX.\n",
                "   - `web_images`: Images from Openverse, Wikimedia Commons and NASA with license and credit metadata. Verify the source before reuse.\n",
                "2) GOLDEN RULES FOR `category: \"places\"` (local POIs, venues, monuments):\n",
                "   - ALWAYS pass `category: \"places\"` + `near: {lat, lon, radius_km}` (e.g. 5.0) when coordinates are known; omit `lang` so script + coordinate auto-detection picks the local Wikipedia/Wikidata/registry edition.\n",
                "   - NATIVE-LANGUAGE RULE: Write the place name and locality in the local language of the country/region where it is located (e.g. French in France `\"Église Saint-Sulpice Paris\"`, Italian in Italy, German in Germany/Austria, Portuguese in Portugal, Japanese in Japan, Catalan/Galician/Basque/Spanish in Spain). Local Wikipedia editions (`fr.wikipedia`, `de.wikipedia`, `it.wikipedia`, `pt.wikipedia`, `ca.wikipedia`, `ja.wikipedia`) have far more entries than translated names.\n",
                "   - Send 1-2 short queries: `\"<Name> <Town>\"` (avoid redundant country suffixes or repeating the town name).\n",
                "   - SAME-SCRIPT RULE: Never mix English and CJK/Japanese in one query (send `\"忍路環状列石 小樽市\"`, NOT `\"Oshoro Stone Circle 小樽市\"`).\n",
                "   - CONFIDENCE GATE: Use hits with `entity_match >= 0.60` (`>= 0.85` & `distance_km <= 0.3` for auto-prefilling `place.website` / `place.opening_hours`). Treat `< 0.50` as weak/unrelated.\n",
                "   - SOURCE ORDER: Read `place.website` and `place.wikipedia` first; treat raw `openstreetmap.org` / `wikidata.org` URLs as structured metadata carriers rather than prose pages.\n",
                "3) VERTICALS: `places` (OSM+Wikidata+Wikipedia+OURRS+JapanSearch+HotPepper), `travel` (+Wikivoyage+Travel/Outdoors SE+Lemmy+Bluesky+Discourse), `tech` (GitHub+HN+SO+Discourse+DEV.to+MDN+Lemmy+OURRS), `news` (RSS+GDELT+Bluesky+HN), `academic` (OpenAlex+Archive.org+Wikipedia).\n",
                "4) OURRS NATIVE SYNTAX (preserved for OURRS, auto-stripped for OSM/Wiki): `\"exact phrase\"`, `+required`, `-excluded`, `title:value`, `host:domain.tld` (never invent unknown `field:` prefixes)."
            ).to_string(),
        }
    }

    pub async fn search(&self, req: &SearchRequest) -> SearchResponse {
        self.search_with_cache_status(req).await.0
    }

    /// Same search contract, with an explicit persistent/in-memory result-cache hit indicator.
    pub async fn search_with_cache_status(&self, req: &SearchRequest) -> (SearchResponse, bool) {
        let start = Instant::now();
        let queries = normalize_queries(&req.queries);
        let text_lang = detect_language(&queries.join(" "));
        let lang = req
            .lang
            .clone()
            .unwrap_or_else(|| resolve_effective_lang(&text_lang, req.category, req.near));

        let valid_scope =
            pirgano_core::url_norm::valid_domain_filters(&req.allow_domains, &req.deny_domains);
        if queries.is_empty() || !valid_scope {
            return (
                SearchResponse {
                    queries,
                    detected_lang: lang,
                    results: Vec::new(),
                    provider_stats: Vec::new(),
                    agent_hints: vec![if !valid_scope {
                        "Use bare host names in allow_domains and deny_domains. Omit schemes, ports, paths and wildcards.".into()
                    } else {
                        "Provide at least one non-empty query in `queries`.".into()
                    }],
                    fetched_pages: Vec::new(),
                    formatted: None,
                    latency_ms: 0,
                    source_trust: SourceTrust::UntrustedWeb,
                },
                false,
            );
        }

        // Check search cache. A time-budgeted search may use the full answer, never the
        // other way round: its own answer may be cut short, so it has its own key.
        let full_key = build_cache_key(&queries, req, &lang, &self.provider_fingerprint);
        let cache_key = match time_budget(req) {
            Some(cap) => format!("{full_key}:t{}", cap.as_millis()),
            None => full_key.clone(),
        };
        let cache_enabled = self.cfg.search.cache_ttl_secs > 0
            && !crate::router::requests_social(&req.providers)
            && !crate::router::requests_scoped(&req.providers);
        let mut cached = if cache_enabled {
            self.cache.get_kv(&full_key).await
        } else {
            None
        };
        if cache_enabled && cached.is_none() && cache_key != full_key {
            cached = self.cache.get_kv(&cache_key).await;
        }
        if let Some(cached_json) = cached {
            if let Ok(mut cached) = serde_json::from_str::<SearchResponse>(&cached_json) {
                cached.latency_ms = start.elapsed().as_millis() as u64;
                metrics::counter!("pirgano_search_cache_hits_total").increment(1);
                return (cached, true);
            }
        }
        metrics::counter!("pirgano_search_cache_misses_total").increment(1);

        // Include the exact input (even sub-metre coordinates and explicit language)
        // when sharing work. The optional persistent cache uses rounded positions.
        let key = hex::encode(Sha256::digest(
            serde_json::to_vec(req).expect("serializable SearchRequest"),
        ));
        let cell = self.inflight.join(&key);
        let mut resp = cell
            .get_or_init(|| {
                Box::pin(self.search_uncached(req, queries, lang, cache_key.clone(), start))
            })
            .await
            .clone();
        resp.latency_ms = start.elapsed().as_millis() as u64;
        (resp, false)
    }

    async fn search_uncached(
        &self,
        req: &SearchRequest,
        queries: Vec<String>,
        lang: String,
        cache_key: String,
        start: Instant,
    ) -> SearchResponse {
        // Coalescing and cache hits happen before admission. Only a caller that
        // explicitly opts into batch throughput may wait outside the provider budget.
        let start = if req.batch
            && matches!(req.category, pirgano_core::SearchCategory::Places)
            && time_budget(req).is_none()
            && req.providers.is_empty()
            && !req
                .exclude_providers
                .iter()
                .any(|s| s.eq_ignore_ascii_case("web_engines"))
            && self.cfg.providers.web_engines.enabled
            && let Some(web) = self.providers.iter().find(|p| p.name() == "web_engines")
        {
            let wait = if req.near.is_some() && self.geocoder.is_some() {
                self.cfg.providers.reverse_geocode.engine_wait_ms
            } else {
                0
            };
            web.pace_places_batch(Duration::from_millis(wait)).await;
            Instant::now()
        } else {
            start
        };
        let town_lookup = self.start_town_lookup(req, &lang);
        let configured =
            self.cfg
                .search
                .budget_for(req.category)
                .map(|(max_ms, grace_ms, early)| SearchBudget {
                    deadline: start + Duration::from_millis(max_ms),
                    grace: Duration::from_millis(grace_ms),
                    early_exit: early,
                    extension: self.cfg.search.extension_for(req.category).map(
                        |(ms, providers)| (start + Duration::from_millis(max_ms + ms), providers),
                    ),
                });
        let cap = time_budget(req).map(|d| start + d);
        let grace = Duration::from_millis(self.cfg.search.grace_ms);
        let budget = cap_budget(configured, cap, grace);
        let (mut rx, spawned) = self.spawn_federated(
            &queries,
            req,
            &lang,
            town_lookup.clone(),
            budget.as_ref().map(|b| b.deadline),
        );

        let mut all_batches: Vec<(String, Vec<RawHit>)> = Vec::new();
        let mut stats: Vec<ProviderStat> = Vec::new();

        // Learned preferences never override an explicit provider list, and leave Places
        // alone (its sources are sparse but valuable).
        let places = matches!(req.category, pirgano_core::SearchCategory::Places);
        let unfiltered = req.allow_domains.is_empty()
            && req.deny_domains.is_empty()
            && req.min_entity_match.is_none()
            && req.max_per_domain.is_none()
            && !req.require_dated
            && req.freshness == pirgano_core::Freshness::Any;
        let adaptive = req.providers.is_empty()
            && req.exclude_providers.is_empty()
            && !places
            && unfiltered
            && lang.len() <= 12;
        let scope = format!("{:?}|{lang}", req.category);
        let hints = WaitHints {
            skip_wait: if adaptive {
                self.productivity.skip_wait(&scope, &spawned)
            } else {
                HashSet::new()
            },
            // Only a caller who asked for speed trades the slower providers for it.
            enough: (cap.is_some() && adaptive).then_some(req.max_results),
            grace,
        };
        let (batches, late) = collect_batches(&mut rx, &spawned, budget.as_ref(), &hints).await;
        // Late providers keep running in the background until their next batch finds the
        // receiver gone; they never hold the response.
        drop(rx);
        for batch in batches {
            // Short budgets and freshness filters cause empties that say nothing about a provider.
            if adaptive && cap.is_none() {
                match batch.stat.status.as_str() {
                    "ok" => self
                        .productivity
                        .record(&scope, &batch.provider, batch.has_hits()),
                    "timeout" => self.productivity.record(&scope, &batch.provider, false),
                    _ => {}
                }
            }
            stats.push(batch.stat);
            all_batches.extend(fusion_lists(batch.provider, batch.raw_hits, batch.lists));
        }
        let elapsed_ms = start.elapsed().as_millis() as u64;
        for name in &late {
            metrics::counter!("pirgano_provider_requests_total", "provider" => name.clone(), "status" => "late").increment(1);
            stats.push(ProviderStat {
                provider: name.clone(),
                status: "late".to_string(),
                hits: 0,
                latency_ms: elapsed_ms,
                error: Some(format!(
                    "still running at the {elapsed_ms}ms search budget; dropped"
                )),
                served_by: Vec::new(),
            });
        }
        // Without a budget: bounded by the geocoder budget, and normally resolved long before
        // the providers end. With one: a lookup still queued for Nominatim gets at most the
        // grace period, never past the deadline (it goes on in the background and is cached).
        let town = match &budget {
            Some(b) => {
                let left = b
                    .deadline
                    .saturating_duration_since(Instant::now())
                    .min(b.grace);
                tokio::time::timeout(left, town_lookup).await.ok().flatten()
            }
            None => town_lookup.await,
        };
        let town_names: Vec<String> = town
            .as_deref()
            .map(|t| t.names().into_iter().map(String::from).collect())
            .unwrap_or_default();

        let has_post_filters = req.freshness != pirgano_core::Freshness::Any
            || req.max_per_domain.is_some()
            || req.min_entity_match.is_some()
            || req.require_dated
            || matches!(req.category, pirgano_core::SearchCategory::Places);
        let pre_limit = if has_post_filters {
            req.max_results.saturating_mul(4).max(40)
        } else {
            req.max_results
        };
        let fusion = self.cfg.search.fusion_for(req.category);
        let mut results = fuse_rrf_with_town(
            &all_batches,
            &queries,
            req.category,
            req.near,
            &req.allow_domains,
            &req.deny_domains,
            pre_limit,
            &town_names,
            &fusion,
        );

        // Second passes of a budgeted search share `rescue_ms` after the first pass.
        let rescue_end = budget
            .as_ref()
            .map(|_| Instant::now() + Duration::from_millis(self.cfg.search.rescue_ms))
            .map(|end| cap.map_or(end, |c| end.min(c)));
        let rescue_cap = |own: Duration| match rescue_end {
            Some(end) => own.min(end.saturating_duration_since(Instant::now())),
            None => own,
        };

        // OSM -> Wikidata QID rescue: when an OSM POI already tags `wikidata=Q...` (high entity
        // match & close to target) but pass-1 Wikidata SPARQL blipped or didn't enrich that QID
        // with Wikipedia/Commons/SIPA/DGPC/HES/official website, call fast `wbgetentities` (~150ms)!
        if matches!(req.category, pirgano_core::SearchCategory::Places)
            && (req.providers.is_empty() || req.providers.iter().any(|p| p == "wikidata"))
        {
            if let Some(wd) = &self.wikidata {
                let mut enriched_qids: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                for h in &results {
                    if !h.domain.ends_with("openstreetmap.org")
                        && !h.domain.ends_with("wikidata.org")
                    {
                        if let Some(q) = h.place.as_ref().and_then(|p| p.wikidata.as_deref()) {
                            enriched_qids.insert(q.to_string());
                        }
                    }
                }
                let mut missing_qids: Vec<String> = Vec::new();
                for h in &results {
                    if h.entity_match < 0.60 {
                        continue;
                    }
                    let close_ok = req.near.is_none()
                        || h.place
                            .as_ref()
                            .and_then(|p| p.distance_km)
                            .is_some_and(|d| d <= 0.35);
                    if !close_ok {
                        continue;
                    }
                    if let Some(q) = h.place.as_ref().and_then(|p| p.wikidata.as_deref()) {
                        if !enriched_qids.contains(q) && !missing_qids.iter().any(|x| x == q) {
                            missing_qids.push(q.to_string());
                            if missing_qids.len() >= 3 {
                                break;
                            }
                        }
                    }
                }
                if !missing_qids.is_empty() {
                    if let Ok(qid_hits) = tokio::time::timeout(
                        rescue_cap(Duration::from_millis(1_400)),
                        wd.fetch_by_qids(&missing_qids, &lang, &queries[0], req.near),
                    )
                    .await
                    {
                        if !qid_hits.is_empty() {
                            all_batches.push(("wikidata".to_string(), qid_hits));
                            results = fuse_rrf_with_town(
                                &all_batches,
                                &queries,
                                req.category,
                                req.near,
                                &req.allow_domains,
                                &req.deny_domains,
                                pre_limit,
                                &town_names,
                                &fusion,
                            );
                        }
                    }
                }
            }
        }

        // A map entry or photo alone does not answer a request for a venue page.
        // Reuse the remaining rescue budget for one pass with a cleaner name.
        if matches!(req.category, pirgano_core::SearchCategory::Places)
            && req.providers.is_empty()
            && !rescue_cap(Duration::from_millis(2400)).is_zero()
            && !crate::place_rank::has_page(&results, req.place_type.as_deref())
        {
            let (rescue_q, rescue_providers) =
                if let Some(rq) = build_prose_rescue_query(&queries, &results) {
                    (
                        rq,
                        vec![
                            "ourrs".into(),
                            "wikipedia".into(),
                            "heritage".into(),
                            "bluesky".into(),
                            "domain_probe".into(),
                        ],
                    )
                } else {
                    (
                        queries[0].clone(),
                        vec!["bluesky".into(), "domain_probe".into()],
                    )
                };
            let mut rescue_req = req.clone();
            rescue_req.queries = vec![rescue_q.clone()];
            rescue_req.providers = rescue_providers;
            // The pool enforces pacing and cooldowns, so a quick retry can use another
            // engine. Only retry opted-in routes and respect explicit exclusions.
            let web = self
                .cfg
                .providers
                .web_engines
                .routed_providers(req.category);
            rescue_req
                .providers
                .extend(web.into_iter().map(String::from));

            let resolved_town = futures::future::ready(town.clone()).boxed().shared();
            let (mut rrx, _) =
                self.spawn_federated(&[rescue_q], &rescue_req, &lang, resolved_town, rescue_end);
            let rescue_fut = async {
                while let Some(batch) = rrx.recv().await {
                    stats.push(batch.stat);
                    if !batch.raw_hits.is_empty() {
                        all_batches.extend(fusion_lists(
                            batch.provider,
                            batch.raw_hits,
                            batch.lists,
                        ));
                    }
                }
            };
            let _ =
                tokio::time::timeout(rescue_cap(Duration::from_millis(2_400)), rescue_fut).await;
            results = fuse_rrf_with_town(
                &all_batches,
                &queries,
                req.category,
                req.near,
                &req.allow_domains,
                &req.deny_domains,
                pre_limit,
                &town_names,
                &fusion,
            );
        }

        if places {
            crate::place_rank::rank(&mut results, req.place_type.as_deref());
        }
        let ranked_at = chrono::Utc::now();
        finish_ranking(
            &mut results,
            req.category,
            (req.freshness, ranked_at),
            req.max_per_domain,
            req.min_entity_match,
            req.require_dated,
            req.max_results,
        );
        if let Some(dir) = &self.record_dir
            && !crate::router::requests_scoped(&req.providers)
        {
            crate::replay::FusionRecord {
                ranked_at: Some(ranked_at),
                queries: queries.clone(),
                category: req.category,
                near: req.near,
                place_type: req.place_type.clone(),
                allow_domains: req.allow_domains.clone(),
                deny_domains: req.deny_domains.clone(),
                pre_limit,
                max_results: req.max_results,
                freshness: req.freshness,
                max_per_domain: req.max_per_domain,
                min_entity_match: req.min_entity_match,
                require_dated: req.require_dated,
                town_names: town_names.clone(),
                observations: stats.iter().map(crate::replay::Observation::from).collect(),
                batches: all_batches,
            }
            .save_to(dir);
        }

        let mut agent_hints = build_agent_hints(req, &queries, &results, &stats);
        if results.iter().any(|h| h.social.is_some()) {
            agent_hints.push(pirgano_core::SOCIAL_CITATION_HINT.to_owned());
        }
        if crate::router::requests_scoped(&req.providers) {
            if results.iter().any(|h| {
                h.sources.iter().any(|s| {
                    matches!(
                        s.split_once(':'),
                        Some(("people" | "pages" | "discussions", _))
                    )
                })
            }) {
                agent_hints.push(pirgano_core::DOMAIN_CITATION_HINT.into());
            }
            if results.is_empty()
                && stats
                    .iter()
                    .all(|s| matches!(s.provider.as_str(), "people" | "pages" | "discussions"))
            {
                agent_hints.clear();
                agent_hints.push(
                    stats
                        .iter()
                        .find_map(|s| s.error.clone())
                        .unwrap_or_else(|| {
                            "No matching indexed URLs. Check the domain, terms and engine coverage."
                                .into()
                        }),
                );
            } else if results
                .iter()
                .any(|h| h.sources.iter().any(|s| s.starts_with("people:")))
            {
                agent_hints.push("Public profile links from search indexes. Identity, recency and interest are unverified.".into());
                if stats
                    .iter()
                    .any(|s| s.provider == "people" && s.served_by.iter().any(|e| e == "recent"))
                {
                    agent_hints.push("Profile reused from this process's last five minutes of search results. The source identifies the original index.".into());
                }
            }
        }
        if places
            && results
                .first()
                .is_some_and(|h| crate::place_rank::missing_locality(h, &town_names))
        {
            agent_hints.push(crate::UNCONFIRMED_LOCALITY.into());
        }
        if req.verbosity == pirgano_core::OutputVerbosity::Minimal {
            for hit in &mut results {
                if hit.snippet.char_indices().nth(180).is_some() {
                    let query = if hit.social.is_none() && hit.place.is_none() && queries.len() == 1
                    {
                        &queries[0]
                    } else {
                        ""
                    };
                    hit.snippet = crate::excerpt(&hit.snippet, query, 180);
                }
            }
            stats.clear();
            agent_hints.clear();
        }
        let formatted = pirgano_core::format_search_hits(&results, req.output_format);

        let resp = SearchResponse {
            queries,
            detected_lang: lang,
            results,
            provider_stats: stats,
            agent_hints,
            fetched_pages: Vec::new(),
            formatted,
            latency_ms: start.elapsed().as_millis() as u64,
            source_trust: SourceTrust::UntrustedWeb,
        };

        if self.cfg.search.cache_ttl_secs > 0
            && !resp.results.is_empty()
            && !crate::router::requests_social(&req.providers)
            && !crate::router::requests_scoped(&req.providers)
            && let Ok(json) = serde_json::to_string(&resp)
        {
            // An answer missing late providers is kept briefly only, so a repeat soon
            // after is instant but the full answer comes back within a minute.
            let ttl = if late.is_empty() {
                self.cfg.search.cache_ttl_secs
            } else {
                self.cfg.search.cache_ttl_secs.min(LATE_CACHE_TTL_SECS)
            };
            self.cache.put_kv(&cache_key, &json, ttl).await;
        }

        metrics::histogram!("pirgano_search_latency_ms").record(resp.latency_ms as f64);
        resp
    }

    /// Streams search results provider-by-provider as they complete so `web_research`
    /// can launch Speculative Pipelined Fetch immediately on fast providers!
    pub fn search_streaming(
        &self,
        req: &SearchRequest,
    ) -> (mpsc::Receiver<StreamedBatch>, String, Vec<String>) {
        let queries = normalize_queries(&req.queries);
        let text_lang = detect_language(&queries.join(" "));
        let lang = req
            .lang
            .clone()
            .unwrap_or_else(|| resolve_effective_lang(&text_lang, req.category, req.near));
        if !pirgano_core::url_norm::valid_domain_filters(&req.allow_domains, &req.deny_domains) {
            let (_, rx) = mpsc::channel(1);
            return (rx, lang, queries);
        }
        let town_lookup = self.start_town_lookup(req, &lang);
        let cap = time_budget(req).map(|d| Instant::now() + d);
        let (mut raw_rx, _) = self.spawn_federated(&queries, req, &lang, town_lookup.clone(), cap);
        let (tx, rx) = mpsc::channel(32);

        let allow = req.allow_domains.clone();
        let deny = req.deny_domains.clone();
        let max_results = req.max_results;
        let queries_for_stream = queries.clone();
        let category_for_stream = req.category;
        let place_type = req.place_type.clone();
        let freshness_for_stream = req.freshness;
        let max_per_domain = req.max_per_domain;
        let min_entity_match = req.min_entity_match;
        let require_dated = req.require_dated;
        let near = req.near;
        let fusion = self.cfg.search.fusion_for(req.category);

        tokio::spawn(async move {
            let pre_limit = if freshness_for_stream == pirgano_core::Freshness::Any
                && max_per_domain.is_none()
                && min_entity_match.is_none()
                && !require_dated
            {
                max_results
            } else {
                max_results.saturating_mul(3).max(30)
            };
            loop {
                let next = tokio::select! {
                    biased;
                    _ = tx.closed() => break,
                    batch = async {
                        match cap {
                            Some(at) => tokio::time::timeout_at(at.into(), raw_rx.recv())
                                .await
                                .ok()
                                .flatten(),
                            None => raw_rx.recv().await,
                        }
                    } => batch,
                };
                let Some(raw_batch) = next else { break };
                // Never hold a streamed batch back for the town: use it once it is known.
                let town_names: Vec<String> = town_lookup
                    .clone()
                    .now_or_never()
                    .flatten()
                    .map(|t| t.names().into_iter().map(String::from).collect())
                    .unwrap_or_default();
                let mut hits = fuse_rrf_with_town(
                    fusion_lists(
                        raw_batch.provider.clone(),
                        raw_batch.raw_hits,
                        raw_batch.lists,
                    ),
                    &queries_for_stream,
                    category_for_stream,
                    near,
                    &allow,
                    &deny,
                    pre_limit,
                    &town_names,
                    &fusion,
                );
                if matches!(category_for_stream, pirgano_core::SearchCategory::Places) {
                    crate::place_rank::rank(&mut hits, place_type.as_deref());
                }
                apply_freshness_ranking(&mut hits, freshness_for_stream, chrono::Utc::now());
                apply_output_filters(&mut hits, max_per_domain, min_entity_match, require_dated);
                hits.truncate(max_results);
                if tx
                    .send(StreamedBatch {
                        provider: raw_batch.provider,
                        hits,
                        stat: raw_batch.stat,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        (rx, lang, queries)
    }

    /// Starts the town lookup for a Places search with `near` (runs concurrently with the
    /// providers); resolves to `None` at once for other searches or when the lookup is off.
    fn start_town_lookup(&self, req: &SearchRequest, lang: &str) -> TownLookup {
        if self.social_local_only(&req.providers, &req.exclude_providers) {
            return futures::future::ready(None).boxed().shared();
        }
        let is_places = matches!(req.category, pirgano_core::SearchCategory::Places);
        if is_places && let Some(town) = caller_town(req.locality.as_deref()) {
            return futures::future::ready(Some(Arc::new(town)))
                .boxed()
                .shared();
        }
        match (&self.geocoder, req.near) {
            (Some(geocoder), Some(near))
                if matches!(req.category, pirgano_core::SearchCategory::Places) =>
            {
                let geocoder = geocoder.clone();
                let lang = lang.to_string();
                let task =
                    tokio::spawn(async move { geocoder.town_at(near, &lang).await.map(Arc::new) });
                async move { task.await.ok().flatten() }.boxed().shared()
            }
            _ => futures::future::ready(None).boxed().shared(),
        }
    }

    fn spawn_federated(
        &self,
        queries: &[String],
        req: &SearchRequest,
        lang: &str,
        town: TownLookup,
        search_deadline: Option<Instant>,
    ) -> (mpsc::Receiver<RawBatch>, Vec<String>) {
        let avail = self.available_providers();
        let web_routes = self
            .cfg
            .providers
            .web_engines
            .routed_providers(req.category);
        let selected = route_providers(
            queries,
            req.category,
            req.freshness,
            &req.providers,
            &req.exclude_providers,
            &avail,
            &web_routes,
        );

        let (tx, rx) = mpsc::channel(32);
        let providers = self.providers.clone();
        let breaker = self.breaker.clone();
        let timeout_ms = self.cfg.search.provider_timeout_ms;
        let web_engines_wait_ms = self.cfg.providers.web_engines.pacing_wait_ms;
        let queries_owned = queries.to_vec();
        let lang_owned = lang.to_string();
        let lang_explicit = req.lang.is_some();
        let kind = crate::place_rank::kind(req.place_type.as_deref());
        let freshness = req.freshness;
        let category = req.category;
        let near = req.near;
        let per_limit = req.max_results.clamp(5, 15);
        let town_wait = Duration::from_millis(self.cfg.providers.reverse_geocode.engine_wait_ms);
        let to_run: Vec<Arc<dyn SearchProvider>> = selected
            .iter()
            .filter_map(|pname| providers.iter().find(|p| p.name() == pname).cloned())
            .collect();
        // Scope each member of a multi-query request before spawning work. A health
        // term in one query must never forward unrelated queries to the NLM.
        let explicit = !req.providers.is_empty();
        let accepts = move |name: &str, query: &str| match name {
            "medlineplus" => explicit || crate::providers::medlineplus::relevant(query),
            "releases" => crate::providers::releases::relevant(query),
            _ => true,
        };
        // One entry per provider task (provider x query), for the budgeted collector.
        let spawned: Vec<String> = to_run
            .iter()
            .flat_map(|p| {
                queries
                    .iter()
                    .filter(|q| accepts(p.name(), q))
                    .map(|_| p.name().to_string())
            })
            .collect();

        #[cfg(feature = "web-engines")]
        let exclusions = req.exclude_providers.clone();
        #[cfg(feature = "web-engines")]
        let scope = crate::providers::domain_search::Scope {
            allow: req.allow_domains.clone(),
            deny: req.deny_domains.clone(),
        };
        tokio::spawn(async move {
            let mut futs = FuturesUnordered::new();

            let groups: Vec<_> = queries_owned
                .iter()
                .map(|_| {
                    Arc::new(crate::providers::ProviderGroup {
                        #[cfg(feature = "web-engines")]
                        social: crate::providers::social::Batch::new(&selected, &exclusions),
                        #[cfg(feature = "web-engines")]
                        scope: scope.clone(),
                    })
                })
                .collect();
            for provider in to_run {
                for (q_str, group) in queries_owned.iter().zip(&groups) {
                    if !accepts(provider.name(), q_str) {
                        continue;
                    }
                    let group = group.clone();
                    let provider = provider.clone();
                    let breaker = breaker.clone();
                    let town = town.clone();
                    // Article queries need the original syntax to distinguish literal
                    // expressions from questions that can be reduced to a subject.
                    let effective_query = if provider.name() == "mwmbl"
                        && matches!(
                            category,
                            pirgano_core::SearchCategory::General
                                | pirgano_core::SearchCategory::Auto
                                | pirgano_core::SearchCategory::Tech
                        ) {
                        // Decide whether the input is literal before stripping syntax.
                        strip_search_operators(&crate::query_focus::index_query(q_str, &lang_owned))
                    } else if matches!(
                        provider.name(),
                        "ourrs"
                            | "ourrs_conversations"
                            | "people"
                            | "pages"
                            | "discussions"
                            // Local manual lookup distinguishes --options from
                            // excluded terms before selecting the fixed index.
                            | "official_docs"
                            | "releases"
                    ) || (matches!(provider.name(), "wikipedia" | "wikidata")
                        && category != pirgano_core::SearchCategory::Places
                        && near.is_none())
                    {
                        q_str.clone()
                    } else {
                        strip_search_operators(q_str)
                    };
                    let mut pq = ProviderQuery {
                        query: effective_query,
                        lang: lang_owned.clone(),
                        lang_explicit,
                        freshness,
                        category,
                        near,
                        limit: per_limit,
                        deadline: None,
                    };
                    futs.push(async move {
                        let name = provider.name();
                        // The engines wait for the town only briefly: a cached or caller-given
                        // town is ready at once; a cold lookup goes on without them.
                        if is_web_engine_provider(name)
                            && matches!(category, pirgano_core::SearchCategory::Places)
                            && let Ok(Some(town)) = tokio::time::timeout(town_wait, town).await
                            && let Some(localized) = localize_engine_query(&pq.query, &town)
                        {
                            debug!(provider = name, query = %localized, "web engines query with town");
                            pq.query = localized;
                        }
                        if matches!(category, pirgano_core::SearchCategory::Places)
                            && is_web_engine_provider(name)
                            && let Some(kind) = kind
                        {
                            kind.refine(&mut pq.query, &pq.lang);
                        }
                        let t0 = Instant::now();
                        let Some(attempt) = breaker.try_acquire(name) else {
                            return RawBatch {
                                provider: name.to_string(),
                                raw_hits: Vec::new(),
                                stat: ProviderStat {
                                    provider: name.to_string(),
                                    status: "circuit_open".to_string(),
                                    hits: 0,
                                    latency_ms: 0,
                                    error: Some("skipped by circuit breaker".to_string()),
                                    served_by: Vec::new(),
                                },
                                lists: Vec::new(),
                            };
                        };

                        let effective_timeout_ms = if name == "gemini_search" {
                            timeout_ms.max(6_000)
                        } else if matches!(name, "ourrs" | "ourrs_conversations") {
                            timeout_ms.max(3_500)
                        } else if matches!(name, "wikipedia" | "wikidata" | "osm") {
                            timeout_ms.max(3_200)
                        } else if matches!(name, "instagram" | "tiktok" | "youtube" | "reddit") {
                            // Include a cold robots.txt check and spacing before the first page.
                            timeout_ms.max(5_000)
                        } else if matches!(name, "web_engines" | "people" | "pages" | "discussions") {
                            // Rotate mode may wait for a pacing slot before its request.
                            timeout_ms + web_engines_wait_ms
                        } else {
                            timeout_ms
                        };
                        // Providers that honour the deadline (pacing waits, heritage registries)
                        // return what they have before the search budget runs out.
                        let own_deadline = t0 + Duration::from_millis(effective_timeout_ms);
                        pq.deadline = Some(match search_deadline {
                            Some(d) => own_deadline.min(d.checked_sub(DEADLINE_MARGIN).unwrap_or(d)),
                            None => own_deadline,
                        });
                        let res = tokio::time::timeout(
                            Duration::from_millis(effective_timeout_ms),
                            // One provider's answer must not end the search in the others.
                            AssertUnwindSafe(provider.search_grouped(&pq, &group))
                                .catch_unwind()
                                .map(|answer| {
                                    answer.unwrap_or_else(|_| {
                                        Err(PirganoError::Provider {
                                            provider: name.to_string(),
                                            message: "internal error reading the answer".into(),
                                        })
                                    })
                                }),
                        )
                        .await;
                        let elapsed = t0.elapsed().as_millis() as u64;

                        match res {
                            Ok(Ok(answer)) => {
                                attempt.success();
                                metrics::counter!("pirgano_provider_requests_total", "provider" => name, "status" => "ok").increment(1);
                                let hits = answer.hits;
                                let count = hits.len();
                                let lists = answer
                                    .ranked_lists
                                    .into_iter()
                                    .map(|(engine, list)| (format!("{name}:{engine}"), list))
                                    .collect();
                                RawBatch {
                                    lists,
                                    provider: name.to_string(),
                                    raw_hits: hits,
                                    stat: ProviderStat {
                                        provider: name.to_string(),
                                        status: "ok".to_string(),
                                        hits: count,
                                        latency_ms: elapsed,
                                        error: None,
                                        served_by: answer
                                            .served_by
                                            .iter()
                                            .map(|e| e.to_string())
                                            .collect(),
                                    },
                                }
                            }
                            Ok(Err(e)) => {
                                let msg = e.to_string();
                                // Policy is path-specific. A forbidden search page must not
                                // open the breaker for permitted profiles or video URLs.
                                let denied = matches!(e, PirganoError::RobotsDisallowed(_));
                                let invalid = matches!(e,PirganoError::Config(_)) && matches!(name,"people"|"pages"|"discussions");
                                let partial = matches!(e, PirganoError::IncompleteSearch(_));
                                if denied || invalid || partial || record_provider_error(&attempt, &msg) == ErrorClass::Skip {
                                    let status = if denied { "robots_disallowed" } else if invalid { "error" } else if partial { "partial" } else { "paced" };
                                    metrics::counter!("pirgano_provider_requests_total", "provider" => name, "status" => status).increment(1);
                                    let detail = matches!(name, "wikipedia" | "wikidata" | "mwmbl" | "web_engines" | "people" | "pages" | "discussions" | "instagram" | "tiktok" | "youtube" | "reddit").then_some(msg);
                                    return RawBatch {
                                        provider: name.to_string(),
                                        raw_hits: Vec::new(),
                                        stat: ProviderStat {
                                            provider: name.to_string(),
                                            status: status.to_string(),
                                            hits: 0,
                                            latency_ms: elapsed,
                                            error: detail,
                                            served_by: Vec::new(),
                                        },
                                        lists: Vec::new(),
                                    };
                                }
                                debug!("provider {name} error: {msg}");
                                metrics::counter!("pirgano_provider_requests_total", "provider" => name, "status" => "error").increment(1);
                                RawBatch {
                                    provider: name.to_string(),
                                    raw_hits: Vec::new(),
                                    stat: ProviderStat {
                                        provider: name.to_string(),
                                        status: "error".to_string(),
                                        hits: 0,
                                        latency_ms: elapsed,
                                        error: Some(msg),
                                        served_by: Vec::new(),
                                    },
                                    lists: Vec::new(),
                                }
                            }
                            Err(_) => {
                                attempt.failure(false);
                                metrics::counter!("pirgano_provider_requests_total", "provider" => name, "status" => "timeout").increment(1);
                                RawBatch {
                                    provider: name.to_string(),
                                    raw_hits: Vec::new(),
                                    stat: ProviderStat {
                                        provider: name.to_string(),
                                        status: "timeout".to_string(),
                                        hits: 0,
                                        latency_ms: elapsed,
                                        error: Some(format!("exceeded {effective_timeout_ms}ms")),
                                        served_by: Vec::new(),
                                    },
                                    lists: Vec::new(),
                                }
                            }
                        }
                    });
                }
            }

            loop {
                let batch = tokio::select! {
                    biased;
                    _ = tx.closed() => break,
                    batch = futs.next() => batch,
                };
                let Some(batch) = batch else { break };
                if tx.send(batch).await.is_err() {
                    break;
                }
            }
        });

        (rx, spawned)
    }
}

/// Time kept before the search deadline for a provider to hand its partial results over.
const DEADLINE_MARGIN: Duration = Duration::from_millis(60);

/// Cache lifetime of a search answer that misses late providers.
const LATE_CACHE_TTL_SECS: u64 = 60;

/// A search-level latency budget (see `[search] max_latency_ms`).
#[derive(Debug, Clone)]
struct SearchBudget {
    /// Providers still running at this instant are dropped.
    deadline: Instant,
    /// Once every early-exit provider has answered, wait at most this long for the others.
    grace: Duration,
    /// Providers whose answers are enough to finish early.
    early_exit: Vec<String>,
    /// Past the deadline, wait for these providers (if still running) until this instant.
    extension: Option<(Instant, Vec<String>)>,
}

/// The caller's `time_budget_ms` (0 counts as unset; very small values are raised).
fn time_budget(req: &SearchRequest) -> Option<Duration> {
    req.time_budget_ms
        .filter(|ms| *ms > 0)
        .map(|ms| Duration::from_millis(ms.clamp(100, 600_000)))
}

/// Applies the caller's hard cap to the configured budget (deadline and extension).
fn cap_budget(
    configured: Option<SearchBudget>,
    cap: Option<Instant>,
    grace: Duration,
) -> Option<SearchBudget> {
    let Some(cap) = cap else { return configured };
    let mut budget = configured.unwrap_or(SearchBudget {
        deadline: cap,
        grace,
        early_exit: Vec::new(),
        extension: None,
    });
    budget.deadline = budget.deadline.min(cap);
    if let Some((hard, _)) = &mut budget.extension {
        *hard = (*hard).min(cap);
    }
    Some(budget)
}

/// Reasons to stop waiting before every provider answered, besides the budget.
#[derive(Debug, Default)]
struct WaitHints {
    /// Providers that keep bringing nothing for this category and language.
    skip_wait: HashSet<String>,
    /// Stop once this many results are safely covered (see `enough_quality`).
    enough: Option<usize>,
    grace: Duration,
}

/// Twice the wanted URLs, and at least three of them confirmed by two providers.
fn enough_quality(batches: &[RawBatch], wanted: usize) -> bool {
    let mut urls: HashMap<String, HashSet<&str>> = HashMap::new();
    for batch in batches {
        for hit in &batch.raw_hits {
            let url = normalize_url(&hit.url).unwrap_or_else(|| hit.url.clone());
            urls.entry(url).or_default().insert(&batch.provider);
        }
    }
    let agreed = urls.values().filter(|p| p.len() >= 2).count();
    urls.len() >= wanted.saturating_mul(2) && agreed >= wanted.clamp(1, 3)
}

/// Receives provider batches until every provider answered or, with a budget, until the
/// deadline or the end of the grace period after the early-exit providers answered (each with
/// hits; one that brought nothing turns the early exit off).
/// `spawned` has one entry per provider task. Returns the batches and the providers still
/// pending (one entry per pending task).
async fn collect_batches(
    rx: &mut mpsc::Receiver<RawBatch>,
    spawned: &[String],
    budget: Option<&SearchBudget>,
    hints: &WaitHints,
) -> (Vec<RawBatch>, Vec<String>) {
    let mut pending: HashMap<&str, usize> = HashMap::new();
    for name in spawned {
        *pending.entry(name.as_str()).or_default() += 1;
    }
    // Early-exit providers that are actually running for this search.
    let early: Vec<&str> = budget
        .map(|b| {
            b.early_exit
                .iter()
                .map(String::as_str)
                .filter(|p| pending.contains_key(p))
                .collect()
        })
        .unwrap_or_default();
    let mut batches = Vec::new();
    let mut wake_at = budget.map(|b| b.deadline);
    let mut early_done = early.is_empty();
    // Set once the deadline passed with an extension provider still running.
    let mut extended: Option<Vec<&str>> = None;
    loop {
        let next = match wake_at {
            Some(at) => match tokio::time::timeout_at(at.into(), rx.recv()).await {
                Ok(next) => next,
                Err(_) => {
                    let Some((hard, wanted)) = budget.and_then(|b| b.extension.as_ref()) else {
                        break;
                    };
                    let running: Vec<&str> = wanted
                        .iter()
                        .map(String::as_str)
                        .filter(|p| pending.get(p).copied().unwrap_or(0) > 0)
                        .collect();
                    // Only the main deadline extends (not the early-exit grace), and only once.
                    let at_deadline = budget.is_some_and(|b| at >= b.deadline);
                    if extended.is_some()
                        || running.is_empty()
                        || !at_deadline
                        || Instant::now() >= *hard
                    {
                        break;
                    }
                    extended = Some(running);
                    wake_at = Some(*hard);
                    continue;
                }
            },
            None => rx.recv().await,
        };
        let Some(batch) = next else { break };
        if let Some(n) = pending.get_mut(batch.provider.as_str()) {
            *n = n.saturating_sub(1);
        }
        // A key provider that brought nothing (paced, failed, found nothing) leaves a gap the
        // others may fill: no early exit then, they get until the deadline.
        if early.contains(&batch.provider.as_str())
            && batch.raw_hits.is_empty()
            && batch.lists.iter().all(|(_, l)| l.is_empty())
        {
            early_done = true;
        }
        batches.push(batch);
        if let Some(waited) = &extended
            && waited
                .iter()
                .all(|p| pending.get(p).copied().unwrap_or(0) == 0)
        {
            break;
        }
        if !early_done
            && let Some(b) = budget
            && early
                .iter()
                .all(|p| pending.get(p).copied().unwrap_or(0) == 0)
        {
            early_done = true;
            let grace_end = Instant::now() + b.grace;
            let end = grace_end.min(b.deadline);
            wake_at = Some(wake_at.map_or(end, |at| at.min(end)));
        }
        if extended.is_none() && batches.iter().any(RawBatch::has_hits) {
            let only_unproductive = pending
                .iter()
                .all(|(p, n)| *n == 0 || hints.skip_wait.contains(*p));
            let good = hints.enough.is_some_and(|wanted| {
                early
                    .iter()
                    .all(|p| pending.get(p).copied().unwrap_or(0) == 0)
                    && enough_quality(&batches, wanted)
            });
            if only_unproductive || good {
                let end = Instant::now() + hints.grace;
                wake_at = Some(wake_at.map_or(end, |at| at.min(end)));
            }
        }
    }
    let late = spawned
        .iter()
        .filter(|name| {
            pending.get_mut(name.as_str()).is_some_and(|n| {
                if *n > 0 {
                    *n -= 1;
                    true
                } else {
                    false
                }
            })
        })
        .cloned()
        .collect();
    (batches, late)
}

/// The town a caller gave (`locality`), when it is not blank.
fn caller_town(locality: Option<&str>) -> Option<TownHint> {
    let name = locality?.trim();
    (!name.is_empty()).then(|| TownHint {
        name: name.to_string(),
        localized: None,
    })
}

/// How a provider error affects the circuit breaker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorClass {
    /// No request was made (pacing, cooldown, quota guard): not a failure.
    Skip,
    /// The upstream answered 429: open the breaker now.
    TripNow,
    /// Any other real failure: counts toward the breaker threshold.
    Failure,
}

/// Classifies a provider error and records it on the breaker. `paced:` messages are skips. A
/// `rate_limited` reply trips a single provider at once. Aggregates share the individual
/// engines' cooldowns, so one member's 429 counts as an ordinary aggregate failure.
fn record_provider_error(attempt: &crate::circuit::Attempt<'_>, msg: &str) -> ErrorClass {
    let name = attempt.name;
    let class = if msg.contains("paced:") {
        ErrorClass::Skip
    } else if msg.contains("rate_limited")
        && !matches!(name, "web_engines" | "people" | "pages" | "discussions")
    {
        ErrorClass::TripNow
    } else {
        ErrorClass::Failure
    };
    match class {
        ErrorClass::Skip => {}
        ErrorClass::TripNow => attempt.failure(true),
        ErrorClass::Failure => attempt.failure(false),
    }
    class
}

struct RawBatch {
    provider: String,
    raw_hits: Vec<RawHit>,
    stat: ProviderStat,
    /// Per-engine ranked lists of an aggregating provider, already named `<provider>:<engine>`.
    lists: Vec<(String, Vec<RawHit>)>,
}

impl RawBatch {
    fn has_hits(&self) -> bool {
        !self.raw_hits.is_empty() || self.lists.iter().any(|(_, l)| !l.is_empty())
    }
}

/// Town at `near`, shared between the provider tasks that need it and the fusion.
type TownLookup = Shared<BoxFuture<'static, Option<Arc<TownHint>>>>;

/// True for the web engines add-on providers (`web_engines`, or one engine in `all` mode).
fn is_web_engine_provider(name: &str) -> bool {
    name == "web_engines" || pirgano_core::config::WEB_ENGINE_NAMES.contains(&name)
}

/// The ranked lists one provider batch contributes to RRF: each engine's own list for an
/// aggregating provider (so agreement between engines counts), else the batch itself.
fn fusion_lists(
    provider: String,
    raw_hits: Vec<RawHit>,
    lists: Vec<(String, Vec<RawHit>)>,
) -> Vec<(String, Vec<RawHit>)> {
    if lists.is_empty() {
        vec![(provider, raw_hits)]
    } else {
        lists
    }
}

fn build_agent_hints(
    req: &SearchRequest,
    queries: &[String],
    results: &[SearchHit],
    stats: &[ProviderStat],
) -> Vec<String> {
    let mut hints = Vec::new();
    let degraded: Vec<&str> = stats
        .iter()
        .filter(|s| {
            matches!(
                s.status.as_str(),
                "error" | "timeout" | "circuit_open" | "late" | "paced"
            )
        })
        .map(|s| s.provider.as_str())
        .collect();
    if !degraded.is_empty() {
        let ourrs_down = degraded.contains(&"ourrs");
        hints.push(format!(
            "Unavailable providers on this call: [{}].{}",
            degraded.join(", "),
            if ourrs_down {
                " Open-web search (`ourrs`) is currently degraded; results rely on structured/encyclopedic/community providers."
            } else {
                ""
            }
        ));
    }

    hints.extend(
        stats
            .iter()
            .filter(|s| s.status == "partial")
            .filter_map(|s| s.error.clone()),
    );

    if queries.iter().any(|q| has_mixed_latin_and_cjk(q)) {
        hints.push(
            "Query mixes Latin and CJK scripts (e.g. English name + Japanese kanji); pass entity name and locality in the same script for much higher recall."
                .to_string(),
        );
    }

    let max_entity_match = results
        .iter()
        .map(|r| r.entity_match)
        .fold(0.0_f32, f32::max);

    if results.is_empty() && stats.iter().any(|s| s.status == "robots_disallowed") {
        hints.push("This path is excluded by robots.txt. Do not retry the disallowed path.".into());
    } else if results.is_empty()
        && !stats
            .iter()
            .any(|s| matches!(s.status.as_str(), "ok" | "partial"))
    {
        hints.push("No provider completed. Check enabled sources, connectivity and time budget before retrying. This is not evidence of absence.".into());
    } else if results.is_empty() {
        hints.push(
            "No verified hits matched. Retry with shorter entity terms (drop country suffix/filler words), pass `near: {lat, lon, radius_km}` if you know coordinates, or use quoted exact names `\"...\"`."
                .to_string(),
        );
    } else {
        if max_entity_match < 0.45 {
            hints.push(format!(
                "Low entity match (max={max_entity_match:.2}): returned pages may only mention a partial term or surrounding city. Refine with `\"exact name\" +locality` or `near: {{lat, lon, radius_km}}`, or fall back if high confidence is required."
            ));
        }
        if matches!(req.category, pirgano_core::SearchCategory::Places) {
            if req.near.is_none() && max_entity_match < 0.70 {
                hints.push(
                    "Tip: pass `near: {lat, lon, radius_km}` on `places` queries to activate Wikidata Geo-SPARQL, OSM ±60m bbox, and Wikipedia geosearch (eliminates distant homonyms)."
                        .to_string(),
                );
            }
            // Actionable next-step hint when a strong official website was discovered without opening_hours yet
            if let Some(web) = results.iter().find_map(|r| {
                if r.entity_match >= 0.80 {
                    r.place
                        .as_ref()
                        .filter(|p| p.opening_hours.is_none())
                        .and_then(|p| p.website.as_deref())
                } else {
                    None
                }
            }) {
                hints.push(format!(
                    "Verified official website found ({web}) without structured opening_hours: call `web_fetch(urls=[\"{web}\"], follow_place_links=true)` to crawl internal hours/visit subpages and extract `opening_hours_hints` + `images`."
                ));
            }
            // Warn when strong hits are ONLY raw OSM/Wikidata stubs with no prose page
            let has_prose_hit = results.iter().any(|r| {
                r.entity_match >= 0.60
                    && !r.domain.ends_with("openstreetmap.org")
                    && !r.domain.ends_with("wikidata.org")
            });
            if !has_prose_hit && max_entity_match >= 0.60 {
                hints.push(
                    "Strong matches are structured OSM/Wikidata records only (no web/Wikipedia prose article found). Use `place` fields directly or retry with native-language/shorter name if prose is required."
                        .to_string(),
                );
            }
            if req.fetch_top == 0
                && has_prose_hit
                && results.iter().any(|r| {
                    r.entity_match >= 0.65
                        && (r.domain.ends_with("wikipedia.org")
                            || r.domain.contains("bsky.app")
                            || r.url.contains("maps.app.goo.gl/"))
                })
            {
                hints.push(
                    "Tip: read returned URLs via Pirgano `web_fetch` (or pass `fetch_top: 2` + `follow_links: 1` on `web_search`) rather than a raw external fetcher so Wikipedia stubs auto-rescue via `extlinks`/`langlinks`, Bluesky URLs expand full threads, and map links decode without scraping."
                        .to_string(),
                );
            }
        }
        if matches!(req.category, pirgano_core::SearchCategory::Auto)
            && stats.iter().any(|s| s.provider == "openalex" && s.hits > 0)
            && stats.iter().any(|s| s.provider == "osm")
        {
            hints.push(
                "For local places/businesses, pass `category: \"places\"` or `exclude_providers: [\"openalex\", \"rss\"]` for cleaner results."
                    .to_string(),
            );
        }
    }
    // Native-language retry hint for `Places` whenever coordinates fall in a non-English country
    // and we got 0 hits or no strong prose hit (e.g. searching a French place in Spanish/English).
    if matches!(req.category, pirgano_core::SearchCategory::Places) {
        let has_prose_hit = results.iter().any(|r| {
            r.entity_match >= 0.60
                && !r.domain.ends_with("openstreetmap.org")
                && !r.domain.ends_with("wikidata.org")
        });
        if let Some(near) = req.near {
            if !has_prose_hit || max_entity_match < 0.65 {
                let q_lang = detect_language(&queries.join(" "));
                if let Some((native_code, region_label)) = infer_geo_country_lang(near) {
                    let is_regional_spain =
                        native_code == "es" && matches!(q_lang.as_str(), "es" | "ca" | "gl" | "eu");
                    let is_south_tyrol_de = native_code == "it"
                        && q_lang == "de"
                        && (46.2..=47.15).contains(&near.lat)
                        && (10.3..=12.6).contains(&near.lon);
                    if q_lang != native_code && !is_regional_spain && !is_south_tyrol_de {
                        hints.push(format!(
                            "NATIVE-LANGUAGE RETRY: Coordinates fall in {region_label} (`{native_code}`), while the query appears to be in `{q_lang}`. Retry `web_search` using the native local place name (e.g. `{native_code}.wikipedia.org` and local registries have far higher coverage than translated names)."
                        ));
                    }
                }
            }
        }
    }
    hints
}

fn infer_geo_country_lang(near: pirgano_core::GeoNear) -> Option<(&'static str, &'static str)> {
    let (lat, lon) = (near.lat, near.lon);
    if (24.0..=46.0).contains(&lat) && (122.0..=146.0).contains(&lon) {
        return Some(("ja", "Japan (Japanese)"));
    }
    // Check UK/Ireland before France so southern England (50.0..51.1) maps to `en`, not `fr`.
    if (49.8..=61.0).contains(&lat) && (-10.6..=2.0).contains(&lon) {
        return Some(("en", "UK/Ireland (English)"));
    }
    if (36.8..=42.15).contains(&lat) && (-9.6..=-6.1).contains(&lon)
        || (32.3..=33.2).contains(&lat) && (-17.4..=-16.2).contains(&lon)
        || (36.8..=39.8).contains(&lat) && (-31.5..=-24.9).contains(&lon)
    {
        return Some(("pt", "Portugal (Portuguese)"));
    }
    if (35.9..=43.8).contains(&lat) && (-9.3..=4.4).contains(&lon) {
        return Some(("es", "Spain (Spanish/Catalan/Galician/Basque)"));
    }
    if (36.5..=47.1).contains(&lat) && (6.6..=18.6).contains(&lon) {
        return Some(("it", "Italy (Italian)"));
    }
    if (50.75..=53.55).contains(&lat) && (3.35..=7.25).contains(&lon) {
        return Some(("nl", "Netherlands (Dutch)"));
    }
    if (42.3..=51.1).contains(&lat) && (-4.8..=8.2).contains(&lon) {
        return Some(("fr", "France (French)"));
    }
    if (47.1..=55.1).contains(&lat) && (5.8..=17.2).contains(&lon) {
        return Some(("de", "Germany/Austria (German)"));
    }
    if (49.0..=54.9).contains(&lat) && (14.1..=24.2).contains(&lon) {
        return Some(("pl", "Poland (Polish)"));
    }
    None
}

/// For `Places` queries without an explicit `lang` where text language detection fell back to
/// `"en"` (e.g. bare proper nouns like `"Chambord"` or `"Louvre"`), prefer the local Latin-script
/// European country language inferred from `near` coordinates so local Wikipedia/Wikidata/OURRS
/// editions run first!
fn resolve_effective_lang(
    text_lang: &str,
    category: pirgano_core::SearchCategory,
    near: Option<pirgano_core::GeoNear>,
) -> String {
    if matches!(category, pirgano_core::SearchCategory::Places) && text_lang == "en" {
        if let Some(n) = near {
            if let Some((geo_lang, _)) = infer_geo_country_lang(n) {
                if matches!(geo_lang, "fr" | "de" | "it" | "pt" | "es" | "nl" | "pl") {
                    return geo_lang.to_string();
                }
            }
        }
    }
    text_lang.to_string()
}

fn has_mixed_latin_and_cjk(s: &str) -> bool {
    let mut latin = false;
    let mut cjk = false;
    for ch in s.chars() {
        match ch as u32 {
            0x0041..=0x005A | 0x0061..=0x007A => latin = true,
            0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF => cjk = true,
            _ => {}
        }
    }
    latin && cjk
}

fn normalize_queries(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for q in raw {
        let trimmed = q.trim();
        if !trimmed.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(trimmed)) {
            out.push(trimmed.to_string());
        }
    }
    out.truncate(5);
    out
}

/// Digest of the providers that can be queried: sorted registered names, plus the web engines
/// add-on shape (mode, fanout, attempts, enabled members and the resolved per-category pools; the
/// rotator hides its members behind one `web_engines` name) and each enabled HTTP plugin's
/// endpoint and categories.
pub(crate) fn provider_fingerprint(provider_names: &[&str], cfg: &PirganoConfig) -> String {
    let mut names: Vec<&str> = provider_names.to_vec();
    names.sort_unstable();
    names.dedup();
    let mut hasher = Sha256::new();
    hasher.update(names.join(",").as_bytes());
    hasher.update([u8::from(cfg.search.query_variants)]);
    let we = &cfg.providers.web_engines;
    if we.enabled {
        let members: Vec<&str> = ["duckduckgo", "bing", "mwmbl", "seznam", "rightdao"]
            .into_iter()
            .filter(|n| we.engine(n).is_some_and(|e| e.enabled))
            .collect();
        hasher.update(format!(
            "|we:{:?}:{}:{}:{}",
            we.mode,
            we.fanout,
            we.max_attempts,
            members.join(",")
        ));
        for category in pirgano_core::config::SEARCH_CATEGORIES {
            let pool = we.pool(category);
            let fanout = we.fanout_for(category).min(pool.len());
            hasher.update(format!("|pool:{category:?}:{}:{fanout}", pool.join(",")));
        }
    }
    if cfg.providers.reverse_geocode.enabled {
        hasher.update("|revgeo");
    }
    for plugin in &cfg.providers.http_plugins {
        if plugin.enabled && !plugin.url.trim().is_empty() {
            let mut cats = plugin.categories.clone();
            cats.sort();
            hasher.update(format!(
                "|plugin:{}:{}:{}",
                plugin.name,
                plugin.url.trim(),
                cats.join(",")
            ));
        }
    }
    hex::encode(&hasher.finalize()[..16])
}

fn build_cache_key(
    queries: &[String],
    req: &SearchRequest,
    lang: &str,
    provider_fingerprint: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(provider_fingerprint.as_bytes());
    hasher.update(b"\0");
    hasher.update(queries.join("\0").as_bytes());
    let near_key = req
        .near
        .map(|n| format!("{:.4},{:.4},{:.2}", n.lat, n.lon, n.clamped_radius_km()))
        .unwrap_or_default();
    hasher.update(format!(
        "|{:?}|{:?}|{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{}|{:?}|{:?}",
        req.category,
        req.freshness,
        lang,
        req.max_results,
        near_key,
        req.allow_domains,
        req.deny_domains,
        req.providers,
        req.exclude_providers,
        req.max_per_domain,
        req.min_entity_match,
        req.require_dated,
        req.output_format,
        req.verbosity
    ));
    // Only when given, so keys of searches without it stay as they were.
    if let Some(kind) = &req.place_type {
        hasher.update(format!("|place_type:{}", kind.len()));
        hasher.update(kind.as_bytes());
    }
    if let Some(town) = caller_town(req.locality.as_deref()) {
        hasher.update(format!("|locality:{}", town.name.to_lowercase()));
    }
    if req.batch {
        hasher.update(b"|batch");
    }
    format!("search:v3:{}", hex::encode(hasher.finalize()))
}

/// Reciprocal Rank Fusion (RRF, k = 60) with canonical URL deduplication,
/// structured `PlaceMetadata` merging, strict `entity_match` scoring, and raw-OSM demotion.
pub fn fuse_rrf(
    batches: Vec<(String, Vec<RawHit>)>,
    queries: &[String],
    category: pirgano_core::SearchCategory,
    near: Option<pirgano_core::GeoNear>,
    allow_domains: &[String],
    deny_domains: &[String],
    max_results: usize,
) -> Vec<SearchHit> {
    fuse_rrf_with_town(
        batches,
        queries,
        category,
        near,
        allow_domains,
        deny_domains,
        max_results,
        &[],
        &pirgano_core::config::Fusion::default(),
    )
}

/// Providers list the same page under http, https, www and the bare host.
fn page_key(canonical: &str) -> &str {
    let rest = canonical
        .split_once("://")
        .map_or(canonical, |(_, rest)| rest);
    rest.strip_prefix("www.").unwrap_or(rest)
}

/// Keep https over http. Otherwise pick by text, so that arrival order does not matter.
fn prefer_address(new: &str, current: &str) -> bool {
    let key = |url: &str| !url.starts_with("https:");
    (key(new), new) < (key(current), current)
}

/// [`fuse_rrf`] with the names of the town at `near` (Places only): they count as locality
/// matches in `entity_match`.
#[allow(clippy::too_many_arguments)]
pub fn fuse_rrf_with_town(
    // Owned or borrowed: the live search keeps its batches for rescue passes and recording.
    batches: impl AsRef<[(String, Vec<RawHit>)]>,
    queries: &[String],
    category: pirgano_core::SearchCategory,
    near: Option<pirgano_core::GeoNear>,
    allow_domains: &[String],
    deny_domains: &[String],
    max_results: usize,
    town_names: &[String],
    fusion: &pirgano_core::config::Fusion,
) -> Vec<SearchHit> {
    let k = fusion.k;
    let mut profile = build_query_profile(queries, category);
    if matches!(category, pirgano_core::SearchCategory::Places) {
        profile.apply_town(town_names);
    }
    let is_places = matches!(category, pirgano_core::SearchCategory::Places);
    let mut map: HashMap<String, SearchHit> = HashMap::new();

    for (provider, hits) in batches.as_ref() {
        // One list is one opinion of its provider. A page it repeats counts once, at its best
        // position.
        let mut counted = HashSet::new();
        for (rank, hit) in hits.iter().enumerate() {
            // Reject a known geographic contradiction before canonical URL merging.
            if is_places
                && let (Some(anchor), Some(place)) = (near, &hit.place)
                && !crate::place_rank::within_radius(place, anchor)
            {
                continue;
            }
            let Some(canonical) = normalize_url(&hit.url) else {
                continue;
            };
            // Display domains omit www, but an exact www deny rule applies
            // to the actual host, even for an ordinary general search.
            if (!allow_domains.is_empty() || !deny_domains.is_empty())
                && !url::Url::parse(&canonical).ok().is_some_and(|url| {
                    url.host_str().is_some_and(|host| {
                        domain_matches_filter(host, allow_domains, deny_domains)
                    })
                })
            {
                continue;
            }

            // Per-category provider weight (`gemini_search` 2.2 unless configured).
            let key = page_key(&canonical).to_owned();
            let rrf_delta = if counted.insert(key.clone()) {
                fusion.weight(provider) / (k + (rank as f64) + 1.0)
            } else {
                0.0
            };
            match map.entry(key) {
                Entry::Occupied(mut entry) => {
                    let existing = entry.get_mut();
                    if prefer_address(&canonical, &existing.canonical_url) {
                        existing.url.clone_from(&hit.url);
                        existing.canonical_url = canonical;
                    }
                    existing.score += rrf_delta;
                    if !existing.sources.contains(provider) {
                        existing.sources.push(provider.clone());
                    }
                    // Deterministic title merge: always keep the title that best matches the
                    // query (e.g. native-script Wikidata label over Latin "— Wikimedia Commons"),
                    // eliminating arrival-order race conditions between providers. Identical
                    // titles rank the same, so they are not scored.
                    // Preserve verified metadata when the same URL occurs in several lists.
                    let prefer_social = hit.social.as_ref().is_some_and(|incoming| {
                        existing
                            .social
                            .as_ref()
                            .is_none_or(|old| incoming.verified_at > old.verified_at)
                    });
                    if prefer_social {
                        existing.social.clone_from(&hit.social);
                        existing.title.clone_from(&hit.title);
                        existing.snippet.clone_from(&hit.snippet);
                        existing.published_at = hit.published_at.or(existing.published_at);
                    }
                    if existing.social.is_none()
                        && hit.title != existing.title
                        && title_merge_quality(&hit.title, &profile)
                            > title_merge_quality(&existing.title, &profile)
                    {
                        existing.title.clone_from(&hit.title);
                    }
                    if existing.social.is_none() && existing.snippet.len() < hit.snippet.len() {
                        existing.snippet.clone_from(&hit.snippet);
                    }
                    if existing.published_at.is_none() {
                        existing.published_at = hit.published_at;
                    }
                    if let Some(incoming_place) = &hit.place {
                        match &mut existing.place {
                            Some(p) => p.merge_from(incoming_place),
                            None => existing.place = Some(incoming_place.clone()),
                        }
                    }
                }
                Entry::Vacant(entry) => {
                    entry.insert(SearchHit {
                        url: hit.url.clone(),
                        domain: extract_domain(&canonical),
                        canonical_url: canonical,
                        title: hit.title.clone(),
                        snippet: hit.snippet.clone(),
                        sources: vec![provider.clone()],
                        published_at: hit.published_at,
                        score: rrf_delta,
                        entity_match: 0.0,
                        social: hit.social.clone(),
                        place: hit.place.clone(),
                    });
                }
            }
        }
    }

    let mut out: Vec<SearchHit> = map.into_values().collect();

    // General searches rank with their own fitted score (see `general_rank`); entity_match is
    // still computed for the filters that read it. News, tech and travel use it too (+0.12,
    // +0.35 and +0.31 DCG@10 on 10 queries each, replay 2026-12-11); academic stays on
    // entity_match (-0.10 with the general score) and places needs the place scoring.
    let general = matches!(
        category,
        pirgano_core::SearchCategory::General
            | pirgano_core::SearchCategory::Auto
            | pirgano_core::SearchCategory::News
            | pirgano_core::SearchCategory::Tech
            | pirgano_core::SearchCategory::Travel
    )
    .then(|| {
        crate::general_rank::GeneralTerms::new(
            queries.first().map(String::as_str).unwrap_or(""),
            fold_basic,
        )
    })
    .filter(|t| !t.is_empty());
    // MDN already scopes these results to web technologies. For a two-concept
    // comparison keep the same focus at fusion time as in the actual request.
    // Other publishers still need to demonstrate the requested language.
    let mdn_pair = general
        .as_ref()
        .filter(|_| out.iter().any(|hit| hit.sources.iter().any(|s| s == "mdn")))
        .and_then(|_| queries.first())
        .and_then(|query| crate::providers::mdn::comparison(query))
        .map(|pair| crate::general_rank::GeneralTerms::new(&pair, fold_basic))
        .filter(|terms| !terms.is_empty());
    let local_only = batches
        .as_ref()
        .iter()
        .filter(|(_, hits)| !hits.is_empty())
        .all(|(name, _)| name == "social_local");
    for hit in &mut out {
        let (em, penalty) = compute_entity_match(hit, &profile, near, is_places);
        let contact = hit
            .place
            .as_ref()
            .is_some_and(|p| p.phone.is_some() || p.website.is_some() || p.opening_hours.is_some());
        // A shared first word and proximity alone can point at the shop next door.
        // Leave partial matches visible but below the contact promotion threshold.
        let em = if is_places
            && contact
            && !crate::place_rank::name_agrees(&hit.title, queries, &profile.distinctive_terms)
        {
            em.min(0.79)
        } else {
            em
        };
        let (em, penalty) = if is_places && crate::place_rank::missing_locality(hit, town_names) {
            // A same-name branch in another town must not qualify for automatic reading.
            (em.min(0.54), penalty * 0.68)
        } else {
            (em, penalty)
        };
        hit.entity_match = em;
        // The FTS index orders matches by BM25 and observed creator-relative views.
        if local_only {
            continue;
        }
        if let Some(terms) = &general {
            let terms = mdn_pair
                .as_ref()
                .filter(|_| hit.sources.iter().any(|s| s == "mdn"))
                .unwrap_or(terms);
            let body = fold_basic(&format!("{} {}", hit.snippet, hit.url));
            hit.score = terms.score(&fold_basic(&hit.title), &body, hit.score, k);
            if hit
                .sources
                .iter()
                .any(|s| matches!(s.as_str(), "official_docs" | "mdn" | "releases"))
            {
                hit.score *= 1.20;
            }
            continue;
        }
        // Modulate RRF score strongly by entity_match so verified distinctive matches outrank
        // generic city pages, neighboring hotels, and 1-word homonyms.
        hit.score *= (0.25 + 1.15 * (em as f64)) * penalty;
    }

    // Don't let raw openstreetmap.org node/way pages crowd out real web/Wikipedia sources in top-3
    // when real web/Wikipedia hits with decent entity_match are present. Their structured `place`
    // metadata remains available in the returned list.
    if is_places {
        let has_real_web_hit = out
            .iter()
            .any(|h| !h.domain.ends_with("openstreetmap.org") && h.entity_match >= 0.55);
        if has_real_web_hit {
            for hit in &mut out {
                if hit.domain.ends_with("openstreetmap.org") {
                    hit.score *= 0.55;
                }
            }
        }
    }

    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.sources.len().cmp(&a.sources.len()))
            // Ties would otherwise follow HashMap order and change from run to run.
            .then_with(|| a.canonical_url.cmp(&b.canonical_url))
    });
    out.truncate(max_results);
    out
}

/// Applies real recency weighting when `freshness != Any`, so stale posts from
/// providers without native date filters (e.g. Lemmy, OURRS, Wikipedia) cannot
/// outrank genuinely fresh news articles.
/// Ranking steps after fusion, shared by the live search and `pirgano replay`.
fn finish_ranking(
    results: &mut Vec<SearchHit>,
    category: pirgano_core::SearchCategory,
    (freshness, ranked_at): (pirgano_core::Freshness, chrono::DateTime<chrono::Utc>),
    max_per_domain: Option<usize>,
    min_entity_match: Option<f32>,
    require_dated: bool,
    max_results: usize,
) {
    apply_freshness_ranking(results, freshness, ranked_at);
    apply_output_filters(results, max_per_domain, min_entity_match, require_dated);
    if matches!(category, pirgano_core::SearchCategory::Places) && max_per_domain.is_none() {
        diversify_places(results);
    }
    if matches!(category, pirgano_core::SearchCategory::Places) {
        crate::place_rank::retain_contact(results, max_results);
    }
    results.truncate(max_results);
}

/// Fusion plus `finish_ranking` over a recorded search (see `crate::replay`).
pub(crate) fn rank_batches(
    rec: &crate::replay::FusionRecord,
    fusion: &pirgano_core::config::Fusion,
) -> Vec<SearchHit> {
    let mut results = fuse_rrf_with_town(
        &rec.batches,
        &rec.queries,
        rec.category,
        rec.near,
        &rec.allow_domains,
        &rec.deny_domains,
        rec.pre_limit,
        &rec.town_names,
        fusion,
    );
    if matches!(rec.category, pirgano_core::SearchCategory::Places) {
        crate::place_rank::rank(&mut results, rec.place_type.as_deref());
    }
    finish_ranking(
        &mut results,
        rec.category,
        (
            rec.freshness,
            rec.ranked_at.unwrap_or_else(chrono::Utc::now),
        ),
        rec.max_per_domain,
        rec.min_entity_match,
        rec.require_dated,
        rec.max_results,
    );
    results
}

fn apply_freshness_ranking(
    results: &mut [SearchHit],
    freshness: pirgano_core::Freshness,
    now: chrono::DateTime<chrono::Utc>,
) {
    let max_age_days = match freshness {
        pirgano_core::Freshness::Any => return,
        pirgano_core::Freshness::Day => 2.0,
        pirgano_core::Freshness::Week => 10.0,
        pirgano_core::Freshness::Month => 35.0,
    };

    for hit in results.iter_mut() {
        if let Some(dt) = hit.published_at {
            let age_days = (now - dt).num_hours().max(0) as f64 / 24.0;
            if age_days <= max_age_days {
                hit.score *= 1.35;
            } else if age_days <= max_age_days * 3.0 {
                hit.score *= 0.65;
            } else {
                // Stale content (e.g. 2024 post on a `week` query): strong demotion.
                hit.score *= 0.15;
            }
        } else if matches!(
            freshness,
            pirgano_core::Freshness::Day | pirgano_core::Freshness::Week
        ) {
            // Slight decay for undated pages so dated breaking news ranks higher.
            hit.score *= 0.75;
        }
    }

    results.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.sources.len().cmp(&a.sources.len()))
    });
}

/// Applies deterministic caller-defined output filters (`min_entity_match`, `require_dated`,
/// and `max_per_domain`) while preserving rank order.
fn apply_output_filters(
    results: &mut Vec<SearchHit>,
    max_per_domain: Option<usize>,
    min_entity_match: Option<f32>,
    require_dated: bool,
) {
    if let Some(min_em) = min_entity_match {
        let clamped = min_em.clamp(0.0, 1.0);
        results.retain(|h| h.entity_match >= clamped);
    }
    if require_dated {
        results.retain(|h| h.published_at.is_some());
    }
    if let Some(cap) = max_per_domain.filter(|&c| c > 0) {
        let mut counts: HashMap<String, usize> = HashMap::new();
        results.retain(|h| {
            let entry = counts.entry(h.domain.clone()).or_insert(0);
            if *entry < cap {
                *entry += 1;
                true
            } else {
                false
            }
        });
    }
}

fn build_prose_rescue_query(queries: &[String], results: &[SearchHit]) -> Option<String> {
    let orig = queries.first()?.trim();
    // 1. If OSM/Wikidata matched a clean native name that differs from the query (e.g. "ラドリオ"
    //    or "Neumelans" or "Casa Museo Víctor Corral"), search with that exact discovered label!
    if let Some(best_stub) = results.iter().find(|h| {
        h.entity_match >= 0.50
            && (h.domain.ends_with("openstreetmap.org") || h.domain.ends_with("wikidata.org"))
    }) {
        let clean_title = best_stub
            .title
            .split(&['—', '|', '('][..])
            .next()
            .unwrap_or("")
            .trim();
        if clean_title.chars().count() >= 3 && !clean_title.eq_ignore_ascii_case(orig) {
            return Some(clean_title.to_string());
        }
    }
    // 2. Otherwise strip descriptive architectural sub-part prefix, leading generic place prefix,
    //    or trailing regional noise word
    let stripped =
        crate::query_utils::normalize_catalogue_place_query(&strip_search_operators(orig));
    if let Some(parent) = crate::query_utils::extract_parent_monument_query(&stripped) {
        return Some(parent);
    }
    const PREFIXES: &[&str] = &[
        "residenza ",
        "parroquia de ",
        "parròquia de ",
        "parroquia ",
        "parròquia ",
        "casa museo ",
        "antic convent ",
        "iglesia de ",
        "iglesia ",
        "chiesa di ",
        "chiesa ",
        "església de ",
        "esglesia de ",
        "ermita de ",
        "ermita ",
        "playa de ",
        "playa ",
        "escadas da ",
        "museo ",
        "ponte ",
    ];
    let lc = stripped.to_lowercase();
    for p in PREFIXES {
        if lc.starts_with(p) {
            let skip = p.chars().count();
            let rest: String = stripped.chars().skip(skip).collect();
            let rest = rest.trim();
            if rest.chars().count() >= 4 {
                return Some(rest.to_string());
            }
        }
    }
    let words: Vec<&str> = stripped.split_whitespace().collect();
    if words.len() >= 4 {
        return Some(words[..words.len() - 1].join(" "));
    }
    None
}

/// Preserve additional pages (e.g. hours and tickets) when there are no
/// other credible matches. An explicit max_per_domain still applies strictly.
fn diversify_places(results: &mut [SearchHit]) {
    let mut counts = HashMap::new();
    for h in results.iter_mut() {
        let n = counts.entry(h.domain.clone()).or_insert(0);
        *n += 1;
        if *n > 2 {
            h.score *= 0.50;
        }
    }
    results.sort_by(|a, b| b.score.total_cmp(&a.score));
}

pub(crate) fn fold_basic(s: &str) -> String {
    // Fusion folds every title and snippet; ASCII has no accents to strip.
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    s.chars().map(pirgano_core::tokens::fold_letter).collect()
}

struct QueryProfile {
    all_terms: Vec<String>,
    distinctive_terms: Vec<String>,
    generic_type_terms: Vec<String>,
    locality_term: Option<String>,
    locality_aliases: Vec<String>,
    lead_token: Option<String>,
    lead_distinctive: Option<String>,
    wants_lodging: bool,
    query_is_cjk: bool,
}

const GENERIC_PLACE_TOKENS: &[&str] = &[
    "casa",
    "palacio",
    "palazzo",
    "calle",
    "carrer",
    "via",
    "plaza",
    "piazza",
    "parque",
    "parco",
    "park",
    "monumento",
    "monument",
    "memorial",
    "church",
    "iglesia",
    "chiesa",
    "esglesia",
    "igreja",
    "parrocchia",
    "parroquia",
    "paroquial",
    "cafe",
    "caffe",
    "coffee",
    "bar",
    "pub",
    "hotel",
    "hostal",
    "hostel",
    "praia",
    "playa",
    "spiaggia",
    "beach",
    "mount",
    "pico",
    "lago",
    "ponte",
    "torre",
    "rocca",
    "fundacion",
    "pintor",
    "santa",
    "san",
    "santo",
    "saint",
    "old",
    "town",
    "roastery",
    "abrigo",
    "panoramica",
    "storia",
    "tutte",
    "guerre",
    "baia",
    "atrio",
    "chafariz",
    "arvore",
    "isolada",
    "cruzamento",
    "museo",
    "museum",
    "villa",
    "monastero",
    "romana",
    "medieval",
    "jardim",
    "jardin",
    "garden",
    "station",
    "residenza",
    "ansitz",
    "castello",
    "castillo",
    "castle",
    "convent",
    "convento",
    "faro",
    "lighthouse",
    "antic",
    "antiguo",
    "antigua",
    "roman",
    "catholic",
    "parish",
    "baptist",
    "methodist",
    "presbyterian",
    "episcopal",
    "lutheran",
    "evangelical",
    "orthodox",
    "catolica",
    "cattolica",
    "cave",
    "cueva",
    "gruta",
    "grotta",
    "grotte",
    "tomb",
    "cairn",
    "dolmen",
    "menhir",
    "menhire",
    "chapel",
    "capella",
    "capilla",
    "ermita",
    "ermida",
    "bandstand",
    "onsen",
    "amphitheatre",
    "anfiteatro",
    "chalet",
    "portada",
    "romanica",
    "dins",
    "fachada",
    "interior",
    "escadas",
    "escadaria",
    "square",
    "rua",
];

impl QueryProfile {
    /// Adds the town at `near` (all its names) as locality aliases, so a page naming it passes
    /// the locality check. Query words that spell the town move from the distinctive terms to the
    /// locality, unless no non-generic distinctive word would be left ("Castello di Rezzo").
    fn apply_town(&mut self, town_names: &[String]) {
        let mut town_words: std::collections::HashSet<String> = std::collections::HashSet::new();
        for name in town_names {
            let folded = fold_basic(name.trim());
            if folded.is_empty() {
                continue;
            }
            for w in folded
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.chars().count() >= 3)
            {
                town_words.insert(w.to_string());
            }
            if !self.locality_aliases.contains(&folded) {
                self.locality_aliases.push(folded);
            }
        }
        let remaining: Vec<String> = self
            .distinctive_terms
            .iter()
            .filter(|t| !town_words.contains(t.as_str()))
            .cloned()
            .collect();
        let keeps_a_name = remaining
            .iter()
            .any(|t| !GENERIC_PLACE_TOKENS.contains(&t.as_str()));
        if keeps_a_name && remaining.len() < self.distinctive_terms.len() {
            self.lead_distinctive = remaining.first().cloned();
            self.distinctive_terms = remaining;
        }
    }
}

fn build_query_profile(queries: &[String], category: pirgano_core::SearchCategory) -> QueryProfile {
    let mut seen = std::collections::HashSet::new();
    let mut all_terms = Vec::new();
    let mut query_is_cjk = false;
    let joined_lc = queries.join(" ").to_lowercase();

    let wants_lodging = matches!(
        true,
        _ if ["hotel", "hostal", "hostel", "alojamiento", "resort", "camping", "parador", "ryokan", "b&b", "apartamento", "apartment", "inn", "pousada", "albergo"]
            .iter()
            .any(|w| joined_lc.contains(w))
    );

    let mut first_query_tokens: Vec<String> = Vec::new();
    let mut first_query_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut extra_locality_tokens: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let is_places = matches!(category, pirgano_core::SearchCategory::Places);

    if is_places {
        if let Some(q0) = queries.first() {
            let stripped0 = strip_search_operators(q0);
            // 1. Bilingual slash/hyphen-separated locality names (e.g. "l'Alguer/Alghero",
            // "Donostia/San Sebastián", "Soraluze-Placencia"): treat ALL halves as locality aliases
            // so neither half is required as a distinctive entity word.
            for raw_w in stripped0.split_whitespace() {
                if raw_w.contains('/') || raw_w.contains('-') {
                    for sub in fold_basic(raw_w).split(|c: char| !c.is_alphanumeric()) {
                        if sub.chars().count() >= 3 {
                            extra_locality_tokens.insert(sub.to_string());
                        }
                    }
                }
            }
            // 2. Multi-word comma-separated parish/locality tail
            // (e.g. "Jardim Antero de Figueiredo Aldoar, Foz do Douro e Nevogilde Portugal"):
            // when >= 2 significant words follow a comma and >= 3 words precede it, mark the comma tail
            // and the immediately preceding town word ("Aldoar") as locality tokens.
            if let Some((before_comma, after_comma)) = stripped0.split_once(',') {
                let before_words: Vec<&str> = before_comma.split_whitespace().collect();
                let after_toks: Vec<String> = fold_basic(after_comma)
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|t| t.chars().count() >= 3)
                    .filter(|t| {
                        !matches!(
                            *t,
                            "espana"
                                | "spain"
                                | "italia"
                                | "italy"
                                | "portugal"
                                | "scotland"
                                | "escocia"
                                | "japan"
                                | "japon"
                                | "united"
                                | "kingdom"
                                | "france"
                                | "francia"
                                | "germany"
                                | "alemania"
                                | "del"
                                | "las"
                                | "los"
                        )
                    })
                    .map(String::from)
                    .collect();
                if before_words.len() >= 3 && after_toks.len() >= 2 {
                    for t in after_toks {
                        extra_locality_tokens.insert(t);
                    }
                    if let Some(last_before) = before_words.last() {
                        for sub in fold_basic(last_before).split(|c: char| !c.is_alphanumeric()) {
                            if sub.chars().count() >= 3 {
                                extra_locality_tokens.insert(sub.to_string());
                            }
                        }
                    }
                } else if (1..=2).contains(&before_words.len()) && after_toks.len() >= 2 {
                    // Leading "City, Place Name" (e.g. "Glasgow, Saint Georges Square"):
                    // treat the leading city before the comma as a locality token, not the entity lead!
                    for bw in &before_words {
                        for sub in fold_basic(bw).split(|c: char| !c.is_alphanumeric()) {
                            if sub.chars().count() >= 3 {
                                extra_locality_tokens.insert(sub.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    for (qi, q) in queries.iter().enumerate() {
        if q.chars().any(|c| {
            matches!(
                c as u32,
                0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
            )
        }) {
            query_is_cjk = true;
        }
        let stripped =
            crate::query_utils::normalize_catalogue_place_query(&strip_search_operators(q));
        for tok in fold_basic(&stripped).split(|c: char| !c.is_alphanumeric()) {
            let is_non_latin = tok.chars().any(|c| c as u32 > 0x024F);
            let min_len = if is_non_latin { 2 } else { 3 };
            if tok.chars().count() < min_len {
                continue;
            }
            if matches!(
                tok,
                "del"
                    | "las"
                    | "los"
                    | "una"
                    | "uno"
                    | "con"
                    | "por"
                    | "para"
                    | "the"
                    | "and"
                    | "for"
                    | "von"
                    | "bei"
                    | "sur"
                    | "della"
                    | "delle"
                    | "degli"
                    | "dei"
                    | "espana"
                    | "spain"
                    | "italia"
                    | "italy"
                    | "portugal"
                    | "scotland"
                    | "escocia"
                    | "japan"
                    | "japon"
                    | "united"
                    | "kingdom"
                    | "france"
                    | "francia"
                    | "germany"
                    | "alemania"
            ) {
                continue;
            }
            if qi == 0 {
                *first_query_counts.entry(tok.to_string()).or_insert(0) += 1;
                if !first_query_tokens.iter().any(|t| t == tok) {
                    first_query_tokens.push(tok.to_string());
                }
            }
            if seen.insert(tok.to_string()) {
                all_terms.push(tok.to_string());
            }
        }
    }

    let locality_term = if is_places && first_query_tokens.len() >= 2 {
        first_query_tokens.last().cloned()
    } else {
        None
    };

    // Tokens repeated >= 2 times in the primary query (e.g. "Fontaneto" and "Agogna" in
    // "Circolo di Fontaneto d Agogna Fontaneto d'Agogna") belong to the municipality name,
    // NOT the distinctive entity name, preventing civic libraries/town halls from scoring 1.0!
    let repeated_locality_tokens: std::collections::HashSet<String> = if is_places {
        first_query_counts
            .into_iter()
            .filter_map(|(tok, cnt)| (cnt >= 2).then_some(tok))
            .collect()
    } else {
        std::collections::HashSet::new()
    };

    let mut locality_aliases: Vec<String> = Vec::new();
    if let Some(ref l) = locality_term {
        locality_aliases.push(l.clone());
    }
    for t in &extra_locality_tokens {
        if !locality_aliases.iter().any(|x| x == t) {
            locality_aliases.push(t.clone());
        }
    }
    // Basque locative gentilics ("Soraluzeko" when town "Soraluze" is in locality aliases)
    // act as locality modifiers, not the distinctive building name!
    if is_places {
        let mut basque_gentilics: Vec<String> = Vec::new();
        for tok in &all_terms {
            let matched = [tok.strip_suffix("ko"), tok.strip_suffix("eko")]
                .into_iter()
                .flatten()
                .any(|stem| stem.len() >= 4 && locality_aliases.iter().any(|l| l == stem));
            if matched {
                basque_gentilics.push(tok.clone());
            }
        }
        for bg in basque_gentilics {
            extra_locality_tokens.insert(bg.clone());
            if !locality_aliases.iter().any(|x| x == &bg) {
                locality_aliases.push(bg);
            }
        }
    }

    let distinctive_terms: Vec<String> = if is_places {
        let filtered: Vec<String> = all_terms
            .iter()
            .filter(|t| {
                locality_term.as_deref() != Some(t.as_str())
                    && !repeated_locality_tokens.contains(t.as_str())
                    && !extra_locality_tokens.contains(t.as_str())
                    && !GENERIC_PLACE_TOKENS.contains(&t.as_str())
            })
            .cloned()
            .collect();
        if !filtered.is_empty() {
            filtered
        } else {
            // If repeated town tokens (e.g. "Sant Hilari" in "Portada Romànica Dins l'Església
            // de Sant Hilari Sant Hilari Sacalm") wiped out everything, keep the non-generic
            // repeated tokens before falling back to all_terms (which would pick "portada"!).
            let with_repeated: Vec<String> = all_terms
                .iter()
                .filter(|t| {
                    locality_term.as_deref() != Some(t.as_str())
                        && !extra_locality_tokens.contains(t.as_str())
                        && !GENERIC_PLACE_TOKENS.contains(&t.as_str())
                })
                .cloned()
                .collect();
            if !with_repeated.is_empty() {
                with_repeated
            } else {
                all_terms.clone()
            }
        }
    } else {
        all_terms.clone()
    };

    let generic_type_terms: Vec<String> = if is_places {
        all_terms
            .iter()
            .filter(|t| GENERIC_PLACE_TOKENS.contains(&t.as_str()))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };

    let lead_token = first_query_tokens.first().cloned();
    let lead_distinctive = distinctive_terms.first().cloned();

    QueryProfile {
        all_terms,
        distinctive_terms,
        generic_type_terms,
        locality_term,
        locality_aliases,
        lead_token,
        lead_distinctive,
        wants_lodging,
        query_is_cjk,
    }
}

fn is_unwanted_lodging_hit(hit: &SearchHit) -> bool {
    let u = hit.canonical_url.to_ascii_lowercase();
    let t = hit.title.to_lowercase();
    const DOMAINS: &[&str] = &[
        "booking.com",
        "airbnb.",
        "kayak.",
        "hostelworld.",
        "expedia.",
        "hotels.com",
        "agoda.",
        "trivago.",
        "vrbo.",
        "ubereats.",
        "babysits.",
        "toptata.",
        "dansommer.",
        "mediavacation",
        "mediavacanze",
        "mediavacaciones",
        "bedroomvillas.",
        "sunnysteve.",
        "hotelmar.",
        "hotelcosta.",
        "ohotel.",
        "quehoteles.",
        "secretplaces.",
        "sunotel.",
        "theweatheroutlook.",
        "free2move.",
        "navitime.",
        "eurostarshotels.",
        "easyjet.com",
        "casa.sapo.pt",
        "idealista.",
        "imovirtual.",
        "fotocasa.",
        "habitaclia.",
        "pisos.com",
        "rightmove.",
        "zoopla.",
        "immobiliare.it",
        "casa.it",
        "seloger.com",
        "holidu.",
        "hometogo.",
    ];
    const TITLES: &[&str] = &[
        "vacation rental",
        "alquiler vacaciones",
        "ferienhaus",
        "case vacanze",
        "3-bedroom",
        "2-bedroom",
        "1-bedroom",
        "apartamento a ",
        "apartment near",
        "weather forecast",
        "canguro en ",
        "babysitting",
        "adults friendly",
        "boutique hotel",
        "hostal ",
        "hotel ",
        " suites",
        "guesthouse",
        "guest house",
        "motel ",
        "b&b",
        "casas para venda",
        "comprar-apartamentos",
        "imobiliário",
        "imobiliario",
        "inmobiliaria",
        "real estate",
    ];
    let has_lodging_word = t.split(|c: char| !c.is_alphanumeric()).any(|w| {
        matches!(
            w,
            "hotel"
                | "hostel"
                | "hostal"
                | "motel"
                | "ryokan"
                | "albergo"
                | "apartamento"
                | "apartamentos"
                | "apartment"
                | "apartments"
        )
    });
    DOMAINS.iter().any(|d| u.contains(d))
        || TITLES.iter().any(|c| t.contains(c))
        || has_lodging_word
}

fn is_biography_or_surname_wiki(hit: &SearchHit) -> bool {
    if !hit.domain.contains("wikipedia.org") {
        return false;
    }
    let t = hit.title.to_lowercase();
    t.contains("(mp)")
        || t.contains("(politician)")
        || t.contains("(cricketer)")
        || t.contains("(footballer)")
        || t.contains("(surname)")
        || t.contains("(actor)")
        || t.contains("(singer)")
        || t.contains("(writer)")
        || t.contains("(composer)")
}

fn title_merge_quality(title: &str, profile: &QueryProfile) -> (usize, usize, bool, usize) {
    let tf = fold_basic(title);
    let romaji = kana_to_romaji(title);
    let mut dist_hits = 0usize;
    for t in &profile.distinctive_terms {
        if tf.contains(t.as_str()) || (!romaji.is_empty() && kana_matches_latin_token(&romaji, t)) {
            dist_hits += 1;
        }
    }
    let mut all_hits = 0usize;
    for t in &profile.all_terms {
        if tf.contains(t.as_str()) || (!romaji.is_empty() && kana_matches_latin_token(&romaji, t)) {
            all_hits += 1;
        }
    }
    let clean_native = !title.ends_with(" — Wikimedia Commons")
        && !title.starts_with("Category:")
        && !title.contains(".org — ")
        && !title.contains(".com — ")
        && !(title.starts_with('Q') && title[1..].chars().all(|c| c.is_ascii_digit()));
    (dist_hits, all_hits, clean_native, title.chars().count())
}

fn compute_entity_match(
    hit: &SearchHit,
    profile: &QueryProfile,
    near: Option<pirgano_core::GeoNear>,
    is_places: bool,
) -> (f32, f64) {
    if profile.all_terms.is_empty() {
        return (0.5, 1.0);
    }
    let title_f = fold_basic(&hit.title);
    let body_f = fold_basic(&format!("{} {}", hit.snippet, hit.canonical_url));
    let title_romaji = kana_to_romaji(&hit.title);

    // 1. Distinctive entity terms (75% weight): MUST match for a high entity_match!
    let mut dist_score_sum = 0.0_f32;
    let mut dist_matched_count = 0usize;
    for t in &profile.distinctive_terms {
        if title_f.contains(t.as_str()) {
            dist_score_sum += 1.0;
            dist_matched_count += 1;
        } else if t.is_ascii()
            && t.len() >= 6
            && t.ends_with('s')
            && title_f.contains(&t[..t.len() - 1])
        {
            // Plural / possessive spelling match (e.g. "Georges" <-> "George", "Covenanters" <-> "Covenanter")
            dist_score_sum += 0.85;
            dist_matched_count += 1;
        } else if !title_romaji.is_empty() && kana_matches_latin_token(&title_romaji, t) {
            // Cross-script Japanese Katakana/Hiragana match (e.g. "Ladrio" <-> "ラドリオ" -> "radorio")
            dist_score_sum += 0.90;
            dist_matched_count += 1;
        } else if fuzzy_word_in(&title_f, t) {
            // One-letter spelling variant of a long word ("Donnolly" <-> "Donolly",
            // "Druidibeag" <-> "Druidibeg", "Mediaval" <-> "Medieval").
            dist_score_sum += 0.85;
            dist_matched_count += 1;
        } else if body_f.contains(t.as_str())
            || (t.is_ascii()
                && t.len() >= 6
                && t.ends_with('s')
                && body_f.contains(&t[..t.len() - 1]))
        {
            dist_score_sum += 0.55;
            dist_matched_count += 1;
        } else if fuzzy_word_in(&body_f, t) {
            dist_score_sum += 0.50;
            dist_matched_count += 1;
        } else if let Some(stem) = cjk_prefix_stem(t) {
            // e.g. "梅宮神苑" (Umenomiya Garden) matching parent complex "梅宮大社" (Umenomiya Shrine)
            if title_f.contains(&stem) {
                dist_score_sum += 0.80;
                dist_matched_count += 1;
            } else if body_f.contains(&stem) {
                dist_score_sum += 0.45;
                dist_matched_count += 1;
            }
        }
    }
    let dist_ratio = if profile.distinctive_terms.is_empty() {
        0.0
    } else {
        (dist_score_sum / (profile.distinctive_terms.len() as f32)).clamp(0.0, 1.0)
    };

    // Bidirectional cross-script rescue: Japanese query ("梅宮神苑") <-> English Wikipedia
    // ("Umenomiya Taisha") OR Latin query ("Ladrio") <-> Japanese article ("ラドリオ")
    // when physically verified within <= 150 m of target coordinates.
    let hit_is_cjk = hit.title.chars().any(|c| {
        matches!(
            c as u32,
            0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
        )
    });
    let ultra_close_verified = hit
        .place
        .as_ref()
        .and_then(|p| p.distance_km)
        .is_some_and(|d| d <= 0.15);
    if dist_matched_count == 0 {
        let is_commons_file = hit
            .canonical_url
            .contains("commons.wikimedia.org/wiki/File:");
        if is_places
            && !is_commons_file
            && (profile.query_is_cjk != hit_is_cjk)
            && ultra_close_verified
        {
            return (0.72, 1.0);
        }
        // Hard cap: without ANY distinctive entity token match, never inflate score via distance!
        let fallback_overlap = profile
            .all_terms
            .iter()
            .filter(|t| title_f.contains(t.as_str()) || body_f.contains(t.as_str()))
            .count() as f32
            / (profile.all_terms.len() as f32);
        let capped = (fallback_overlap * 0.30).min(0.25);
        return (((capped * 100.0).round() / 100.0), 0.45);
    }

    // 2. Context terms (locality + structural place words = 25% weight)
    let mut ctx_hits = 0.0_f32;
    for t in &profile.all_terms {
        if title_f.contains(t.as_str()) {
            ctx_hits += 1.0;
        } else if !title_romaji.is_empty() && kana_matches_latin_token(&title_romaji, t) {
            ctx_hits += 0.9;
        } else if body_f.contains(t.as_str()) {
            ctx_hits += 0.6;
        }
    }
    let ctx_ratio = (ctx_hits / (profile.all_terms.len() as f32)).clamp(0.0, 1.0);

    let mut score = (0.75 * dist_ratio + 0.25 * ctx_ratio).clamp(0.0, 1.0);
    let mut rank_penalty = 1.0_f64;

    // 2b. Leading-anchor check for multi-word Places queries (e.g. a 1-3 word monument followed by a
    //     4-5 word Portuguese civil parish like "Pelourinho Nossa Senhora da Conceição e São Bartolomeu"):
    //     track whether the leading entity word(s) matched so step 4 never inflates parish-only hits.
    let mut missed_lead_anchor = false;
    if is_places && profile.all_terms.len() >= 4 {
        let matches_term = |tok: &str, in_body: bool| {
            let sing = (tok.is_ascii() && tok.len() >= 6 && tok.ends_with('s'))
                .then(|| &tok[..tok.len() - 1]);
            title_f.contains(tok)
                || sing.is_some_and(|s| title_f.contains(s))
                || (!title_romaji.is_empty() && kana_matches_latin_token(&title_romaji, tok))
                || fuzzy_word_in(&title_f, tok)
                || (in_body
                    && (body_f.contains(tok)
                        || sing.is_some_and(|s| body_f.contains(s))
                        || fuzzy_word_in(&body_f, tok)))
        };
        let lead_in_title = profile
            .lead_distinctive
            .as_deref()
            .is_some_and(|t| matches_term(t, false))
            || profile
                .lead_token
                .as_deref()
                .filter(|t| !GENERIC_PLACE_TOKENS.contains(t))
                .is_some_and(|t| matches_term(t, false));
        let lead_anywhere = lead_in_title
            || profile
                .lead_distinctive
                .as_deref()
                .is_some_and(|t| matches_term(t, true))
            || profile
                .lead_token
                .as_deref()
                .filter(|t| !GENERIC_PLACE_TOKENS.contains(t))
                .is_some_and(|t| matches_term(t, true));

        let loc_in_title_or_body = profile
            .locality_term
            .as_deref()
            .is_some_and(|l| title_f.contains(l) || body_f.contains(l));
        let close_verified = hit
            .place
            .as_ref()
            .and_then(|p| p.distance_km)
            .is_some_and(|d| d <= 0.40);

        if !lead_anywhere {
            missed_lead_anchor = true;
        } else if (ultra_close_verified || (close_verified && loc_in_title_or_body))
            && lead_in_title
        {
            // Physically verified <= 150m (or <= 400m with matching locality, e.g. beaches/parks)
            // + exact leading entity match in title!
            score = score.max(0.92);
        }
    }

    // 3. Locality verification when no coordinates are present on a Places hit
    //    (skip when scripts differ, e.g. Latin "Tokyo" vs Japanese "東京/千代田区").
    let has_verified_geo = hit.place.as_ref().and_then(|p| p.distance_km).is_some();
    if is_places && !has_verified_geo && (profile.query_is_cjk == hit_is_cjk) {
        if !profile.locality_aliases.is_empty() {
            let full_hay = format!("{title_f} {body_f}");
            let any_loc_matched = profile
                .locality_aliases
                .iter()
                .any(|loc| full_hay.contains(loc.as_str()));
            if !any_loc_matched {
                // Strong multi-word exact title matches (e.g. "Casa-Museo de Víctor Corral"
                // mentioning parish "Baamonde" instead of municipality "Begonte") OR Portuguese
                // multi-parish unions (where tourist guides list "Porto" instead of "Vitória")
                // with exact distinctive + place-type match get a mild penalty; weak matches
                // keep the strict 0.55 locality penalty.
                let multi_parish_type_ok = profile.locality_aliases.len() >= 3
                    && dist_ratio >= 0.90
                    && profile
                        .generic_type_terms
                        .iter()
                        .any(|gt| place_type_matches(&full_hay, gt));
                if (profile.distinctive_terms.len() >= 2 && dist_ratio >= 0.90)
                    || multi_parish_type_ok
                {
                    score *= 0.82;
                    rank_penalty *= 0.85;
                } else {
                    score *= 0.55;
                    rank_penalty *= 0.65;
                }
            }
        }
    }

    // 3b. Single-distinctive-word disambiguation guard: when the query has a place-type word
    // (e.g. "Café Gelo Lisboa" -> distinctive=["gelo"], type=["cafe"]) and ONLY 1 distinctive
    // word, an unverified web page mentioning "gelo" ("ice" / megayacht "classe de gelo" /
    // "quebra-gelo") WITHOUT any place-type word ("cafe"/"coffee") must not score 0.9+!
    if is_places
        && !ultra_close_verified
        && profile.distinctive_terms.len() == 1
        && !profile.generic_type_terms.is_empty()
    {
        let full_hay = format!("{title_f} {body_f}");
        let type_matched = profile
            .generic_type_terms
            .iter()
            .any(|gt| place_type_matches(&full_hay, gt));
        if !type_matched {
            score = score.min(0.42);
            rank_penalty *= 0.45;
        }
    }

    // 4. Modest geo-proximity bonus (ONLY when lead entity anchor matched!)
    if !missed_lead_anchor {
        if let (Some(n), Some(place)) = (near, &hit.place) {
            if let Some(d) = place.distance_km {
                if d <= 0.3 {
                    score = (score + 0.12).min(1.0);
                } else if d <= n.clamped_radius_km() {
                    score = (score + 0.06).min(1.0);
                }
            }
        }
    } else {
        // Matched only trailing parish/locality words, NOT the actual entity!
        score = score.min(0.30);
        rank_penalty *= 0.45;
    }

    // 5. Penalize unwanted lodging/OTA spam, conflicting institutions (e.g. Colegio/Sanitas for
    //    a Parroquia), bureaucratic council motions, and person biographies in Places queries.
    if is_places && !profile.wants_lodging && is_unwanted_lodging_hit(hit) {
        score *= 0.25;
        rank_penalty *= 0.15;
    }
    if is_places && is_biography_or_surname_wiki(hit) {
        score *= 0.20;
        rank_penalty *= 0.10;
    }
    if is_places && is_conflicting_place_institution(hit, &title_f, &body_f, profile) {
        score = score.min(0.35);
        rank_penalty *= 0.25;
    }
    if is_places && is_bureaucratic_municipal_hit(hit, &title_f) {
        score *= 0.55;
        rank_penalty *= 0.35;
    }
    // 5b. Wikivoyage city/district guide guard: a broad district guide (e.g. "Edinburgh/Old Town")
    // whose title matches NONE of the venue's distinctive terms (e.g. "Cowgate Central") must not
    // masquerade as that specific venue's page just because the guide mentions the street name.
    if is_places && hit.domain.contains("wikivoyage.org") {
        let title_matches_distinctive = profile
            .distinctive_terms
            .iter()
            .any(|t| title_f.contains(t.as_str()));
        if !title_matches_distinctive {
            score = score.min(0.35);
            rank_penalty *= 0.25;
        }
    }

    (((score * 100.0).round() / 100.0), rank_penalty)
}

/// Detects clear place-type homonym conflicts such as a school (`colegio`, `primary school`),
/// health clinic/insurer (`sanitas`, `clínica`), or parking garage matching a query for a
/// parish/church, museum, monument, or park.
fn is_conflicting_place_institution(
    hit: &SearchHit,
    title_f: &str,
    body_f: &str,
    profile: &QueryProfile,
) -> bool {
    if profile.generic_type_terms.is_empty() {
        return false;
    }
    const CONFLICTING_INSTITUTIONS: &[&str] = &[
        "colegio",
        "col·legi",
        "collegi",
        "ceip",
        "escuela",
        "instituto",
        "primary school",
        "high school",
        "academy",
        "educacio infantil",
        "educacion infantil",
        "mestreacasa",
        "sanitas",
        "clinica",
        "centro medico",
        "hospital",
        "farmacia",
        "dentista",
        "inmobiliaria",
        "abogados",
        "notaria",
        "peluqueria",
        "supermercado",
        "aparcamiento",
        "parking",
        "guarderia",
        "autoescuela",
    ];
    // Never penalize if the query itself asked for a school/clinic/parking (exact word match,
    // not substring — otherwise "san" would match "sanitas"!).
    if profile.all_terms.iter().any(|t| {
        CONFLICTING_INSTITUTIONS
            .iter()
            .any(|c| t == c || c.split_whitespace().any(|cw| cw == t.as_str()))
    }) {
        return false;
    }
    let title_and_url = format!("{title_f} {}", fold_basic(&hit.canonical_url));
    let hit_is_conflicting = CONFLICTING_INSTITUTIONS
        .iter()
        .any(|c| title_and_url.contains(c));
    if !hit_is_conflicting {
        return false;
    }
    // Only keep if the title/URL explicitly confirms a REAL place type (exclude honorifics like
    // "san"/"santa"/"saint" so "Colegio San José" doesn't satisfy "Parroquia San José"!).
    const HONORIFICS: &[&str] = &[
        "san", "santa", "santo", "saint", "old", "town", "romana", "medieval",
    ];
    let real_types: Vec<&String> = profile
        .generic_type_terms
        .iter()
        .filter(|gt| !HONORIFICS.contains(&gt.as_str()))
        .collect();
    if real_types.is_empty() {
        return false;
    }
    let full = format!("{title_and_url} {body_f}");
    let title_confirms_type = real_types
        .iter()
        .any(|gt| place_type_matches(&title_and_url, gt));
    !title_confirms_type && !full.contains("parroquia")
}

/// Detects bureaucratic council minutes, political motions, tenders, and official gazettes
/// (e.g. `santander.es/.../mocion-...`) that drown out real venue/guide pages.
fn is_bureaucratic_municipal_hit(hit: &SearchHit, title_f: &str) -> bool {
    let u = hit.canonical_url.to_ascii_lowercase();
    const URL_NOISE: &[&str] = &[
        "/mocion",
        "/mociones",
        "/pleno",
        "/actas/",
        "/boletin",
        "/bop/",
        "/licitacion",
        "/contratacion",
        "/expediente",
        "/ordenanza",
        "/resolucion",
        "/decreto",
        "/propuestas-grupos-politicos",
        "/grupo-municipal-",
    ];
    const TITLE_NOISE: &[&str] = &[
        "mocion ",
        "pleno ordinario",
        "orden del dia",
        "sesion ordinaria",
        "boletin oficial",
        "licitacion",
        "expediente de contratacion",
        "acuerdo de pleno",
        "pregunta:",
        "pregunta conjunta",
    ];
    URL_NOISE.iter().any(|p| u.contains(p)) || TITLE_NOISE.iter().any(|p| title_f.contains(p))
}

/// Pure-Rust Katakana/Hiragana -> Romaji transliterator so Latin place names (e.g. "Ladrio")
/// match Japanese katakana titles (e.g. "ラドリオ" -> "radorio") with zero dependencies.
fn kana_to_romaji(s: &str) -> String {
    if s.is_ascii() {
        return String::new();
    }
    let chars: Vec<char> = s
        .chars()
        .map(|c| {
            // Normalize Katakana (U+30A1..=U+30F6) to Hiragana (U+3041..=U+3096)
            let code = c as u32;
            if (0x30A1..=0x30F6).contains(&code) {
                char::from_u32(code - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect();
    if !chars
        .iter()
        .any(|&c| (0x3041..=0x3096).contains(&(c as u32)))
    {
        return String::new();
    }

    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        // Small tsu (gemination)
        if c == 'っ' {
            i += 1;
            continue;
        }
        // Prolonged sound mark (ー)
        if c == 'ー' {
            i += 1;
            continue;
        }
        // Digraphs (きゃ, しゅ, ちょ, ふぁ, てぃ, でぃ, etc.)
        if let Some(n) = next {
            let dig = match (c, n) {
                ('き', 'ゃ') => Some("kya"),
                ('き', 'ゅ') => Some("kyu"),
                ('き', 'ょ') => Some("kyo"),
                ('し', 'ゃ') => Some("sha"),
                ('し', 'ゅ') => Some("shu"),
                ('し', 'ょ') => Some("sho"),
                ('ち', 'ゃ') => Some("cha"),
                ('ち', 'ゅ') => Some("chu"),
                ('ち', 'ょ') => Some("cho"),
                ('に', 'ゃ') => Some("nya"),
                ('に', 'ゅ') => Some("nyu"),
                ('に', 'ょ') => Some("nyo"),
                ('ひ', 'ゃ') => Some("hya"),
                ('ひ', 'ゅ') => Some("hyu"),
                ('ひ', 'ょ') => Some("hyo"),
                ('み', 'ゃ') => Some("mya"),
                ('み', 'ゅ') => Some("myu"),
                ('み', 'ょ') => Some("myo"),
                ('り', 'ゃ') => Some("rya"),
                ('り', 'ゅ') => Some("ryu"),
                ('り', 'ょ') => Some("ryo"),
                ('ぎ', 'ゃ') => Some("gya"),
                ('ぎ', 'ゅ') => Some("gyu"),
                ('ぎ', 'ょ') => Some("gyo"),
                ('じ', 'ゃ') => Some("ja"),
                ('じ', 'ゅ') => Some("ju"),
                ('じ', 'ょ') => Some("jo"),
                ('び', 'ゃ') => Some("bya"),
                ('び', 'ゅ') => Some("byu"),
                ('び', 'ょ') => Some("byo"),
                ('ぴ', 'ゃ') => Some("pya"),
                ('ぴ', 'ゅ') => Some("pyu"),
                ('ぴ', 'ょ') => Some("pyo"),
                ('ふ', 'ぁ') => Some("fa"),
                ('ふ', 'ぃ') => Some("fi"),
                ('ふ', 'ぇ') => Some("fe"),
                ('ふ', 'ぉ') => Some("fo"),
                ('て', 'ぃ') => Some("ti"),
                ('で', 'ぃ') => Some("di"),
                ('と', 'ぅ') => Some("tu"),
                ('ど', 'ぅ') => Some("du"),
                ('う', 'ぃ') => Some("wi"),
                ('う', 'ぇ') => Some("we"),
                ('う', 'ぉ') => Some("wo"),
                _ => None,
            };
            if let Some(r) = dig {
                out.push_str(r);
                i += 2;
                continue;
            }
        }
        let mono = match c {
            'あ' | 'ぁ' => "a",
            'い' | 'ぃ' => "i",
            'う' | 'ぅ' => "u",
            'え' | 'ぇ' => "e",
            'お' | 'ぉ' => "o",
            'か' => "ka",
            'き' => "ki",
            'く' => "ku",
            'け' => "ke",
            'こ' => "ko",
            'さ' => "sa",
            'し' => "shi",
            'す' => "su",
            'せ' => "se",
            'そ' => "so",
            'た' => "ta",
            'ち' => "chi",
            'つ' => "tsu",
            'て' => "te",
            'と' => "to",
            'な' => "na",
            'に' => "ni",
            'ぬ' => "nu",
            'ね' => "ne",
            'の' => "no",
            'は' => "ha",
            'ひ' => "hi",
            'ふ' => "fu",
            'へ' => "he",
            'ほ' => "ho",
            'ま' => "ma",
            'み' => "mi",
            'む' => "mu",
            'め' => "me",
            'も' => "mo",
            'や' | 'ゃ' => "ya",
            'ゆ' | 'ゅ' => "yu",
            'よ' | 'ょ' => "yo",
            'ら' => "ra",
            'り' => "ri",
            'る' => "ru",
            'れ' => "re",
            'ろ' => "ro",
            'わ' => "wa",
            'を' => "wo",
            'ん' => "n",
            'が' => "ga",
            'ぎ' => "gi",
            'ぐ' => "gu",
            'げ' => "ge",
            'ご' => "go",
            'ざ' => "za",
            'じ' => "ji",
            'ず' => "zu",
            'ぜ' => "ze",
            'ぞ' => "zo",
            'だ' => "da",
            'ぢ' => "ji",
            'づ' => "zu",
            'で' => "de",
            'ど' => "do",
            'ば' => "ba",
            'び' => "bi",
            'ぶ' => "bu",
            'べ' => "be",
            'ぼ' => "bo",
            'ぱ' => "pa",
            'ぴ' => "pi",
            'ぷ' => "pu",
            'ぺ' => "pe",
            'ぽ' => "po",
            'ゔ' => "v",
            _ if c.is_ascii_alphanumeric() => {
                out.push(c.to_ascii_lowercase());
                i += 1;
                continue;
            }
            _ => " ",
        };
        out.push_str(mono);
        i += 1;
    }
    out
}

/// Fuzzy phonetic comparison between romaji transliteration of a Japanese title and a Latin token:
/// normalizes `r`/`l`, `v`/`b`, `c`/`k`, and tolerates 1 inserted epenthetic Japanese vowel
/// (e.g. `"radorio"` <-> `"ladrio"` -> `"ladorio"` vs `"ladrio"`, edit distance 1!).
fn kana_matches_latin_token(romaji_title: &str, latin_token: &str) -> bool {
    if !latin_token.is_ascii() || latin_token.len() < 4 {
        return false;
    }
    let norm = |s: &str| -> String {
        s.to_ascii_lowercase()
            .replace('r', "l")
            .replace('v', "b")
            .replace("ph", "f")
    };
    let target = norm(latin_token);
    for word in romaji_title.split_whitespace() {
        let w = norm(word);
        if w.len() < 3 {
            continue;
        }
        if w.contains(&target) || target.contains(&w) {
            return true;
        }
        let max_dist = if target.len() >= 6 { 2 } else { 1 };
        if levenshtein_bounded(&w, &target, max_dist) <= max_dist {
            return true;
        }
    }
    false
}

/// Whether `hay` holds a word that is a one-letter spelling variant of the Latin token `tok`
/// (an insertion, deletion or substitution): catalogue names and web pages often spell a
/// place differently ("Donnolly Reservoir" / "Donolly Reservoir", Gaelic "Druidibeag" /
/// "Druidibeg"). Only tokens of 7+ letters, with the same first letter, so short common
/// words ("maria"/"marie", "porto"/"porta") never pass.
fn fuzzy_word_in(hay: &str, tok: &str) -> bool {
    if tok.len() < 7 || !tok.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    let first = tok.as_bytes()[0];
    hay.split(|c: char| !c.is_alphanumeric()).any(|w| {
        w.len().abs_diff(tok.len()) <= 1
            && w.len() >= 6
            && w.as_bytes().first() == Some(&first)
            && w != tok
            && levenshtein_bounded(w, tok, 1) <= 1
    })
}

fn levenshtein_bounded(a: &str, b: &str, max_d: usize) -> usize {
    let ab: Vec<char> = a.chars().collect();
    let bb: Vec<char> = b.chars().collect();
    if ab.len().abs_diff(bb.len()) > max_d {
        return max_d + 1;
    }
    let mut prev: Vec<usize> = (0..=bb.len()).collect();
    let mut curr = vec![0usize; bb.len() + 1];
    for (i, &ca) in ab.iter().enumerate() {
        curr[0] = i + 1;
        let mut row_min = curr[0];
        for (j, &cb) in bb.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
            row_min = row_min.min(curr[j + 1]);
        }
        if row_min > max_d {
            return max_d + 1;
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[bb.len()]
}

/// Checks whether a hit mentions the expected place-type word (or a direct multilingual equivalent,
/// e.g. `cafe` <-> `caffe`/`coffee`/`cafeteria`, `parrocchia` <-> `chiesa`/`church`).
fn place_type_matches(hay: &str, generic_term: &str) -> bool {
    if hay.contains(generic_term) {
        return true;
    }
    const EQUIV_GROUPS: &[&[&str]] = &[
        &[
            "cafe",
            "caffe",
            "coffee",
            "cafeteria",
            "pastelaria",
            "roastery",
        ],
        &[
            "church",
            "iglesia",
            "chiesa",
            "esglesia",
            "igreja",
            "igrexa",
            "parrocchia",
            "parroquia",
            "paroquial",
            "kirk",
            "chapel",
            "ermita",
            "ermida",
            "capella",
            "capilla",
        ],
        &["parque", "parco", "park", "jardim", "jardin", "garden"],
        &["pub", "bar", "inn", "taverna", "taberna", "tasca"],
        &["praia", "playa", "spiaggia", "beach", "baia"],
        &["museo", "museum", "galerie", "galeria"],
        &["monumento", "monument", "memorial"],
        &["palacio", "palazzo", "palace", "casa"],
        &["escadas", "escadaria", "escalinata", "stairs", "steps"],
        &["square", "plaza", "piazza", "praca", "praza", "placa"],
    ];
    for group in EQUIV_GROUPS {
        if group.contains(&generic_term) {
            return group.iter().any(|syn| hay.contains(syn));
        }
    }
    false
}

/// For CJK tokens of >= 3 characters (e.g. `梅宮神苑`), returns the leading 2-character stem
/// (`梅宮`) so closely related parent shrines/parks (`梅宮大社`) match cleanly without false positives.
fn cjk_prefix_stem(tok: &str) -> Option<String> {
    let chars: Vec<char> = tok.chars().collect();
    if chars.len() < 3 {
        return None;
    }
    let is_cjk = |c: char| {
        matches!(
            c as u32,
            0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
        )
    };
    if is_cjk(chars[0]) && is_cjk(chars[1]) {
        Some(chars[..2].iter().collect())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache_key_req() -> SearchRequest {
        SearchRequest {
            queries: vec!["Alhambra Granada".into()],
            category: pirgano_core::SearchCategory::Travel,
            lang: None,
            max_results: 10,
            freshness: pirgano_core::Freshness::Any,
            allow_domains: vec![],
            deny_domains: vec![],
            providers: vec![],
            exclude_providers: vec![],
            near: None,
            locality: None,
            place_type: None,
            batch: false,
            fetch_top: 0,
            follow_place_links: false,
            follow_links: 0,
            max_per_domain: None,
            min_entity_match: None,
            require_dated: false,
            output_format: pirgano_core::OutputFormat::Json,
            verbosity: pirgano_core::OutputVerbosity::Standard,
            time_budget_ms: None,
        }
    }

    #[test]
    fn cache_key_tracks_the_provider_set() {
        let req = cache_key_req();
        let queries = normalize_queries(&req.queries);
        let key = |names: &[&str], cfg: &PirganoConfig| {
            build_cache_key(&queries, &req, "es", &provider_fingerprint(names, cfg))
        };
        let base_cfg = PirganoConfig::default();
        let base = ["wikipedia", "osm", "wikivoyage"];
        assert!(!base_cfg.search.query_variants);
        let mut expanded = base_cfg.clone();
        expanded.search.query_variants = true;
        assert_ne!(key(&base, &base_cfg), key(&base, &expanded));

        // Same provider set (any order) and config: same key.
        assert_eq!(
            key(&base, &base_cfg),
            key(&["wikivoyage", "wikipedia", "osm"], &base_cfg)
        );

        // Web engines on (rotate): new `web_engines` provider, new key.
        let mut we_cfg = PirganoConfig::default();
        we_cfg.providers.web_engines.enabled = true;
        let with_we = ["wikipedia", "osm", "wikivoyage", "web_engines"];
        let rotate_key = key(&with_we, &we_cfg);
        assert_ne!(key(&base, &base_cfg), rotate_key);

        // Same names but a different rotate shape (fanout, member set): new key.
        let mut fanout_cfg = we_cfg.clone();
        fanout_cfg.providers.web_engines.fanout = 2;
        assert_ne!(rotate_key, key(&with_we, &fanout_cfg));
        let mut member_cfg = we_cfg.clone();
        member_cfg.providers.web_engines.bing.enabled = false;
        assert_ne!(rotate_key, key(&with_we, &member_cfg));

        // Mode `all`: per-engine providers and a different mode, new key.
        let mut all_cfg = we_cfg.clone();
        all_cfg.providers.web_engines.mode = pirgano_core::config::WebEnginesMode::All;
        let with_all = ["wikipedia", "osm", "wikivoyage", "duckduckgo", "bing"];
        assert_ne!(rotate_key, key(&with_all, &all_cfg));
        assert_ne!(key(&with_we, &we_cfg), key(&with_we, &all_cfg));

        // Rebuilding the same config gives the same key.
        assert_eq!(rotate_key, key(&with_we, &we_cfg.clone()));

        // A different category pool: new key. Listing the default pool explicitly: same key.
        let mut pool_cfg = we_cfg.clone();
        pool_cfg.providers.web_engines.pools.travel = Some(vec!["duckduckgo".into()]);
        assert_ne!(rotate_key, key(&with_we, &pool_cfg));
        let mut same_pool_cfg = we_cfg.clone();
        same_pool_cfg.providers.web_engines.pools.travel =
            Some(vec!["bing".into(), "duckduckgo".into(), "rightdao".into()]);
        assert_eq!(rotate_key, key(&with_we, &same_pool_cfg));
    }

    fn web_hit(url: &str, title: &str, snippet: &str) -> RawHit {
        RawHit::simple(url.into(), title.into(), snippet.into(), None)
    }

    #[test]
    fn comparisons_on_mdn_keep_both_sides_above_the_language_overview() {
        let hits = vec![
            web_hit(
                "https://developer.mozilla.org/docs/modules",
                "CSS modules",
                "",
            ),
            web_hit("https://developer.mozilla.org/docs/padding", "Padding", ""),
            web_hit("https://developer.mozilla.org/docs/margin", "Margin", ""),
        ];
        let results = fuse_rrf(
            vec![("mdn".to_string(), hits)],
            &["CSS compare margin and padding".into()],
            pirgano_core::SearchCategory::Tech,
            None,
            &[],
            &[],
            3,
        );
        assert_eq!(results[0].title, "Padding");
        assert_eq!(results[1].title, "Margin");
    }

    #[test]
    fn two_web_engines_agreeing_outrank_a_single_engine_hit() {
        // The pooled provider's answer: bing ranks the "solo" page first, but duckduckgo and
        // rightdao both list the "agreed" page. Each engine's list is its own RRF source.
        let solo = web_hit(
            "https://solo.example/festa",
            "Festa dei Bambini Lavina",
            "Rezzo",
        );
        let agreed = web_hit(
            "https://agreed.example/festa",
            "Festa dei Bambini Lavina",
            "Rezzo",
        );
        let lists = vec![
            (
                "web_engines:duckduckgo".to_string(),
                vec![web_hit("https://x.example/", "Other", ""), agreed.clone()],
            ),
            ("web_engines:bing".to_string(), vec![solo.clone()]),
            (
                "web_engines:rightdao".to_string(),
                vec![web_hit("https://y.example/", "Other", ""), agreed.clone()],
            ),
        ];
        let batches = fusion_lists(
            "web_engines".into(),
            vec![solo.clone(), agreed.clone()],
            lists,
        );
        assert_eq!(batches.len(), 3);
        let fused = fuse_rrf(
            batches,
            &["Festa dei Bambini Lavina Rezzo".into()],
            pirgano_core::SearchCategory::Travel,
            None,
            &[],
            &[],
            10,
        );
        assert_eq!(fused[0].canonical_url, "https://agreed.example/festa");
        assert_eq!(
            fused[0].sources,
            vec!["web_engines:duckduckgo", "web_engines:rightdao"]
        );
        let solo_pos = fused
            .iter()
            .position(|h| h.canonical_url == "https://solo.example/festa");
        assert_eq!(solo_pos, Some(1));

        // Without per-engine lists (one merged batch), there would be no agreement to count.
        let merged = fusion_lists("web_engines".into(), vec![solo, agreed], Vec::new());
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].0, "web_engines");
    }

    #[test]
    fn town_at_near_counts_as_locality_for_entity_match() {
        // The caller says "Genoa", the point is in Rezzo (province of Imperia).
        let queries = vec!["Festa Dei Bambini Lavina Rezzo Genoa".to_string()];
        let page = || {
            vec![(
                "web_engines:bing".to_string(),
                vec![web_hit(
                    "https://comune.rezzo.im.it/festa",
                    "Festa dei Bambini a Lavina",
                    "La festa nella frazione di Rezzo, provincia di Imperia",
                )],
            )]
        };
        let near = Some(pirgano_core::GeoNear {
            lat: 44.027,
            lon: 7.904,
            radius_km: 2.0,
        });
        let without = fuse_rrf(
            page(),
            &queries,
            pirgano_core::SearchCategory::Places,
            near,
            &[],
            &[],
            10,
        );
        let with = fuse_rrf_with_town(
            page(),
            &queries,
            pirgano_core::SearchCategory::Places,
            near,
            &[],
            &[],
            10,
            &["Rezzo".to_string()],
            &pirgano_core::config::Fusion::default(),
        );
        assert!(
            with[0].entity_match > without[0].entity_match,
            "town did not help: {} vs {}",
            with[0].entity_match,
            without[0].entity_match
        );

        let mut profile = build_query_profile(&queries, pirgano_core::SearchCategory::Places);
        assert!(profile.distinctive_terms.contains(&"rezzo".to_string()));
        profile.apply_town(&["Rezzo".to_string()]);
        assert!(profile.locality_aliases.contains(&"rezzo".to_string()));
        assert!(!profile.distinctive_terms.contains(&"rezzo".to_string()));
        assert!(profile.distinctive_terms.contains(&"lavina".to_string()));

        // A place named after its town keeps the town as its distinctive word.
        let mut castle = build_query_profile(
            &["Castello di Rezzo".to_string()],
            pirgano_core::SearchCategory::Places,
        );
        let before = castle.distinctive_terms.clone();
        castle.apply_town(&["Rezzo".to_string()]);
        assert_eq!(castle.distinctive_terms, before);
    }

    #[test]
    fn only_web_engine_providers_get_the_town_query() {
        assert!(is_web_engine_provider("web_engines"));
        assert!(is_web_engine_provider("bing"));
        assert!(!is_web_engine_provider("osm"));
        assert!(!is_web_engine_provider("wikipedia"));
    }

    #[test]
    fn fold_basic_ascii_shortcut_matches_the_char_by_char_fold() {
        fn reference(s: &str) -> String {
            s.chars()
                .map(|c| match c.to_lowercase().next().unwrap_or(c) {
                    'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
                    'é' | 'è' | 'ë' | 'ê' => 'e',
                    'í' | 'ì' | 'ï' | 'î' => 'i',
                    'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
                    'ú' | 'ù' | 'ü' | 'û' => 'u',
                    'ñ' => 'n',
                    'ç' | 'ć' | 'č' => 'c',
                    'ø' => 'o',
                    'ł' => 'l',
                    'đ' => 'd',
                    'å' => 'a',
                    'ź' | 'ż' | 'ž' => 'z',
                    'š' | 'ś' => 's',
                    other => other,
                })
                .collect()
        }
        let ascii: String = (0u8..128).map(char::from).collect();
        let unicode: String = (0..=0x10FFFF).filter_map(char::from_u32).collect();
        for s in [
            "",
            &ascii,
            &unicode,
            "Église de São João — ÑANDÚ İ ラドリオ",
        ] {
            assert_eq!(fold_basic(s), reference(s));
        }
        assert_eq!(
            fold_basic("Tromsø Łódź Đà Nẵng Åre"),
            "tromso lodz da nẵng are"
        );
        assert_eq!(kana_to_romaji(&ascii), "");
    }

    #[test]
    fn borrowed_batches_filter_and_merge_duplicates() {
        let batches = vec![
            (
                "wikipedia".to_string(),
                vec![
                    web_hit("https://blocked.com/a?utm_source=a", "Segovia", "x"),
                    web_hit(
                        "https://example.org/aqueduct?utm_source=a",
                        "Segovia",
                        "short",
                    ),
                ],
            ),
            (
                "ourrs".to_string(),
                vec![
                    web_hit("https://blocked.com/a", "Segovia", "x"),
                    web_hit(
                        "https://example.org/aqueduct",
                        "Segovia aqueduct",
                        "longer text",
                    ),
                ],
            ),
        ];
        let fuse = |allow: &[String], deny: &[String]| {
            fuse_rrf_with_town(
                &batches,
                &["segovia aqueduct".to_string()],
                pirgano_core::SearchCategory::General,
                None,
                allow,
                deny,
                10,
                &[],
                &pirgano_core::config::Fusion::default(),
            )
        };
        for hits in [
            fuse(&[], &["Blocked.com".to_string()]),
            fuse(&["ORG".to_string()], &[]),
        ] {
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].domain, "example.org");
            assert_eq!(hits[0].title, "Segovia aqueduct");
            assert_eq!(hits[0].snippet, "longer text");
            assert_eq!(hits[0].sources, ["wikipedia", "ourrs"]);
        }
        assert_eq!(fuse(&[], &[]).len(), 2);
        assert_eq!(batches[0].1.len(), 2);
    }

    #[test]
    fn addresses_of_one_page_merge_and_keep_https() {
        let fuse = |urls: &[&str], deny: &[String]| {
            let batches = urls
                .iter()
                .enumerate()
                .map(|(i, url)| {
                    let hit = web_hit(url, "WebSocket proxying", "nginx websocket");
                    (format!("p{i}"), vec![hit])
                })
                .collect();
            fuse_rrf(
                batches,
                &["nginx websocket".to_string()],
                pirgano_core::SearchCategory::General,
                None,
                &[],
                deny,
                10,
            )
        };
        let variants = [
            "http://www.nginx.org/doc/",
            "https://www.nginx.org/doc",
            "http://nginx.org/doc",
        ];
        for order in [[0, 1, 2], [2, 1, 0], [1, 0, 2]] {
            let hits = fuse(&order.map(|i| variants[i]), &[]);
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].canonical_url, "https://www.nginx.org/doc");
            assert_eq!(hits[0].url, "https://www.nginx.org/doc");
            assert_eq!(hits[0].sources.len(), 3);
        }
        // Other subdomains, ports and paths are different pages.
        let different = [
            "https://nginx.org/doc",
            "https://docs.nginx.org/doc",
            "https://nginx.org:8443/doc",
            "https://nginx.org/doc/2",
        ];
        assert_eq!(fuse(&different, &[]).len(), 4);
        // A denied address cannot come back through an allowed one.
        let hits = fuse(&variants, &["www.nginx.org".to_string()]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "http://nginx.org/doc");
        assert_eq!(hits[0].sources, ["p2"]);
    }

    #[test]
    fn a_page_repeated_by_one_provider_counts_once() {
        let hit = |url: &str| web_hit(url, "WebSocket proxying", "nginx websocket");
        let fuse = |lists: Vec<Vec<RawHit>>| {
            let batches = lists
                .into_iter()
                .map(|hits| ("web".to_string(), hits))
                .collect();
            fuse_rrf(
                batches,
                &["nginx websocket".to_string()],
                pirgano_core::SearchCategory::General,
                None,
                &[],
                &[],
                10,
            )
        };
        let page = "https://nginx.org/doc";
        let once = fuse(vec![vec![hit(page)]])[0].score;
        let repeated = fuse(vec![vec![
            hit(page),
            hit("http://nginx.org/doc"),
            hit("https://www.nginx.org/doc"),
            hit(page),
        ]]);
        assert_eq!(repeated.len(), 1);
        assert_eq!(repeated[0].score, once, "the best position counts");
        // A second query of the same request is separate evidence.
        assert!(fuse(vec![vec![hit(page)], vec![hit(page)]])[0].score > once);
    }

    #[test]
    fn rrf_boosts_cross_provider_agreement() {
        let batches = vec![
            (
                "wikipedia".to_string(),
                vec![
                    RawHit {
                        url: "https://example.org/a?utm_source=x".into(),
                        title: "Parque Baena".into(),
                        snippet: "short".into(),
                        published_at: None,
                        social: None,
                        place: None,
                    },
                    RawHit {
                        url: "https://example.org/b".into(),
                        title: "Unrelated".into(),
                        snippet: "b".into(),
                        published_at: None,
                        social: None,
                        place: None,
                    },
                ],
            ),
            (
                "marginalia".to_string(),
                vec![RawHit {
                    url: "https://example.org/a".into(),
                    title: "Parque Baena".into(),
                    snippet: "longer informative snippet".into(),
                    published_at: None,
                    social: None,
                    place: None,
                }],
            ),
        ];

        let fused = fuse_rrf(
            batches,
            &["Parque Baena".into()],
            pirgano_core::SearchCategory::Places,
            None,
            &[],
            &[],
            10,
        );
        assert_eq!(fused.len(), 2);
        assert_eq!(fused[0].canonical_url, "https://example.org/a");
        assert_eq!(fused[0].sources.len(), 2);
        assert_eq!(fused[0].snippet, "longer informative snippet");
        assert!(fused[0].entity_match >= 0.9);
        assert!(fused[1].entity_match <= 0.25);
    }

    #[test]
    fn entity_match_rejects_nearby_homonyms_and_hotels() {
        let near = Some(pirgano_core::GeoNear {
            lat: 36.535,
            lon: -6.299,
            radius_km: 5.0,
        });
        let batches = vec![(
            "ourrs".to_string(),
            vec![
                RawHit {
                    url: "https://www.eurostarshotels.com/aurea-casa-palacio-sagasta.html".into(),
                    title: "Áurea Casa Palacio Sagasta".into(),
                    snippet: "Cádiz".into(),
                    published_at: None,
                    social: None,
                    place: Some(pirgano_core::PlaceMetadata {
                        distance_km: Some(0.2),
                        ..Default::default()
                    }),
                },
                RawHit {
                    url: "https://cadizturismo.com/casa-palacio-aramburu".into(),
                    title: "Casa Palacio Arámburu Cádiz".into(),
                    snippet: "Histórica casa palacio en Cádiz".into(),
                    published_at: None,
                    social: None,
                    place: None,
                },
            ],
        )];

        let fused = fuse_rrf(
            batches,
            &["Casa Palacio Arámburu Cádiz España".into()],
            pirgano_core::SearchCategory::Places,
            near,
            &[],
            &[],
            10,
        );
        assert_eq!(fused[0].title, "Casa Palacio Arámburu Cádiz");
        assert!(fused[0].entity_match >= 0.85);
        assert!(fused[1].entity_match <= 0.25);
    }

    #[test]
    fn agent_hints_flags_low_entity_match_and_mixed_script() {
        let req = SearchRequest {
            queries: vec!["Mount Myojo 糸魚川市".into()],
            category: pirgano_core::SearchCategory::Places,
            lang: None,
            max_results: 10,
            freshness: pirgano_core::Freshness::Any,
            allow_domains: vec![],
            deny_domains: vec![],
            providers: vec![],
            exclude_providers: vec![],
            near: None,
            locality: None,
            place_type: None,
            batch: false,
            fetch_top: 0,
            follow_place_links: false,
            follow_links: 0,
            max_per_domain: None,
            min_entity_match: None,
            require_dated: false,
            output_format: pirgano_core::OutputFormat::Json,
            verbosity: pirgano_core::OutputVerbosity::Standard,
            time_budget_ms: None,
        };
        let weak_hits = vec![SearchHit {
            url: "https://example.org/random".into(),
            canonical_url: "https://example.org/random".into(),
            domain: "example.org".into(),
            title: "WWII Bomber".into(),
            snippet: "unrelated".into(),
            sources: vec!["ourrs".into()],
            published_at: None,
            score: 0.01,
            entity_match: 0.0,
            social: None,
            place: None,
        }];
        let hints = build_agent_hints(&req, &req.queries, &weak_hits, &[]);
        assert!(hints.iter().any(|h| h.contains("CJK")));
        assert!(hints.iter().any(|h| h.contains("Low entity match")));
        assert!(hints.iter().any(|h| h.contains("near:")));
    }

    #[test]
    fn entity_match_accepts_one_letter_spelling_variants() {
        // place-search bench 2026-12-10: the catalogue spells "Donnolly", the web "Donolly".
        let batches = vec![(
            "web_engines".to_string(),
            vec![
                RawHit::simple(
                    "https://www.alltrails.com/poi/scotland/east-lothian/haddington/donolly-reservoir".into(),
                    "Donolly Reservoir - hikes and trails to get you there | AllTrails".into(),
                    "Donolly Reservoir near Haddington, East Lothian.".into(),
                    None,
                ),
                RawHit::simple(
                    "https://espc.com/property/3-tenterfield-house".into(),
                    "3 Tenterfield House, Dunbar Road, Haddington, East Lothian".into(),
                    "Property for sale.".into(),
                    None,
                ),
            ],
        )];
        let fused = fuse_rrf(
            batches,
            &["Donnolly Reservoir Haddington East Lothian".into()],
            pirgano_core::SearchCategory::Places,
            None,
            &[],
            &[],
            10,
        );
        assert!(fused[0].title.starts_with("Donolly Reservoir"));
        assert!(fused[0].entity_match >= 0.6, "{}", fused[0].entity_match);
        assert!(fused[1].entity_match <= 0.35);
    }

    #[test]
    fn fuzzy_word_in_needs_long_words_and_one_edit() {
        assert!(fuzzy_word_in("loch druidibeg", "druidibeag"));
        assert!(fuzzy_word_in("feira medieval de canas", "mediaval"));
        assert!(!fuzzy_word_in("santa marie", "maria"));
        assert!(!fuzzy_word_in("rosemont gardens", "rosebank"));
        assert!(!fuzzy_word_in("donnolly", "donnolly"));
        assert!(!fuzzy_word_in("tonolly reservoir", "donolly"));
    }

    #[test]
    fn entity_match_requires_place_type_when_single_distinctive_word() {
        let batches = vec![(
            "ourrs".to_string(),
            vec![
                RawHit::simple(
                    "https://www.portodelisboa.pt/-/maior-mega-iate-classe-de-gelo".into(),
                    "Maior mega iate de expedição do mundo com classe de gelo em Lisboa".into(),
                    "Navio de expedição polar chega ao porto de Lisboa.".into(),
                    None,
                ),
                RawHit::simple(
                    "https://pt.wikipedia.org/wiki/Grupo_do_Caf%C3%A9_Gelo".into(),
                    "Café Gelo – Wikipédia".into(),
                    "O Café Gelo foi um café histórico no Rossio em Lisboa.".into(),
                    None,
                ),
            ],
        )];
        let fused = fuse_rrf(
            batches,
            &["Café Gelo Lisboa".into()],
            pirgano_core::SearchCategory::Places,
            None,
            &[],
            &[],
            10,
        );
        assert_eq!(fused[0].title, "Café Gelo – Wikipédia");
        assert!(fused[0].entity_match >= 0.90);
        assert!(
            fused[1].entity_match <= 0.45,
            "megayacht mentioning only 'gelo' without 'cafe' must be capped, got {}",
            fused[1].entity_match
        );
    }

    #[test]
    fn freshness_week_ranks_recent_news_above_stale_posts() {
        let now = chrono::Utc::now();
        let mut hits = vec![
            SearchHit {
                url: "https://lemmy.world/post/1".into(),
                canonical_url: "https://lemmy.world/post/1".into(),
                domain: "lemmy.world".into(),
                title: "Post-quantum cryptography discussion (2024)".into(),
                snippet: "old thread".into(),
                sources: vec!["lemmy".into()],
                published_at: Some(now - chrono::Duration::days(500)),
                score: 0.030,
                entity_match: 0.9,
                social: None,
                place: None,
            },
            SearchHit {
                url: "https://www.schneier.com/blog/new-pqc".into(),
                canonical_url: "https://www.schneier.com/blog/new-pqc".into(),
                domain: "schneier.com".into(),
                title: "Fresh post-quantum cryptography advisory".into(),
                snippet: "breaking advisory".into(),
                sources: vec!["rss".into()],
                published_at: Some(now - chrono::Duration::days(2)),
                score: 0.018,
                entity_match: 0.9,
                social: None,
                place: None,
            },
        ];
        apply_freshness_ranking(&mut hits, pirgano_core::Freshness::Week, now);
        assert_eq!(hits[0].domain, "schneier.com");
        assert!(hits[0].score > hits[1].score * 4.0);
    }

    #[test]
    fn output_filters_enforce_domain_cap_entity_match_and_dated() {
        let now = chrono::Utc::now();
        let make = |url: &str, domain: &str, em: f32, dated: bool| SearchHit {
            url: url.into(),
            canonical_url: url.into(),
            domain: domain.into(),
            title: "t".into(),
            snippet: "s".into(),
            sources: vec!["rss".into()],
            published_at: if dated { Some(now) } else { None },
            score: 0.5,
            entity_match: em,
            social: None,
            place: None,
        };
        let mut hits = vec![
            make("https://a.com/1", "a.com", 0.9, true),
            make("https://a.com/2", "a.com", 0.85, true),
            make("https://b.com/1", "b.com", 0.4, true),
            make("https://c.com/1", "c.com", 0.9, false),
            make("https://d.com/1", "d.com", 0.8, true),
        ];
        apply_output_filters(&mut hits, Some(1), Some(0.6), true);
        let urls: Vec<&str> = hits.iter().map(|h| h.url.as_str()).collect();
        assert_eq!(urls, vec!["https://a.com/1", "https://d.com/1"]);
    }

    #[test]
    fn matches_latin_ladrio_against_katakana_title() {
        assert_eq!(kana_to_romaji("ラドリオ"), "radorio");
        assert!(kana_matches_latin_token(
            &kana_to_romaji("ラドリオ"),
            "ladrio"
        ));
        let batches = vec![(
            "wikipedia".to_string(),
            vec![RawHit::simple(
                "https://ja.wikipedia.org/wiki/%E3%83%A9%E3%83%89%E3%83%AA%E3%82%AA".into(),
                "ラドリオ".into(),
                "神田神保町の老舗喫茶店".into(),
                None,
            )],
        )];
        let fused = fuse_rrf(
            batches,
            &["Ladrio Tokyo".into()],
            pirgano_core::SearchCategory::Places,
            None,
            &[],
            &[],
            5,
        );
        assert!(
            fused[0].entity_match >= 0.45,
            "expected katakana transliteration match for Ladrio, got {}",
            fused[0].entity_match
        );
    }

    #[test]
    fn rejects_school_and_sanitas_homonyms_for_parroquia_and_caps_council_motions() {
        let batches = vec![(
            "ourrs".to_string(),
            vec![
                RawHit::simple(
                    "https://calasanz-valencia.com/".into(),
                    "Colegio San José de Calasanz Valencia".into(),
                    "Centro educativo concertado en Valencia".into(),
                    None,
                ),
                RawHit::simple(
                    "https://www.sanitas.es/oficina-san-jose-de-calasanz-valencia".into(),
                    "Oficina Sanitas San José de Calasanz Valencia".into(),
                    "Seguros médicos en Valencia".into(),
                    None,
                ),
                RawHit::simple(
                    "https://parroquiacalasanz.org/".into(),
                    "Parroquia San José de Calasanz Valencia".into(),
                    "Horarios de misas y despacho parroquial en Valencia".into(),
                    None,
                ),
            ],
        )];
        let fused = fuse_rrf(
            batches,
            &["Parroquia San José de Calasanz Valencia".into()],
            pirgano_core::SearchCategory::Places,
            None,
            &[],
            &[],
            5,
        );
        assert_eq!(fused[0].domain, "parroquiacalasanz.org");
        assert!(fused[0].entity_match >= 0.90);
        for bad in &fused[1..] {
            assert!(
                bad.entity_match <= 0.35,
                "homonym {} should be capped <= 0.35, got {}",
                bad.domain,
                bad.entity_match
            );
        }
    }

    #[test]
    fn rejects_stay_central_hotel_and_wikivoyage_district_for_cowgate_central() {
        let batches = vec![
            (
                "wikidata".to_string(),
                vec![RawHit::simple(
                    "https://www.wikidata.org/wiki/Q24901740".into(),
                    "Stay Central Hotel".into(),
                    "Hotel on Cowgate in Edinburgh".into(),
                    None,
                )],
            ),
            (
                "wikivoyage".to_string(),
                vec![RawHit::simple(
                    "https://en.wikivoyage.org/wiki/Edinburgh/Old_Town".into(),
                    "Edinburgh/Old Town".into(),
                    "Chambers Street bridges the Cowgate in central Edinburgh.".into(),
                    None,
                )],
            ),
        ];
        let fused = fuse_rrf(
            batches,
            &["Cowgate Central EDINBURGH".into()],
            pirgano_core::SearchCategory::Places,
            None,
            &[],
            &[],
            5,
        );
        for h in &fused {
            assert!(
                h.entity_match <= 0.35,
                "false match {} should be capped <= 0.35, got {}",
                h.url,
                h.entity_match
            );
        }
    }

    #[test]
    fn rrf_title_merge_is_deterministic_regardless_of_provider_arrival_order() {
        let commons_url =
            "https://commons.wikimedia.org/wiki/Category:Kagoshima_Horumon_(Yakushima)".to_string();
        let heritage_hit = RawHit::simple(
            commons_url.clone(),
            "Kagoshima Horumon (Yakushima) — Wikimedia Commons".into(),
            "Wikimedia Commons category".into(),
            None,
        );
        let wikidata_hit = RawHit {
            url: commons_url.clone(),
            title: "鹿児島ホルモン 屋久島店".into(),
            snippet: "鹿児島県屋久島町にある焼肉レストラン".into(),
            published_at: None,
            social: None,
            place: Some(pirgano_core::PlaceMetadata {
                lat: Some(30.426862),
                lon: Some(130.570841),
                distance_km: Some(0.0),
                wikidata: Some("Q130279478".into()),
                ..Default::default()
            }),
        };
        let near = Some(pirgano_core::GeoNear {
            lat: 30.426897,
            lon: 130.570846,
            radius_km: 5.0,
        });

        // Order A: heritage arrives BEFORE wikidata (previously dropped entity_match to 0.46!)
        let order_a = fuse_rrf(
            vec![
                ("heritage".into(), vec![heritage_hit.clone()]),
                ("wikidata".into(), vec![wikidata_hit.clone()]),
            ],
            &["鹿児島ホルモン 熊毛郡屋久島町".into()],
            pirgano_core::SearchCategory::Places,
            near,
            &[],
            &[],
            5,
        );
        // Order B: wikidata arrives BEFORE heritage
        let order_b = fuse_rrf(
            vec![
                ("wikidata".into(), vec![wikidata_hit]),
                ("heritage".into(), vec![heritage_hit]),
            ],
            &["鹿児島ホルモン 熊毛郡屋久島町".into()],
            pirgano_core::SearchCategory::Places,
            near,
            &[],
            &[],
            5,
        );

        assert_eq!(order_a[0].title, "鹿児島ホルモン 屋久島店");
        assert_eq!(order_b[0].title, "鹿児島ホルモン 屋久島店");
        assert!(
            order_a[0].entity_match >= 0.90,
            "got {}",
            order_a[0].entity_match
        );
        assert_eq!(order_a[0].entity_match, order_b[0].entity_match);
    }

    #[test]
    fn handles_bilingual_slash_towns_multiword_parishes_and_real_estate_listings() {
        // 1. Bilingual slash town ("l'Alguer/Alghero"): neither half should penalize Quintilio
        let quintilio = fuse_rrf(
            vec![(
                "wikidata".into(),
                vec![RawHit {
                    url: "https://commons.wikimedia.org/wiki/Category:Quintilio_(restaurant)"
                        .into(),
                    title: "Quintilio".into(),
                    snippet: "restaurant in Alghero".into(),
                    published_at: None,
                    social: None,
                    place: Some(pirgano_core::PlaceMetadata {
                        distance_km: Some(0.01),
                        ..Default::default()
                    }),
                }],
            )],
            &["Quintilio l'Alguer/Alghero Italia".into()],
            pirgano_core::SearchCategory::Places,
            Some(pirgano_core::GeoNear {
                lat: 40.5441,
                lon: 8.3210,
                radius_km: 5.0,
            }),
            &[],
            &[],
            5,
        );
        assert!(
            quintilio[0].entity_match >= 0.90,
            "quintilio em={}",
            quintilio[0].entity_match
        );

        // 2. Multi-word civil parish ("Nossa Senhora da Conceição e São Bartolomeu"):
        //    real Pelourinho at 0.0km wins >= 0.90, unrelated parish church capped <= 0.30!
        let pelourinho = fuse_rrf(
            vec![(
                "wikidata".into(),
                vec![
                    RawHit {
                        url: "https://pt.wikipedia.org/wiki/Santu%C3%A1rio_de_Nossa_Senhora_da_Concei%C3%A7%C3%A3o_de_Vila_Vi%C3%A7osa".into(),
                        title: "Igreja de Nossa Senhora da Conceição, matriz de Vila Viçosa".into(),
                        snippet: "Igreja em Vila Viçosa".into(),
                        published_at: None,
                        social: None,
                        place: Some(pirgano_core::PlaceMetadata { distance_km: Some(0.13), ..Default::default() }),
                    },
                    RawHit {
                        url: "https://commons.wikimedia.org/wiki/Category:Pelourinho_de_Vila_Vi%C3%A7osa".into(),
                        title: "Pelourinho de Vila Viçosa".into(),
                        snippet: "Pelourinho em Vila Viçosa".into(),
                        published_at: None,
                        social: None,
                        place: Some(pirgano_core::PlaceMetadata { distance_km: Some(0.01), ..Default::default() }),
                    },
                ],
            )],
            &["Pelourinho Nossa Senhora da Conceição e São Bartolomeu Portugal".into()],
            pirgano_core::SearchCategory::Places,
            Some(pirgano_core::GeoNear { lat: 38.7805, lon: -7.4169, radius_km: 5.0 }),
            &[],
            &[],
            5,
        );
        assert!(pelourinho[0].url.contains("Pelourinho"));
        assert!(
            pelourinho[0].entity_match >= 0.90,
            "pelourinho em={}",
            pelourinho[0].entity_match
        );
        assert!(
            pelourinho[1].entity_match <= 0.35,
            "church em={}",
            pelourinho[1].entity_match
        );

        // 3. Real-estate apartment listing & parish page rejected for Jardim Antero de Figueiredo
        let antero = fuse_rrf(
            vec![(
                "ourrs".into(),
                vec![
                    RawHit::simple(
                        "https://casa.sapo.pt/comprar-apartamentos/apartamento/porto/aldoar-foz-do-douro-e-nevogilde".into(),
                        "685 Casas para Venda, Apartamentos - Apartamento no Porto, Aldoar, Foz do Douro e Nevogilde".into(),
                        "Apartamento T2 em Aldoar Foz do Douro".into(),
                        None,
                    ),
                    RawHit::simple(
                        "https://en.wikipedia.org/wiki/Aldoar,_Foz_do_Douro_e_Nevogilde".into(),
                        "Aldoar, Foz do Douro e Nevogilde".into(),
                        "Civil parish in Porto".into(),
                        None,
                    ),
                ],
            )],
            &["Jardim Antero de Figueiredo Aldoar, Foz do Douro e Nevogilde Portugal".into()],
            pirgano_core::SearchCategory::Places,
            Some(pirgano_core::GeoNear { lat: 41.1541, lon: -8.6743, radius_km: 5.0 }),
            &[],
            &[],
            5,
        );
        for bad in &antero {
            assert!(
                bad.entity_match <= 0.35,
                "bad {} em={}",
                bad.url,
                bad.entity_match
            );
        }
    }

    #[test]
    fn cave_furninha_and_gemini_priority_rank_cleanly() {
        // Cave Furninha: "cave" is a generic place type so "Furninha" scores >= 0.85 (not 0.58!)
        let furninha = fuse_rrf(
            vec![(
                "wikipedia".into(),
                vec![RawHit::simple(
                    "https://en.wikipedia.org/wiki/Furninha".into(),
                    "Furninha".into(),
                    "Furninha is a natural cave in Peniche, Portugal.".into(),
                    None,
                )],
            )],
            &["Cave Furninha Peniche Portugal".into()],
            pirgano_core::SearchCategory::Places,
            Some(pirgano_core::GeoNear {
                lat: 39.3560,
                lon: -9.4008,
                radius_km: 5.0,
            }),
            &[],
            &[],
            5,
        );
        assert!(
            furninha[0].entity_match >= 0.85,
            "furninha em={}",
            furninha[0].entity_match
        );

        // Gemini Search Grounding receives priority weight in RRF over standard single-provider hits
        let prioritized = fuse_rrf(
            vec![
                (
                    "ourrs".into(),
                    vec![RawHit::simple(
                        "https://example-blog.org/dunbars-close".into(),
                        "Dunbar's Close Garden Edinburgh blog".into(),
                        "A short blog note about Dunbar's Close Garden in Edinburgh.".into(),
                        None,
                    )],
                ),
                (
                    "gemini_search".into(),
                    vec![RawHit::simple(
                        "https://dunbarsclose.co.uk/".into(),
                        "Dunbar's Close Garden Edinburgh".into(),
                        "Official site for Dunbar's Close Garden on the Royal Mile in Edinburgh."
                            .into(),
                        None,
                    )],
                ),
            ],
            &["Dunbar's Close Garden Edinburgh".into()],
            pirgano_core::SearchCategory::Places,
            None,
            &[],
            &[],
            5,
        );
        assert_eq!(prioritized[0].url, "https://dunbarsclose.co.uk/");
    }

    #[test]
    fn resolves_geo_country_language_and_emits_native_language_retry_hint() {
        let paris = pirgano_core::GeoNear {
            lat: 48.8566,
            lon: 2.3522,
            radius_km: 5.0,
        };
        let london = pirgano_core::GeoNear {
            lat: 51.5074,
            lon: -0.1278,
            radius_km: 5.0,
        };
        assert_eq!(
            resolve_effective_lang("en", pirgano_core::SearchCategory::Places, Some(paris)),
            "fr"
        );
        assert_eq!(
            resolve_effective_lang("en", pirgano_core::SearchCategory::Places, Some(london)),
            "en"
        );

        let req = SearchRequest {
            queries: vec!["Castillo de Chambord".into()],
            category: pirgano_core::SearchCategory::Places,
            lang: None,
            max_results: 5,
            freshness: pirgano_core::Freshness::Any,
            allow_domains: vec![],
            deny_domains: vec![],
            providers: vec![],
            exclude_providers: vec![],
            near: Some(paris),
            locality: None,
            place_type: None,
            batch: false,
            max_per_domain: None,
            min_entity_match: None,
            require_dated: false,
            output_format: pirgano_core::OutputFormat::Json,
            verbosity: pirgano_core::OutputVerbosity::Standard,
            time_budget_ms: None,
            fetch_top: 0,
            follow_place_links: false,
            follow_links: 0,
        };
        let hints = build_agent_hints(&req, &req.queries, &[], &[]);
        assert!(
            hints
                .iter()
                .any(|h| h.contains("NATIVE-LANGUAGE RETRY") && h.contains("`fr`")),
            "expected French native-language retry hint, got: {hints:?}"
        );
    }

    #[test]
    fn pacing_and_cooldown_skips_never_trip_the_breaker() {
        let breaker = CircuitBreaker::new(5, 30);
        let skips = [
            "provider 'web_engines' failed: paced: no web engine free: bing: skipped by pacing; rightdao: cooldown active; duckduckgo: skipped by pacing; pacing: no free slot within 2000ms",
            "provider 'web_engines' failed: paced: no web engine free: duckduckgo: cooldown active; bing: cooldown active; rightdao: cooldown active",
            "provider 'bing' failed: paced: cooldown active, 512s left",
            "provider 'bing' failed: paced: skipped non-blocking to preserve latency",
        ];
        for _ in 0..10 {
            for msg in skips {
                let name = if msg.contains("'bing'") {
                    "bing"
                } else {
                    "web_engines"
                };
                assert_eq!(
                    record_provider_error(&breaker.try_acquire(name).unwrap(), msg),
                    ErrorClass::Skip,
                    "{msg}"
                );
            }
        }
        assert!(breaker.allow("web_engines"));
        assert!(breaker.allow("bing"));
    }

    #[test]
    fn real_failures_still_trip_the_breaker() {
        let breaker = CircuitBreaker::new(5, 30);
        let msg = "provider 'web_engines' failed: all engines failed: duckduckgo: request failed: connection reset";
        for _ in 0..4 {
            assert_eq!(
                record_provider_error(&breaker.try_acquire("web_engines").unwrap(), msg),
                ErrorClass::Failure
            );
            assert!(breaker.allow("web_engines"));
        }
        record_provider_error(&breaker.try_acquire("web_engines").unwrap(), msg);
        assert!(!breaker.allow("web_engines"));
    }

    #[test]
    fn one_engine_429_does_not_instantly_trip_an_aggregate() {
        let breaker = CircuitBreaker::new(5, 30);
        let msg = "provider 'web_engines' failed: all engines failed: bing: skipped by pacing; rightdao: rate_limited HTTP 429; duckduckgo: skipped by pacing";
        for aggregate in ["web_engines", "people", "pages", "discussions"] {
            assert_eq!(
                record_provider_error(&breaker.try_acquire(aggregate).unwrap(), msg),
                ErrorClass::Failure
            );
            assert!(breaker.allow(aggregate));
        }
        // A single provider's own 429 still opens its breaker at once.
        let own = "provider 'bing' failed: rate_limited HTTP 429";
        assert_eq!(
            record_provider_error(&breaker.try_acquire("bing").unwrap(), own),
            ErrorClass::TripNow
        );
        assert!(!breaker.allow("bing"));
    }

    #[test]
    fn provider_stat_served_by_is_additive_json() {
        let mut stat = ProviderStat {
            provider: "web_engines".into(),
            status: "ok".into(),
            hits: 7,
            latency_ms: 900,
            error: None,
            served_by: vec!["duckduckgo".into()],
        };
        let json = serde_json::to_value(&stat).unwrap();
        assert_eq!(json["served_by"], serde_json::json!(["duckduckgo"]));
        stat.served_by.clear();
        assert!(
            serde_json::to_value(&stat)
                .unwrap()
                .get("served_by")
                .is_none()
        );
        // Cached responses written before the field existed still load.
        let old: ProviderStat =
            serde_json::from_str(r#"{"provider":"osm","status":"ok","hits":3,"latency_ms":120}"#)
                .unwrap();
        assert!(old.served_by.is_empty());
    }

    // ---- search latency budget, town wait cap, caller locality ----

    /// A provider answering one hit after `delay`, recording the queries it was sent.
    struct FakeProvider {
        name: &'static str,
        delay: Duration,
        empty: bool,
        queued: std::sync::atomic::AtomicUsize,
        seen: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl FakeProvider {
        fn new(name: &'static str, delay_ms: u64) -> Arc<Self> {
            Arc::new(Self {
                name,
                delay: Duration::from_millis(delay_ms),
                empty: false,
                queued: Default::default(),
                seen: Arc::default(),
            })
        }

        fn empty(name: &'static str, delay_ms: u64) -> Arc<Self> {
            Arc::new(Self {
                name,
                delay: Duration::from_millis(delay_ms),
                empty: true,
                queued: Default::default(),
                seen: Arc::default(),
            })
        }
    }

    #[async_trait::async_trait]
    impl SearchProvider for FakeProvider {
        async fn pace_places_batch(&self, _: Duration) {
            self.queued
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        fn name(&self) -> &'static str {
            self.name
        }
        async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
            self.seen.lock().unwrap().push(q.query.clone());
            tokio::time::sleep(self.delay).await;
            if self.empty {
                return Ok(Vec::new());
            }
            Ok(vec![RawHit::simple(
                format!("https://{}.example.org/page", self.name),
                q.query.clone(),
                q.query.clone(),
                None,
            )])
        }
    }

    fn fake_engine(cfg: PirganoConfig, providers: Vec<Arc<dyn SearchProvider>>) -> SearchEngine {
        let cfg = Arc::new(cfg);
        SearchEngine {
            breaker: Arc::new(CircuitBreaker::new(
                cfg.search.circuit_breaker_failures,
                cfg.search.circuit_breaker_cooldown_secs,
            )),
            cfg,
            cache: CacheStore::open_in_memory().unwrap(),
            providers: Arc::new(providers),
            wikidata: None,
            document_osm: None,
            geocoder: None,
            provider_fingerprint: "test".into(),
            record_dir: None,
            inflight: Arc::default(),
            productivity: Arc::default(),
        }
    }

    fn budget_cfg(max_ms: u64, grace_ms: u64, early: &[&str]) -> PirganoConfig {
        let mut cfg = PirganoConfig::default();
        cfg.search.max_latency_ms = max_ms;
        cfg.search.grace_ms = grace_ms;
        cfg.search.early_exit = HashMap::from([(
            "places".to_string(),
            early.iter().map(|s| s.to_string()).collect(),
        )]);
        cfg
    }

    fn places_req(query: &str, providers: &[&str]) -> SearchRequest {
        let mut req = cache_key_req();
        req.queries = vec![query.to_string()];
        req.category = pirgano_core::SearchCategory::Places;
        req.providers = providers.iter().map(|s| s.to_string()).collect();
        req
    }

    fn status_of<'a>(resp: &'a SearchResponse, provider: &str) -> Vec<&'a str> {
        resp.provider_stats
            .iter()
            .filter(|s| s.provider == provider)
            .map(|s| s.status.as_str())
            .collect()
    }

    #[tokio::test]
    async fn manual_lookups_preserve_flags_and_make_one_provider_call_per_query() {
        let docs = FakeProvider::new("official_docs", 0);
        let engine = fake_engine(PirganoConfig::default(), vec![docs.clone()]);
        let mut req = cache_key_req();
        req.category = pirgano_core::SearchCategory::Tech;
        req.providers = vec!["official_docs".into()];
        let queries = [
            "curl --connect-timeout",
            "Docker default port -proxy",
            "Standardport von Docker",
            "Git config --list",
        ];
        for query in queries {
            req.queries = vec![query.into()];
            let response = engine.search(&req).await;
            assert_eq!(status_of(&response, "official_docs"), ["ok"], "{query}");
        }
        assert_eq!(docs.seen.lock().unwrap().as_slice(), queries);
    }

    #[tokio::test]
    async fn a_panicking_provider_fails_alone() {
        struct Broken;
        #[async_trait::async_trait]
        impl SearchProvider for Broken {
            fn name(&self) -> &'static str {
                "wikidata"
            }
            async fn search(&self, _: &ProviderQuery) -> Result<Vec<RawHit>> {
                panic!("unexpected answer")
            }
        }
        // The other provider answers later, so its task must outlive the panic.
        let osm = FakeProvider::new("osm", 50);
        let engine = fake_engine(PirganoConfig::default(), vec![Arc::new(Broken), osm]);
        let req = places_req("Parque Baena Madrid", &["osm", "wikidata"]);
        let response = engine.search(&req).await;
        assert_eq!(status_of(&response, "wikidata"), ["error"]);
        assert_eq!(status_of(&response, "osm"), ["ok"]);
        assert!(!response.results.is_empty());
    }

    #[tokio::test]
    async fn partial_index_coverage_does_not_open_the_aggregate_breaker() {
        struct Partial;
        #[async_trait::async_trait]
        impl SearchProvider for Partial {
            fn name(&self) -> &'static str {
                "people"
            }
            async fn search(&self, _: &ProviderQuery) -> Result<Vec<RawHit>> {
                Err(PirganoError::IncompleteSearch(
                    "bing (blocked HTTP 202)".into(),
                ))
            }
        }
        let mut cfg = PirganoConfig::default();
        cfg.search.circuit_breaker_failures = 1;
        let engine = fake_engine(cfg, vec![Arc::new(Partial)]);
        let mut req = cache_key_req();
        req.category = pirgano_core::SearchCategory::General;
        req.providers = vec!["people".into()];
        req.allow_domains = vec!["example.org".into()];
        for term in ["planning", "journals"] {
            req.queries = vec![term.into()];
            let response = engine.search(&req).await;
            assert_eq!(status_of(&response, "people"), ["partial"]);
            assert!(response.results.is_empty());
            assert!(
                response
                    .agent_hints
                    .iter()
                    .any(|h| h.contains("bing (blocked HTTP 202)"))
            );
        }
    }

    #[test]
    fn budget_applies_to_the_configured_categories_only() {
        let cfg = pirgano_core::config::SearchConfig::default();
        let (max_ms, grace_ms, early) = cfg
            .budget_for(pirgano_core::SearchCategory::Places)
            .unwrap();
        assert_eq!((max_ms, grace_ms), (1_000, 250));
        assert!(early.contains(&"web_engines".to_string()));
        assert!(
            cfg.budget_for(pirgano_core::SearchCategory::Travel)
                .is_none()
        );
        let (general_ms, _, general_early) = cfg
            .budget_for(pirgano_core::SearchCategory::General)
            .unwrap();
        assert_eq!(general_ms, 1_200);
        assert!(general_early.contains(&"ourrs".to_string()));
        let off = pirgano_core::config::SearchConfig {
            max_latency_ms: 0,
            ..cfg
        };
        assert!(
            off.budget_for(pirgano_core::SearchCategory::Places)
                .is_none()
        );
    }

    #[tokio::test]
    async fn early_exit_waits_only_a_grace_period_after_the_key_providers() {
        let engine = fake_engine(
            budget_cfg(5_000, 150, &["osm"]),
            vec![
                FakeProvider::new("osm", 10),
                FakeProvider::new("wikipedia", 40),
                FakeProvider::new("heritage", 3_000),
            ],
        );
        let t0 = Instant::now();
        let resp = engine
            .search(&places_req(
                "Parque Baena Madrid",
                &["osm", "wikipedia", "heritage"],
            ))
            .await;
        let took = t0.elapsed();
        assert!(took < Duration::from_millis(1_000), "took {took:?}");
        assert_eq!(status_of(&resp, "osm"), ["ok"]);
        assert_eq!(status_of(&resp, "wikipedia"), ["ok"]);
        assert_eq!(status_of(&resp, "heritage"), ["late"]);
        assert!(resp.results.iter().any(|h| h.domain == "osm.example.org"));
        assert!(
            !resp
                .results
                .iter()
                .any(|h| h.domain == "heritage.example.org")
        );
    }

    #[tokio::test]
    async fn a_key_provider_with_nothing_turns_the_early_exit_off() {
        let engine = fake_engine(
            budget_cfg(600, 50, &["osm", "web_engines"]),
            vec![
                FakeProvider::new("osm", 10),
                FakeProvider::empty("web_engines", 10),
                FakeProvider::new("wikipedia", 300),
            ],
        );
        let resp = engine
            .search(&places_req(
                "Parque Baena Madrid",
                &["osm", "web_engines", "wikipedia"],
            ))
            .await;
        assert_eq!(status_of(&resp, "wikipedia"), ["ok"]);
    }

    #[tokio::test]
    async fn a_recorded_search_replays_to_the_same_ranking() {
        let dir = std::env::temp_dir().join(format!("pirgano-record-test-{}", std::process::id()));
        let mut engine = fake_engine(
            PirganoConfig::default(),
            vec![
                FakeProvider::new("osm", 5),
                FakeProvider::new("wikipedia", 5),
            ],
        );
        engine.record_dir = Some(dir.clone());
        let resp = engine
            .search(&places_req("Parque Baena Madrid", &["osm", "wikipedia"]))
            .await;
        let file = std::fs::read_dir(&dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let rec = crate::replay::FusionRecord::load(&file).unwrap();
        assert_eq!(rec.observations.len(), 2);
        assert!(rec.observations.iter().all(|stat| stat.status == "ok"));
        let replayed = rec.rank(&engine.cfg.search.fusion_for(rec.category));
        std::fs::remove_dir_all(&dir).ok();
        let urls = |hits: &[SearchHit]| hits.iter().map(|h| h.url.clone()).collect::<Vec<_>>();
        assert!(!resp.results.is_empty());
        assert_eq!(urls(&replayed), urls(&resp.results));
    }

    #[tokio::test]
    async fn the_deadline_drops_providers_still_running() {
        // The early-exit provider itself is slow: only the deadline ends the wait.
        let engine = fake_engine(
            budget_cfg(300, 100, &["wikidata"]),
            vec![
                FakeProvider::new("osm", 10),
                FakeProvider::new("wikidata", 3_000),
            ],
        );
        let t0 = Instant::now();
        let resp = engine
            .search(&places_req("Parque Baena Madrid", &["osm", "wikidata"]))
            .await;
        let took = t0.elapsed();
        assert!(took >= Duration::from_millis(290), "took {took:?}");
        assert!(took < Duration::from_millis(1_200), "took {took:?}");
        assert_eq!(status_of(&resp, "osm"), ["ok"]);
        assert_eq!(status_of(&resp, "wikidata"), ["late"]);
        // A budget drop is not a provider failure.
        assert!(engine.breaker.allow("wikidata"));
    }

    #[tokio::test]
    async fn categories_without_a_budget_wait_for_every_provider() {
        let engine = fake_engine(
            budget_cfg(100, 10, &["osm"]),
            vec![
                FakeProvider::new("osm", 10),
                FakeProvider::new("wikipedia", 400),
            ],
        );
        let mut req = places_req("Parque Baena Madrid", &["osm", "wikipedia"]);
        req.category = pirgano_core::SearchCategory::Travel;
        let resp = engine.search(&req).await;
        assert_eq!(status_of(&resp, "wikipedia"), ["ok"]);
    }

    #[tokio::test]
    async fn a_budgeted_answer_is_cached() {
        let osm = FakeProvider::new("osm", 10);
        let mut cfg = budget_cfg(300, 50, &["osm"]);
        cfg.search.cache_ttl_secs = 60;
        let engine = fake_engine(cfg, vec![osm.clone(), FakeProvider::new("heritage", 3_000)]);
        let req = places_req("Parque Baena Madrid", &["osm", "heritage"]);
        let first = engine.search(&req).await;
        assert_eq!(status_of(&first, "heritage"), ["late"]);
        let t0 = Instant::now();
        let second = engine.search(&req).await;
        assert!(t0.elapsed() < Duration::from_millis(100));
        assert_eq!(
            osm.seen.lock().unwrap().len(),
            1,
            "second answer comes from the cache"
        );
        let urls = |r: &SearchResponse| r.results.iter().map(|h| h.url.clone()).collect::<Vec<_>>();
        assert_eq!(urls(&first), urls(&second));
    }

    #[tokio::test]
    async fn collector_counts_one_task_per_provider_and_query() {
        let (tx, mut rx) = mpsc::channel(8);
        let batch = |name: &str| RawBatch {
            provider: name.to_string(),
            raw_hits: Vec::new(),
            stat: ProviderStat {
                provider: name.to_string(),
                status: "ok".into(),
                hits: 0,
                latency_ms: 0,
                error: None,
                served_by: Vec::new(),
            },
            lists: Vec::new(),
        };
        let hits = |name: &str| RawBatch {
            raw_hits: ["a", "b"]
                .into_iter()
                .map(|n| {
                    RawHit::simple(
                        format!("https://example.org/{n}"),
                        n.into(),
                        "".into(),
                        None,
                    )
                })
                .collect(),
            ..batch(name)
        };
        assert!(!enough_quality(&[hits("a"), hits("a")], 1));
        assert!(enough_quality(&[hits("a"), hits("b")], 1));
        assert!(!enough_quality(&[hits("a"), hits("b")], 2));
        // Two queries: osm answers both, web_engines one of two.
        tx.send(batch("osm")).await.unwrap();
        tx.send(batch("web_engines")).await.unwrap();
        tx.send(batch("osm")).await.unwrap();
        let spawned: Vec<String> = ["osm", "osm", "web_engines", "web_engines"]
            .map(String::from)
            .to_vec();
        let budget = SearchBudget {
            deadline: Instant::now() + Duration::from_millis(150),
            grace: Duration::from_millis(10),
            early_exit: vec!["web_engines".into(), "not_running".into()],
            extension: None,
        };
        let (batches, late) =
            collect_batches(&mut rx, &spawned, Some(&budget), &WaitHints::default()).await;
        assert_eq!(batches.len(), 3);
        assert_eq!(late, ["web_engines"]);
        drop(tx);
    }

    fn general_req(query: &str, providers: &[&str]) -> SearchRequest {
        let mut req = places_req(query, providers);
        req.category = pirgano_core::SearchCategory::General;
        req
    }

    fn extension_cfg(max_ms: u64, extend_ms: u64) -> PirganoConfig {
        let mut cfg = PirganoConfig::default();
        cfg.search.max_latency_ms_by_category = HashMap::from([("general".to_string(), max_ms)]);
        cfg.search.extend_ms_by_category = HashMap::from([("general".to_string(), extend_ms)]);
        cfg.search.early_exit = HashMap::from([("general".to_string(), vec!["ourrs".to_string()])]);
        cfg
    }

    #[tokio::test]
    async fn the_deadline_extends_for_a_slow_ourrs_and_ends_when_it_answers() {
        let engine = fake_engine(
            extension_cfg(200, 600),
            vec![
                FakeProvider::new("ourrs", 350),
                FakeProvider::new("wikipedia", 10),
                FakeProvider::new("bluesky", 3_000),
            ],
        );
        let t0 = Instant::now();
        let resp = engine
            .search(&general_req(
                "heat pump",
                &["ourrs", "wikipedia", "bluesky"],
            ))
            .await;
        let took = t0.elapsed();
        assert_eq!(status_of(&resp, "ourrs"), ["ok"]);
        assert_eq!(status_of(&resp, "bluesky"), ["late"]);
        assert!(
            took < Duration::from_millis(700),
            "ended when ourrs answered, took {took:?}"
        );
    }

    #[tokio::test]
    async fn the_extension_is_capped() {
        let engine = fake_engine(
            extension_cfg(150, 150),
            vec![
                FakeProvider::new("ourrs", 3_000),
                FakeProvider::new("wikipedia", 10),
            ],
        );
        let t0 = Instant::now();
        let resp = engine
            .search(&general_req("heat pump", &["ourrs", "wikipedia"]))
            .await;
        let took = t0.elapsed();
        assert_eq!(status_of(&resp, "ourrs"), ["late"]);
        assert!(
            took >= Duration::from_millis(290) && took < Duration::from_millis(900),
            "took {took:?}"
        );
    }

    #[tokio::test]
    async fn web_engines_wait_for_the_town_only_briefly() {
        let web = FakeProvider::new("web_engines", 0);
        let mut cfg = PirganoConfig::default();
        cfg.providers.reverse_geocode.engine_wait_ms = 100;
        let engine = fake_engine(cfg, vec![web.clone()]);
        let req = places_req("Festa Dei Bambini Lavina", &["web_engines"]);
        let slow_town: TownLookup = async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            Some(Arc::new(TownHint {
                name: "Rezzo".into(),
                localized: None,
            }))
        }
        .boxed()
        .shared();
        let t0 = Instant::now();
        let (mut rx, _) = engine.spawn_federated(&req.queries, &req, "it", slow_town, None);
        let batch = rx.recv().await.unwrap();
        assert!(t0.elapsed() < Duration::from_millis(1_000));
        assert_eq!(batch.stat.status, "ok");
        assert_eq!(
            web.seen.lock().unwrap().as_slice(),
            ["Festa Dei Bambini Lavina"]
        );

        // A town that is ready (cached, or given by the caller) is used.
        let ready: TownLookup = futures::future::ready(Some(Arc::new(TownHint {
            name: "Rezzo".into(),
            localized: None,
        })))
        .boxed()
        .shared();
        let (mut rx, _) = engine.spawn_federated(&req.queries, &req, "it", ready, None);
        rx.recv().await.unwrap();
        assert_eq!(
            web.seen.lock().unwrap()[1],
            "Festa Dei Bambini Lavina Rezzo"
        );
    }

    #[tokio::test]
    async fn caller_locality_is_the_town_without_a_lookup() {
        let web = FakeProvider::new("web_engines", 0);
        let engine = fake_engine(PirganoConfig::default(), vec![web.clone()]);
        let mut req = places_req("Festa Dei Bambini Lavina", &["web_engines"]);
        req.locality = Some("  Rezzo ".into());
        let resp = engine.search(&req).await;
        assert_eq!(status_of(&resp, "web_engines"), ["ok"]);
        assert_eq!(
            web.seen.lock().unwrap().as_slice(),
            ["Festa Dei Bambini Lavina Rezzo"]
        );

        // Blank means "not given"; other categories ignore it.
        assert!(caller_town(Some("   ")).is_none());
        let mut travel = req.clone();
        travel.category = pirgano_core::SearchCategory::Travel;
        assert!(engine.start_town_lookup(&travel, "it").await.is_none());
    }

    #[test]
    fn locality_is_optional_in_requests_and_part_of_the_cache_key() {
        let old: SearchRequest =
            serde_json::from_str(r#"{"queries":["Alhambra"],"category":"places"}"#).unwrap();
        assert!(old.locality.is_none());
        let mut typed = old.clone();
        typed.place_type = Some("park".into());
        assert_ne!(
            build_cache_key(&old.queries, &old, "es", "fp"),
            build_cache_key(&old.queries, &typed, "es", "fp")
        );
        assert!(!serde_json::to_string(&old).unwrap().contains("locality"));
        let new: SearchRequest = serde_json::from_str(
            r#"{"queries":["Alhambra"],"category":"places","locality":"Granada"}"#,
        )
        .unwrap();
        assert_eq!(new.locality.as_deref(), Some("Granada"));
        let q = vec!["Alhambra".to_string()];
        assert_ne!(
            build_cache_key(&q, &old, "es", "fp"),
            build_cache_key(&q, &new, "es", "fp")
        );
    }

    #[tokio::test]
    async fn only_unbudgeted_places_batches_queue() {
        let web = FakeProvider::new("web_engines", 1);
        let mut cfg = PirganoConfig::default();
        cfg.providers.web_engines.enabled = true;
        let engine = fake_engine(cfg, vec![web.clone()]);
        let mut req = places_req("Parco Roma", &[]);
        engine.search(&req).await;
        req.batch = true;
        req.time_budget_ms = Some(500);
        engine.search(&req).await;
        req.time_budget_ms = None;
        req.exclude_providers.push("web_engines".into());
        engine.search(&req).await;
        req.exclude_providers.clear();
        req.providers.push("web_engines".into());
        engine.search(&req).await;
        req.providers.clear();
        assert_eq!(web.queued.load(std::sync::atomic::Ordering::Relaxed), 0);
        engine.search(&req).await;
        assert_eq!(web.queued.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn web_retry_honours_opt_in_exclusions_and_explicit_provider_lists() {
        for (on, excluded, explicit, expected) in [
            (false, false, false, 0),
            (true, true, false, 0),
            (true, false, true, 1),
            (true, false, false, 2),
        ] {
            let web = FakeProvider::empty("web_engines", 1);
            let mut cfg = PirganoConfig::default();
            cfg.providers.web_engines.enabled = on;
            let engine = fake_engine(cfg, vec![web.clone()]);
            let mut req = places_req("Il Ponte Roma", &[]);
            req.lang = Some("it".into());
            req.place_type = Some("restaurant".into());
            if excluded {
                req.exclude_providers.push("web_engines".into());
            }
            if explicit {
                req.providers.push("web_engines".into());
            }
            engine.search(&req).await;
            let seen = web.seen.lock().unwrap();
            assert_eq!(
                seen.len(),
                expected,
                "on={on}, excluded={excluded}, explicit={explicit}"
            );
            assert!(seen.iter().all(|q| q.contains("ristorante")));
        }
    }

    #[tokio::test]
    async fn identical_concurrent_searches_run_once() {
        let osm = FakeProvider::new("osm", 50);
        let engine = fake_engine(PirganoConfig::default(), vec![osm.clone()]);
        let req = places_req("Parque Baena Madrid", &["osm"]);
        let (a, b) = tokio::join!(engine.search(&req), engine.search(&req));
        assert_eq!(osm.seen.lock().unwrap().len(), 1);
        assert_eq!(a.results.len(), b.results.len());
        engine.search(&req).await;
        assert_eq!(
            osm.seen.lock().unwrap().len(),
            2,
            "completed results must not be reused by default"
        );
    }

    #[tokio::test]
    async fn streaming_honors_the_caller_budget() {
        let engine = fake_engine(
            PirganoConfig::default(),
            vec![
                FakeProvider::new("osm", 10),
                FakeProvider::new("wikipedia", 3_000),
            ],
        );
        let mut req = places_req("Madrid", &["osm", "wikipedia"]);
        req.time_budget_ms = Some(200);
        let (mut rx, _, _) = engine.search_streaming(&req);
        assert_eq!(rx.recv().await.unwrap().provider, "osm");
        assert!(
            tokio::time::timeout(Duration::from_secs(1), rx.recv())
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn the_callers_time_budget_caps_every_category() {
        let engine = fake_engine(
            PirganoConfig::default(),
            vec![
                FakeProvider::new("osm", 10),
                FakeProvider::new("wikipedia", 3_000),
            ],
        );
        let mut req = places_req("Parque Baena Madrid", &["osm", "wikipedia"]);
        req.category = pirgano_core::SearchCategory::Travel;
        req.time_budget_ms = Some(200);
        let t0 = Instant::now();
        let resp = engine.search(&req).await;
        assert!(t0.elapsed() < Duration::from_millis(1_000));
        assert_eq!(status_of(&resp, "osm"), ["ok"]);
        assert_eq!(status_of(&resp, "wikipedia"), ["late"]);
    }
}
