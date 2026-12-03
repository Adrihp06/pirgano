use crate::circuit::CircuitBreaker;
use crate::providers::archive_org::ArchiveOrgProvider;
use crate::providers::arxiv::ArxivProvider;
use crate::providers::bluesky::BlueskyProvider;
use crate::providers::crossref::CrossrefProvider;
use crate::providers::devto::DevToProvider;
use crate::providers::discourse::DiscourseProvider;
use crate::providers::gdelt::GdeltProvider;
use crate::providers::github::GitHubProvider;
use crate::providers::hackernews::HackerNewsProvider;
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
use crate::providers::ourrs::{OurrsConversationsProvider, OurrsProvider, new_shared_ourrs_limiter};
use crate::providers::packages::PackagesProvider;
use crate::providers::rss::RssProvider;
use crate::providers::stackexchange::StackExchangeProvider;
use crate::providers::wikidata::WikidataProvider;
use crate::providers::wikinews::WikinewsProvider;
use crate::providers::wikipedia::WikipediaProvider;
use crate::providers::wikivoyage::WikivoyageProvider;
use crate::providers::{ProviderQuery, RawHit, SearchProvider, strip_search_operators};
use crate::router::route_providers;
use futures::stream::{FuturesUnordered, StreamExt};
use krill_core::tokens::detect_language;
use krill_core::url_norm::{domain_matches_filter, extract_domain, normalize_url};
use krill_core::{
    CapabilitiesResponse, KrillConfig, KrillError, ProviderCapability, ProviderStat, Result,
    SearchHit, SearchRequest, SearchResponse, SourceTrust,
};
use krill_fetch::CacheStore;
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tracing::debug;

#[derive(Clone)]
pub struct SearchEngine {
    cfg: Arc<KrillConfig>,
    cache: CacheStore,
    providers: Arc<Vec<Arc<dyn SearchProvider>>>,
    breaker: Arc<CircuitBreaker>,
}

#[derive(Debug, Clone)]
pub struct StreamedBatch {
    pub provider: String,
    pub hits: Vec<SearchHit>,
    pub stat: ProviderStat,
}

impl SearchEngine {
    pub fn new(cfg: Arc<KrillConfig>, cache: CacheStore) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_millis(
                cfg.search.provider_timeout_ms.max(4_000) + 1_500,
            ))
            .user_agent(&cfg.general.user_agent)
            .build()
            .map_err(|e| KrillError::Http(format!("provider http client: {e}")))?;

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
        if cfg.providers.wikidata.enabled {
            providers.push(Arc::new(WikidataProvider::new(client.clone())));
        }
        if cfg.providers.wikipedia.enabled {
            providers.push(Arc::new(WikipediaProvider::new(client.clone())));
        }
        if cfg.providers.wikivoyage.enabled {
            providers.push(Arc::new(WikivoyageProvider::new(client.clone())));
        }
        if cfg.providers.wikinews.enabled {
            providers.push(Arc::new(WikinewsProvider::new(client.clone())));
        }
        if cfg.providers.osm.enabled {
            providers.push(Arc::new(OsmNominatimProvider::new(client.clone())));
        }
        if cfg.providers.stackexchange.enabled {
            providers.push(Arc::new(StackExchangeProvider::new(
                client.clone(),
                cfg.providers.stackexchange.clone(),
            )));
        }
        if cfg.providers.mdn.enabled {
            providers.push(Arc::new(MdnProvider::new(client.clone())));
        }
        if cfg.providers.github.enabled {
            providers.push(Arc::new(GitHubProvider::new(client.clone())));
        }
        if cfg.providers.gdelt.enabled {
            providers.push(Arc::new(GdeltProvider::new(client.clone())));
        }
        if cfg.providers.openalex.enabled {
            providers.push(Arc::new(OpenAlexProvider::new(
                client.clone(),
                cfg.providers.openalex.clone(),
            )));
        }
        if cfg.providers.hackernews.enabled {
            providers.push(Arc::new(HackerNewsProvider::new(client.clone())));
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
            providers.push(Arc::new(LobstersProvider::new(client.clone(), cache.clone())));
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
        if cfg.providers.openlibrary.enabled {
            providers.push(Arc::new(OpenLibraryProvider::new(client.clone())));
        }
        for plugin in &cfg.providers.http_plugins {
            if plugin.enabled && !plugin.url.trim().is_empty() {
                providers.push(Arc::new(HttpPluginProvider::new(
                    client.clone(),
                    plugin.clone(),
                )));
            }
        }

        let breaker = Arc::new(CircuitBreaker::new(
            cfg.search.circuit_breaker_failures,
            cfg.search.circuit_breaker_cooldown_secs,
        ));

        Ok(Self {
            cfg,
            cache,
            providers: Arc::new(providers),
            breaker,
        })
    }

    pub fn available_providers(&self) -> Vec<&'static str> {
        self.providers.iter().map(|p| p.name()).collect()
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
                    "hackernews" => "Live tech, AI, and engineering discussions",
                    "rss" => "Curated real-time press, science & security feeds (BBC, Guardian, El Pais, elDiario.es, RTVE, Euronews, France24, DW, Agencia SINC, Xataka, Ars Technica, Nature, Schneier, BleepingComputer, Krebs, CISA, MIT AI, HF Blog)",
                    "lobsters" => "Lobsters high-signal engineering & security aggregator (0 EUR, zero key): hottest/newest/tag JSON feeds",
                    "mastodon" => "Fediverse / Mastodon public hashtag timelines (0 EUR, zero key): promotes external news cards on News queries",
                    "ietf" => "Official IETF Datatracker API (0 EUR, zero key): RFCs & Internet-Drafts (TLS, PQC, HTTP, DNS, OAuth)",
                    "huggingface" => "Hugging Face Hub API (0 EUR, zero key): Daily AI Papers & top models by downloads",
                    "osv" => "OSV.dev Open Source Vulnerability DB (0 EUR, zero key): direct CVE/GHSA/RUSTSEC lookup & package advisories",
                    "packages" => "Developer package registries (0 EUR, zero key): crates.io (Rust), npm (JS/TS), and PyPI (Python)",
                    "arxiv" => "Official arXiv Atom Search API (0 EUR, zero key): CS, cryptography, AI, physics & math preprints",
                    "crossref" => "Official Crossref Works API (0 EUR, zero key): peer-reviewed DOIs, journals, citations & abstracts",
                    "openlibrary" => "Internet Archive Open Library API (0 EUR, zero key): books, authors & bibliography",
                    "gdelt" => "Global real-time news index",
                    "ourrs" => "European Open Web Index (1.4B+ web pages via /api/public/v1/search). Native syntax: \"exact phrase\", +required (extra unmatched words are dropped unless prefixed with +), -excluded, title:value, host:domain.tld (unknown fields return 0 hits), singular != plural.",
                    "ourrs_conversations" => "Forums, Q&A, reviews, and community threads indexed in the European Open Web Index (/api/public/v1/conversations, shares OURRS free key)",
                    "wikidata" => "CC0 structured entity graph: verified official websites (P856), coordinates (P625), and multilingual Wikipedia sitelinks for municipalities, museums, monuments, and organizations",
                    "stackexchange" => "Stack Exchange Q&A across Stack Overflow, Travel, Outdoors, Expatriates, Cooking, and SuperUser (300/day free keyless with auto-pacing, 10k/day with free StackApps key)",
                    "mdn" => "Official MDN Web Docs reference for JavaScript, TypeScript, Web APIs, HTTP, CSS, HTML, WASM",
                    "lemmy" => "Open-source federated Reddit alternative (ActivityPub / Lemmy v3 API, 0 EUR, zero key): community posts & discussions",
                    "discourse" => "Generic public Discourse forums (/search.json, 0 EUR, zero key): OSM community, Rust, Python + configurable extra_hosts",
                    "bluesky" => "Bluesky AT Protocol real-time social search (0 EUR with free account App Password): strong coverage in Japan, UK, Europe & live local tips",
                    "devto" => "DEV.to developer community articles & tutorials (0 EUR, zero key)",
                    "archive_org" => "Internet Archive 100M+ books, travel guides, local histories & cultural archives (0 EUR, zero key)",
                    "japan_search" => "Japan Search official jps-cross REST API (30M+ Japanese shrines, temples, gardens & cultural properties with coordinates, 0 EUR, zero key)",
                    "hotpepper" => "Recruit HotPepper Gourmet official API for Japan dining/cafes/izakayas with lat/lng, opening hours & URLs (0 EUR with free Recruit key)",
                    "marginalia" => "Independent non-commercial text web & technical blogs (requires personal free API key)",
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
                "AI-FIRST PLAYBOOK FOR KRILL:\n",
                "1) TOOL SELECTION:\n",
                "   - `web_search`: Fast federated discovery returning URLs, snippets, `entity_match` (0..1), and structured `place` facts (`website`, `opening_hours`, `phone`, `wikidata`, `wikipedia`, `distance_km`). Set `fetch_top: 1..=3` (+ `follow_place_links: true` for places) to search AND read top pages in 1 call.\n",
                "   - `web_fetch`: Clean Markdown/Text/PDF extraction for known URLs. Use `follow_place_links: true` on official business/venue websites to auto-crawl up to 3 internal hours/visit/access/about subpages and return `opening_hours_hints[]` + clean `images[]`. Use `query: \"...\"` on long docs to rerank chunks instead of blind truncation. Wikipedia URLs auto-use the fast Wikipedia Action API.\n",
                "   - `web_research`: Multi-source research with speculative fetch, BM25F/model2vec reranking, and exact `max_tokens` packing.\n",
                "   - `web_map`: Discover URLs on a domain via `/llms.txt`, `/robots.txt`, `/sitemap.xml`, or Common Crawl CDX.\n",
                "   - `web_images`: Open-licensed CC/PD images (Openverse, Wikimedia Commons, NASA) with `commercial_ok` & attribution.\n",
                "2) GOLDEN RULES FOR `category: \"places\"` (local POIs, venues, monuments):\n",
                "   - ALWAYS pass `category: \"places\"` + `near: {lat, lon, radius_km}` (e.g. 5.0) when coordinates are known; omit `lang` so script-first auto-detection picks the local Wikipedia/Wikidata language.\n",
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
        let start = Instant::now();
        let queries = normalize_queries(&req.queries);
        let lang = req
            .lang
            .clone()
            .unwrap_or_else(|| detect_language(&queries.join(" ")));

        if queries.is_empty() {
            return SearchResponse {
                queries,
                detected_lang: lang,
                results: Vec::new(),
                provider_stats: Vec::new(),
                agent_hints: vec!["Provide at least one non-empty query in `queries`.".into()],
                fetched_pages: Vec::new(),
                formatted: None,
                latency_ms: 0,
                source_trust: SourceTrust::UntrustedWeb,
            };
        }

        // Check search cache
        let cache_key = build_cache_key(&queries, req, &lang);
        if let Some(cached_json) = self.cache.get_kv(&cache_key).await {
            if let Ok(mut cached) = serde_json::from_str::<SearchResponse>(&cached_json) {
                cached.latency_ms = start.elapsed().as_millis() as u64;
                metrics::counter!("krill_search_cache_hits_total").increment(1);
                return cached;
            }
        }
        metrics::counter!("krill_search_cache_misses_total").increment(1);

        let (mut rx, _selected) = self.spawn_federated(&queries, req, &lang);

        let mut all_batches: Vec<(String, Vec<RawHit>)> = Vec::new();
        let mut stats: Vec<ProviderStat> = Vec::new();

        while let Some(batch) = rx.recv().await {
            stats.push(batch.stat);
            all_batches.push((batch.provider, batch.raw_hits));
        }

        let has_post_filters = req.freshness != krill_core::Freshness::Any
            || req.max_per_domain.is_some()
            || req.min_entity_match.is_some()
            || req.require_dated;
        let pre_limit = if has_post_filters {
            req.max_results.saturating_mul(4).max(40)
        } else {
            req.max_results
        };
        let mut results = fuse_rrf(
            all_batches,
            &queries,
            req.category,
            req.near,
            &req.allow_domains,
            &req.deny_domains,
            pre_limit,
        );
        apply_freshness_ranking(&mut results, req.freshness);
        apply_output_filters(
            &mut results,
            req.max_per_domain,
            req.min_entity_match,
            req.require_dated,
        );
        results.truncate(req.max_results);

        let mut agent_hints = build_agent_hints(req, &queries, &results, &stats);
        if req.verbosity == krill_core::OutputVerbosity::Minimal {
            for hit in &mut results {
                if hit.snippet.chars().count() > 180 {
                    hit.snippet = format!("{}…", hit.snippet.chars().take(180).collect::<String>());
                }
            }
            stats.clear();
            agent_hints.clear();
        }
        let formatted = krill_core::format_search_hits(&results, req.output_format);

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

        if !resp.results.is_empty() {
            if let Ok(json) = serde_json::to_string(&resp) {
                self.cache
                    .put_kv(&cache_key, &json, self.cfg.search.cache_ttl_secs)
                    .await;
            }
        }

        metrics::histogram!("krill_search_latency_ms").record(resp.latency_ms as f64);
        resp
    }

    /// Streams search results provider-by-provider as they complete so `web_research`
    /// can launch Speculative Pipelined Fetch immediately on fast providers!
    pub fn search_streaming(
        &self,
        req: &SearchRequest,
    ) -> (mpsc::Receiver<StreamedBatch>, String, Vec<String>) {
        let queries = normalize_queries(&req.queries);
        let lang = req
            .lang
            .clone()
            .unwrap_or_else(|| detect_language(&queries.join(" ")));
        let (mut raw_rx, _) = self.spawn_federated(&queries, req, &lang);
        let (tx, rx) = mpsc::channel(32);

        let allow = req.allow_domains.clone();
        let deny = req.deny_domains.clone();
        let max_results = req.max_results;
        let queries_for_stream = queries.clone();
        let category_for_stream = req.category;
        let freshness_for_stream = req.freshness;
        let max_per_domain = req.max_per_domain;
        let min_entity_match = req.min_entity_match;
        let require_dated = req.require_dated;
        let near = req.near;

        tokio::spawn(async move {
            let pre_limit = if freshness_for_stream == krill_core::Freshness::Any
                && max_per_domain.is_none()
                && min_entity_match.is_none()
                && !require_dated
            {
                max_results
            } else {
                max_results.saturating_mul(3).max(30)
            };
            while let Some(raw_batch) = raw_rx.recv().await {
                let mut hits = fuse_rrf(
                    vec![(raw_batch.provider.clone(), raw_batch.raw_hits)],
                    &queries_for_stream,
                    category_for_stream,
                    near,
                    &allow,
                    &deny,
                    pre_limit,
                );
                apply_freshness_ranking(&mut hits, freshness_for_stream);
                apply_output_filters(&mut hits, max_per_domain, min_entity_match, require_dated);
                hits.truncate(max_results);
                let _ = tx
                    .send(StreamedBatch {
                        provider: raw_batch.provider,
                        hits,
                        stat: raw_batch.stat,
                    })
                    .await;
            }
        });

        (rx, lang, queries)
    }

    fn spawn_federated(
        &self,
        queries: &[String],
        req: &SearchRequest,
        lang: &str,
    ) -> (mpsc::Receiver<RawBatch>, Vec<String>) {
        let avail = self.available_providers();
        let selected = route_providers(
            queries,
            req.category,
            req.freshness,
            &req.providers,
            &req.exclude_providers,
            &avail,
        );

        let (tx, rx) = mpsc::channel(32);
        let providers = self.providers.clone();
        let breaker = self.breaker.clone();
        let timeout_ms = self.cfg.search.provider_timeout_ms;
        let queries_owned = queries.to_vec();
        let lang_owned = lang.to_string();
        let lang_explicit = req.lang.is_some();
        let freshness = req.freshness;
        let category = req.category;
        let near = req.near;
        let per_limit = req.max_results.clamp(5, 15);
        let selected_clone = selected.clone();

        tokio::spawn(async move {
            let mut futs = FuturesUnordered::new();

            for pname in selected_clone {
                let Some(provider) = providers.iter().find(|p| p.name() == pname).cloned() else {
                    continue;
                };
                for q_str in &queries_owned {
                    let provider = provider.clone();
                    let breaker = breaker.clone();
                    // Preserve OURRS native search operators ("...", +word, -word, title:, host:)
                    // for OURRS providers, while stripping them to clean text for OSM/MediaWiki/etc.
                    let effective_query = if matches!(provider.name(), "ourrs" | "ourrs_conversations")
                    {
                        q_str.clone()
                    } else {
                        strip_search_operators(q_str)
                    };
                    let pq = ProviderQuery {
                        query: effective_query,
                        lang: lang_owned.clone(),
                        lang_explicit,
                        freshness,
                        category,
                        near,
                        limit: per_limit,
                    };
                    futs.push(async move {
                        let name = provider.name();
                        let t0 = Instant::now();
                        if !breaker.allow(name) {
                            return RawBatch {
                                provider: name.to_string(),
                                raw_hits: Vec::new(),
                                stat: ProviderStat {
                                    provider: name.to_string(),
                                    status: "circuit_open".to_string(),
                                    hits: 0,
                                    latency_ms: 0,
                                    error: Some("skipped by circuit breaker".to_string()),
                                },
                            };
                        }

                        let effective_timeout_ms =
                            if matches!(name, "ourrs" | "ourrs_conversations") {
                                timeout_ms.max(3_500)
                            } else if matches!(name, "wikipedia" | "wikidata" | "osm") {
                                timeout_ms.max(3_200)
                            } else {
                                timeout_ms
                            };
                        let res = tokio::time::timeout(
                            Duration::from_millis(effective_timeout_ms),
                            provider.search(&pq),
                        )
                        .await;
                        let elapsed = t0.elapsed().as_millis() as u64;

                        match res {
                            Ok(Ok(hits)) => {
                                breaker.record_success(name);
                                metrics::counter!("krill_provider_requests_total", "provider" => name, "status" => "ok").increment(1);
                                let count = hits.len();
                                RawBatch {
                                    provider: name.to_string(),
                                    raw_hits: hits,
                                    stat: ProviderStat {
                                        provider: name.to_string(),
                                        status: "ok".to_string(),
                                        hits: count,
                                        latency_ms: elapsed,
                                        error: None,
                                    },
                                }
                            }
                            Ok(Err(e)) => {
                                let msg = e.to_string();
                                if msg.contains("paced:") {
                                    metrics::counter!("krill_provider_requests_total", "provider" => name, "status" => "paced").increment(1);
                                    return RawBatch {
                                        provider: name.to_string(),
                                        raw_hits: Vec::new(),
                                        stat: ProviderStat {
                                            provider: name.to_string(),
                                            status: "paced".to_string(),
                                            hits: 0,
                                            latency_ms: elapsed,
                                            error: None,
                                        },
                                    };
                                }
                                if msg.contains("rate_limited") {
                                    breaker.trip_immediately(name);
                                } else {
                                    breaker.record_failure(name);
                                }
                                debug!("provider {name} error: {msg}");
                                metrics::counter!("krill_provider_requests_total", "provider" => name, "status" => "error").increment(1);
                                RawBatch {
                                    provider: name.to_string(),
                                    raw_hits: Vec::new(),
                                    stat: ProviderStat {
                                        provider: name.to_string(),
                                        status: "error".to_string(),
                                        hits: 0,
                                        latency_ms: elapsed,
                                        error: Some(msg),
                                    },
                                }
                            }
                            Err(_) => {
                                breaker.record_failure(name);
                                metrics::counter!("krill_provider_requests_total", "provider" => name, "status" => "timeout").increment(1);
                                RawBatch {
                                    provider: name.to_string(),
                                    raw_hits: Vec::new(),
                                    stat: ProviderStat {
                                        provider: name.to_string(),
                                        status: "timeout".to_string(),
                                        hits: 0,
                                        latency_ms: elapsed,
                                        error: Some(format!("exceeded {timeout_ms}ms")),
                                    },
                                }
                            }
                        }
                    });
                }
            }

            while let Some(batch) = futs.next().await {
                if tx.send(batch).await.is_err() {
                    break;
                }
            }
        });

        (rx, selected)
    }
}

struct RawBatch {
    provider: String,
    raw_hits: Vec<RawHit>,
    stat: ProviderStat,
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
        .filter(|s| matches!(s.status.as_str(), "error" | "timeout" | "circuit_open"))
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

    if results.is_empty() {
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
        if matches!(req.category, krill_core::SearchCategory::Places) {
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
        }
        if matches!(req.category, krill_core::SearchCategory::Auto)
            && stats.iter().any(|s| s.provider == "openalex" && s.hits > 0)
            && stats.iter().any(|s| s.provider == "osm")
        {
            hints.push(
                "For local places/businesses, pass `category: \"places\"` or `exclude_providers: [\"openalex\", \"rss\"]` for cleaner results."
                    .to_string(),
            );
        }
    }
    hints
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

fn build_cache_key(queries: &[String], req: &SearchRequest, lang: &str) -> String {
    let mut hasher = Sha256::new();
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
    format!("search:{}", hex::encode(hasher.finalize()))
}

/// Reciprocal Rank Fusion (RRF, k = 60) with canonical URL deduplication,
/// structured `PlaceMetadata` merging, strict `entity_match` scoring, and raw-OSM demotion.
pub fn fuse_rrf(
    batches: Vec<(String, Vec<RawHit>)>,
    queries: &[String],
    category: krill_core::SearchCategory,
    near: Option<krill_core::GeoNear>,
    allow_domains: &[String],
    deny_domains: &[String],
    max_results: usize,
) -> Vec<SearchHit> {
    const K: f64 = 60.0;
    let profile = build_query_profile(queries, category);
    let mut map: HashMap<String, SearchHit> = HashMap::new();

    for (provider, hits) in batches {
        for (rank, hit) in hits.into_iter().enumerate() {
            let Some(canonical) = normalize_url(&hit.url) else {
                continue;
            };
            let domain = extract_domain(&canonical);
            if !domain_matches_filter(&domain, allow_domains, deny_domains) {
                continue;
            }

            let rrf_delta = 1.0 / (K + (rank as f64) + 1.0);
            map.entry(canonical.clone())
                .and_modify(|existing| {
                    existing.score += rrf_delta;
                    if !existing.sources.contains(&provider) {
                        existing.sources.push(provider.clone());
                    }
                    if existing.snippet.len() < hit.snippet.len() {
                        existing.snippet = hit.snippet.clone();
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
                })
                .or_insert_with(|| SearchHit {
                    url: hit.url,
                    canonical_url: canonical,
                    domain,
                    title: hit.title,
                    snippet: hit.snippet,
                    sources: vec![provider.clone()],
                    published_at: hit.published_at,
                    score: rrf_delta,
                    entity_match: 0.0,
                    place: hit.place,
                });
        }
    }

    let mut out: Vec<SearchHit> = map.into_values().collect();
    let is_places = matches!(category, krill_core::SearchCategory::Places);

    for hit in &mut out {
        let (em, penalty) = compute_entity_match(hit, &profile, near, is_places);
        hit.entity_match = em;
        // Modulate RRF score strongly by entity_match so verified distinctive matches outrank
        // generic city pages, neighboring hotels, and 1-word homonyms.
        hit.score *= (0.25 + 1.15 * (em as f64)) * penalty;
    }

    // Don't let raw openstreetmap.org node/way pages crowd out real web/Wikipedia sources in top-3
    // when real web/Wikipedia hits with decent entity_match are present. Their structured `place`
    // metadata remains available in the returned list.
    if is_places {
        let has_real_web_hit = out.iter().any(|h| {
            !h.domain.ends_with("openstreetmap.org") && h.entity_match >= 0.55
        });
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
    });
    out.truncate(max_results);
    out
}

/// Applies real recency weighting when `freshness != Any`, so stale posts from
/// providers without native date filters (e.g. Lemmy, OURRS, Wikipedia) cannot
/// outrank genuinely fresh news articles.
fn apply_freshness_ranking(results: &mut [SearchHit], freshness: krill_core::Freshness) {
    let max_age_days = match freshness {
        krill_core::Freshness::Any => return,
        krill_core::Freshness::Day => 2.0,
        krill_core::Freshness::Week => 10.0,
        krill_core::Freshness::Month => 35.0,
    };

    let now = chrono::Utc::now();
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
            krill_core::Freshness::Day | krill_core::Freshness::Week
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

fn fold_basic(s: &str) -> String {
    s.chars()
        .map(|c| match c.to_lowercase().next().unwrap_or(c) {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

struct QueryProfile {
    all_terms: Vec<String>,
    distinctive_terms: Vec<String>,
    generic_type_terms: Vec<String>,
    locality_term: Option<String>,
    wants_lodging: bool,
    query_is_cjk: bool,
}

const GENERIC_PLACE_TOKENS: &[&str] = &[
    "casa", "palacio", "palazzo", "calle", "carrer", "via", "plaza", "piazza", "parque", "parco",
    "park", "monumento", "monument", "memorial", "church", "iglesia", "chiesa", "esglesia",
    "igreja", "parrocchia", "parroquia", "paroquial", "cafe", "caffe", "coffee", "bar", "pub",
    "hotel", "hostal", "hostel", "praia", "playa", "spiaggia", "beach", "mount", "pico", "lago",
    "ponte", "torre", "rocca", "fundacion", "pintor", "santa", "san", "santo", "saint", "old",
    "town", "roastery", "abrigo", "panoramica", "storia", "tutte", "guerre", "baia",
    "atrio", "chafariz", "arvore", "isolada", "cruzamento", "museo", "museum", "villa",
    "monastero", "romana", "medieval", "jardim", "jardin", "garden", "station",
];

fn build_query_profile(queries: &[String], category: krill_core::SearchCategory) -> QueryProfile {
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
    for (qi, q) in queries.iter().enumerate() {
        if q.chars().any(|c| {
            matches!(
                c as u32,
                0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
            )
        }) {
            query_is_cjk = true;
        }
        let stripped = strip_search_operators(q);
        for tok in fold_basic(&stripped).split(|c: char| !c.is_alphanumeric()) {
            let is_non_latin = tok.chars().any(|c| c as u32 > 0x024F);
            let min_len = if is_non_latin { 2 } else { 3 };
            if tok.chars().count() < min_len {
                continue;
            }
            if matches!(
                tok,
                "del" | "las" | "los" | "una" | "uno" | "con" | "por" | "para" | "the" | "and"
                    | "for" | "della" | "delle" | "degli" | "dei" | "espana" | "spain" | "italia"
                    | "italy" | "portugal" | "scotland" | "escocia" | "japan" | "japon" | "united"
                    | "kingdom" | "france" | "francia" | "germany" | "alemania"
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

    let is_places = matches!(category, krill_core::SearchCategory::Places);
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

    let distinctive_terms: Vec<String> = if is_places {
        let filtered: Vec<String> = all_terms
            .iter()
            .filter(|t| {
                locality_term.as_deref() != Some(t.as_str())
                    && !repeated_locality_tokens.contains(t.as_str())
                    && !GENERIC_PLACE_TOKENS.contains(&t.as_str())
            })
            .cloned()
            .collect();
        if filtered.is_empty() {
            // If all non-locality words were generic or repeated (e.g. "Parque de Baena"), use all terms
            all_terms.clone()
        } else {
            filtered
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

    QueryProfile {
        all_terms,
        distinctive_terms,
        generic_type_terms,
        locality_term,
        wants_lodging,
        query_is_cjk,
    }
}

fn is_unwanted_lodging_hit(hit: &SearchHit) -> bool {
    let u = hit.canonical_url.to_ascii_lowercase();
    let t = hit.title.to_lowercase();
    const DOMAINS: &[&str] = &[
        "booking.com", "airbnb.", "kayak.", "hostelworld.", "expedia.", "hotels.com", "agoda.",
        "trivago.", "vrbo.", "ubereats.", "babysits.", "toptata.", "dansommer.", "mediavacation",
        "mediavacanze", "mediavacaciones", "bedroomvillas.", "sunnysteve.", "hotelmar.",
        "hotelcosta.", "ohotel.", "quehoteles.", "secretplaces.", "sunotel.", "theweatheroutlook.",
        "free2move.", "navitime.", "eurostarshotels.", "easyjet.com",
    ];
    const TITLES: &[&str] = &[
        "vacation rental", "alquiler vacaciones", "ferienhaus", "case vacanze", "3-bedroom",
        "2-bedroom", "1-bedroom", "apartamento a ", "apartment near", "weather forecast",
        "canguro en ", "babysitting", "adults friendly", "boutique hotel", "hostal ", "hotel ",
        " suites",
    ];
    DOMAINS.iter().any(|d| u.contains(d)) || TITLES.iter().any(|c| t.contains(c))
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

fn compute_entity_match(
    hit: &SearchHit,
    profile: &QueryProfile,
    near: Option<krill_core::GeoNear>,
    is_places: bool,
) -> (f32, f64) {
    if profile.all_terms.is_empty() {
        return (0.5, 1.0);
    }
    let title_f = fold_basic(&hit.title);
    let body_f = fold_basic(&format!("{} {}", hit.snippet, hit.canonical_url));

    // 1. Distinctive entity terms (75% weight): MUST match for a high entity_match!
    let mut dist_score_sum = 0.0_f32;
    let mut dist_matched_count = 0usize;
    for t in &profile.distinctive_terms {
        if title_f.contains(t.as_str()) {
            dist_score_sum += 1.0;
            dist_matched_count += 1;
        } else if body_f.contains(t.as_str()) {
            dist_score_sum += 0.55;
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

    // Cross-script rescue: e.g. Japanese query ("梅宮神苑") matching English Wikipedia article
    // ("Umenomiya Taisha") verified at <= 150 m from target coordinates.
    let hit_is_latin = !hit.title.chars().any(|c| c as u32 > 0x024F);
    let ultra_close_verified = hit
        .place
        .as_ref()
        .and_then(|p| p.distance_km)
        .is_some_and(|d| d <= 0.15);
    if dist_matched_count == 0 {
        if is_places && profile.query_is_cjk && hit_is_latin && ultra_close_verified {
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
        } else if body_f.contains(t.as_str()) {
            ctx_hits += 0.6;
        }
    }
    let ctx_ratio = (ctx_hits / (profile.all_terms.len() as f32)).clamp(0.0, 1.0);

    let mut score = (0.75 * dist_ratio + 0.25 * ctx_ratio).clamp(0.0, 1.0);
    let mut rank_penalty = 1.0_f64;

    // 3. Locality verification when no coordinates are present on a Places hit
    let has_verified_geo = hit
        .place
        .as_ref()
        .and_then(|p| p.distance_km)
        .is_some();
    if is_places && !has_verified_geo {
        if let Some(ref loc) = profile.locality_term {
            let full_hay = format!("{title_f} {body_f}");
            if !full_hay.contains(loc.as_str()) {
                score *= 0.55;
                rank_penalty *= 0.65;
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

    // 4. Modest geo-proximity bonus (ONLY because dist_matched_count > 0!)
    if let (Some(n), Some(place)) = (near, &hit.place) {
        if let Some(d) = place.distance_km {
            if d <= 0.3 {
                score = (score + 0.12).min(1.0);
            } else if d <= n.clamped_radius_km() {
                score = (score + 0.06).min(1.0);
            }
        }
    }

    // 5. Penalize unwanted lodging/OTA spam and person biographies in Places queries
    if is_places && !profile.wants_lodging && is_unwanted_lodging_hit(hit) {
        score *= 0.25;
        rank_penalty *= 0.15;
    }
    if is_places && is_biography_or_surname_wiki(hit) {
        score *= 0.20;
        rank_penalty *= 0.10;
    }

    (((score * 100.0).round() / 100.0), rank_penalty)
}

/// Checks whether a hit mentions the expected place-type word (or a direct multilingual equivalent,
/// e.g. `cafe` <-> `caffe`/`coffee`/`cafeteria`, `parrocchia` <-> `chiesa`/`church`).
fn place_type_matches(hay: &str, generic_term: &str) -> bool {
    if hay.contains(generic_term) {
        return true;
    }
    const EQUIV_GROUPS: &[&[&str]] = &[
        &["cafe", "caffe", "coffee", "cafeteria", "pastelaria", "roastery"],
        &["church", "iglesia", "chiesa", "esglesia", "igreja", "parrocchia", "parroquia", "paroquial", "kirk", "chapel"],
        &["parque", "parco", "park", "jardim", "jardin", "garden"],
        &["pub", "bar", "inn", "taverna", "taberna", "tasca"],
        &["praia", "playa", "spiaggia", "beach", "baia"],
        &["museo", "museum", "galerie", "galeria"],
        &["monumento", "monument", "memorial"],
        &["palacio", "palazzo", "palace", "casa"],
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
                        place: None,
                    },
                    RawHit {
                        url: "https://example.org/b".into(),
                        title: "Unrelated".into(),
                        snippet: "b".into(),
                        published_at: None,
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
                    place: None,
                }],
            ),
        ];

        let fused = fuse_rrf(
            batches,
            &["Parque Baena".into()],
            krill_core::SearchCategory::Places,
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
        let near = Some(krill_core::GeoNear {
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
                    place: Some(krill_core::PlaceMetadata {
                        distance_km: Some(0.2),
                        ..Default::default()
                    }),
                },
                RawHit {
                    url: "https://cadizturismo.com/casa-palacio-aramburu".into(),
                    title: "Casa Palacio Arámburu Cádiz".into(),
                    snippet: "Histórica casa palacio en Cádiz".into(),
                    published_at: None,
                    place: None,
                },
            ],
        )];

        let fused = fuse_rrf(
            batches,
            &["Casa Palacio Arámburu Cádiz España".into()],
            krill_core::SearchCategory::Places,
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
            category: krill_core::SearchCategory::Places,
            lang: None,
            max_results: 10,
            freshness: krill_core::Freshness::Any,
            allow_domains: vec![],
            deny_domains: vec![],
            providers: vec![],
            exclude_providers: vec![],
            near: None,
            fetch_top: 0,
            follow_place_links: false,
            max_per_domain: None,
            min_entity_match: None,
            require_dated: false,
            output_format: krill_core::OutputFormat::Json,
            verbosity: krill_core::OutputVerbosity::Standard,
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
            place: None,
        }];
        let hints = build_agent_hints(&req, &req.queries, &weak_hits, &[]);
        assert!(hints.iter().any(|h| h.contains("CJK")));
        assert!(hints.iter().any(|h| h.contains("Low entity match")));
        assert!(hints.iter().any(|h| h.contains("near:")));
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
            krill_core::SearchCategory::Places,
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
                place: None,
            },
        ];
        apply_freshness_ranking(&mut hits, krill_core::Freshness::Week);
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
}
