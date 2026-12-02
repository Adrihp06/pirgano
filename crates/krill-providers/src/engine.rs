use crate::circuit::CircuitBreaker;
use crate::providers::gdelt::GdeltProvider;
use crate::providers::github::GitHubProvider;
use crate::providers::hackernews::HackerNewsProvider;
use crate::providers::marginalia::MarginaliaProvider;
use crate::providers::openalex::OpenAlexProvider;
use crate::providers::osm::OsmNominatimProvider;
use crate::providers::ourrs::OurrsProvider;
use crate::providers::rss::RssProvider;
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
            providers.push(Arc::new(OurrsProvider::new(
                client.clone(),
                cfg.providers.ourrs.clone(),
            )));
        }
        if cfg.providers.marginalia.enabled && cfg.providers.marginalia.has_personal_key() {
            providers.push(Arc::new(MarginaliaProvider::new(
                client.clone(),
                cfg.providers.marginalia.clone(),
            )));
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
                    "rss" => "Curated real-time news, science, and AI blog feeds (Euronews, BBC, El Pais, Guardian, Nature, MIT AI, HF Blog)",
                    "gdelt" => "Global real-time news index",
                    "ourrs" => "European Open Web Index (1.4B+ web pages, 1.2B+ entities, 33.6M+ sites via /api/public/v1/search & /places). Native syntax: \"exact phrase\", +required (extra unmatched words are dropped unless prefixed with +), -excluded, title:value, host:domain.tld (unknown fields return 0 hits), singular != plural.",
                    "marginalia" => "Independent non-commercial text web & technical blogs (requires personal free API key)",
                    "wikinews" => "Open multilingual news archive",
                    _ => "Open search provider",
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
            agent_guidance: "AI-first usage: (1) Set `category` explicitly ('places', 'travel', 'tech', 'academic', 'news', 'general'). (2) Pass 2-3 short focused sub-queries in `queries[]` without redundant country suffixes. (3) OURRS Search Guide rules (when `ourrs` is active): wrap multi-word entity names in \"exact phrase\", prefix mandatory keywords with +word (unmatched extra words are silently dropped unless prefixed with +), exclude noise with -word, remember singular != plural, and only use supported `title:` or `host:` field prefixes (unknown fields return 0 results). (4) Chain `web_fetch(query=...)` or `web_map` on discovered official URLs.".to_string(),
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

        let results = fuse_rrf(
            all_batches,
            &req.allow_domains,
            &req.deny_domains,
            req.max_results,
        );

        let agent_hints = build_agent_hints(req, &results, &stats);

        let resp = SearchResponse {
            queries,
            detected_lang: lang,
            results,
            provider_stats: stats,
            agent_hints,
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

        tokio::spawn(async move {
            while let Some(raw_batch) = raw_rx.recv().await {
                let hits = fuse_rrf(
                    vec![(raw_batch.provider.clone(), raw_batch.raw_hits)],
                    &allow,
                    &deny,
                    max_results,
                );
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
        let freshness = req.freshness;
        let category = req.category;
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
                    // for `ourrs`, while stripping them to clean text for OSM/MediaWiki/etc.
                    let effective_query = if provider.name() == "ourrs" {
                        q_str.clone()
                    } else {
                        strip_search_operators(q_str)
                    };
                    let pq = ProviderQuery {
                        query: effective_query,
                        lang: lang_owned.clone(),
                        freshness,
                        category,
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

                        let effective_timeout_ms = if name == "ourrs" {
                            timeout_ms.max(3_500)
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
        hints.push(format!(
            "Unavailable providers on this call: [{}].",
            degraded.join(", ")
        ));
    }
    if results.is_empty() {
        hints.push(
            "No verified hits matched. Retry with shorter entity terms (drop country suffix/filler words), specify `category` ('places'|'travel'|'tech'|'academic'|'news'), or pass `providers: [\"osm\", \"wikipedia\"]` directly."
                .to_string(),
        );
    } else if matches!(req.category, krill_core::SearchCategory::Auto)
        && stats.iter().any(|s| s.provider == "openalex" && s.hits > 0)
        && stats.iter().any(|s| s.provider == "osm")
    {
        hints.push(
            "For local places/businesses, pass `category: \"places\"` or `exclude_providers: [\"openalex\", \"rss\"]` for cleaner results."
                .to_string(),
        );
    }
    hints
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
    hasher.update(format!(
        "|{:?}|{:?}|{}|{}|{:?}|{:?}|{:?}|{:?}",
        req.category,
        req.freshness,
        lang,
        req.max_results,
        req.allow_domains,
        req.deny_domains,
        req.providers,
        req.exclude_providers
    ));
    format!("search:{}", hex::encode(hasher.finalize()))
}

/// Reciprocal Rank Fusion (RRF, k = 60) with canonical URL deduplication.
pub fn fuse_rrf(
    batches: Vec<(String, Vec<RawHit>)>,
    allow_domains: &[String],
    deny_domains: &[String],
    max_results: usize,
) -> Vec<SearchHit> {
    const K: f64 = 60.0;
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
                });
        }
    }

    let mut out: Vec<SearchHit> = map.into_values().collect();
    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.sources.len().cmp(&a.sources.len()))
    });
    out.truncate(max_results);
    out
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
                        title: "A".into(),
                        snippet: "short".into(),
                        published_at: None,
                    },
                    RawHit {
                        url: "https://example.org/b".into(),
                        title: "B".into(),
                        snippet: "b".into(),
                        published_at: None,
                    },
                ],
            ),
            (
                "marginalia".to_string(),
                vec![RawHit {
                    url: "https://example.org/a".into(),
                    title: "A".into(),
                    snippet: "longer informative snippet".into(),
                    published_at: None,
                }],
            ),
        ];

        let fused = fuse_rrf(batches, &[], &[], 10);
        assert_eq!(fused.len(), 2);
        assert_eq!(fused[0].canonical_url, "https://example.org/a");
        assert_eq!(fused[0].sources.len(), 2);
        assert_eq!(fused[0].snippet, "longer informative snippet");
    }
}
