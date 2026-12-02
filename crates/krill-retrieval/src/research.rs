use crate::chunker::{CandidateChunk, chunk_page, snippet_chunk};
use crate::rerank::rerank_and_pack;
use crate::synthesize::{OpenAiSynthesizer, Synthesizer};
use futures::stream::{FuturesUnordered, StreamExt};
use krill_core::{
    FetchFormat, FetchStatus, FetchedPage, KrillConfig, ProviderStat, RerankMode, ResearchRequest,
    ResearchResponse, ResearchTimings, SearchHit, SearchRequest, SkippedUrl, SourceTrust,
};
use krill_fetch::Fetcher;
use krill_providers::SearchEngine;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;
use tracing::warn;

#[derive(Clone)]
pub struct ResearchEngine {
    cfg: Arc<KrillConfig>,
    search: SearchEngine,
    fetcher: Fetcher,
    synthesizer: Option<Arc<dyn Synthesizer>>,
}

impl ResearchEngine {
    pub fn new(cfg: Arc<KrillConfig>, search: SearchEngine, fetcher: Fetcher) -> Self {
        let synthesizer = OpenAiSynthesizer::from_config(&cfg.synthesizer)
            .map(|s| Arc::new(s) as Arc<dyn Synthesizer>);
        Self {
            cfg,
            search,
            fetcher,
            synthesizer,
        }
    }

    pub fn search_engine(&self) -> &SearchEngine {
        &self.search
    }

    pub fn fetcher(&self) -> &Fetcher {
        &self.fetcher
    }

    /// Full AI-first research pipeline with **Speculative Pipelined Fetch**:
    /// Starts fetching top URLs as soon as the fastest search providers return,
    /// without blocking on slower providers!
    pub async fn research(&self, req: &ResearchRequest) -> ResearchResponse {
        let total_start = Instant::now();
        let max_pages = req.max_pages.clamp(1, 15);
        let speculative_cap = (max_pages + 3).min(18);

        let search_req = SearchRequest {
            queries: req.queries.clone(),
            category: req.category,
            lang: req.lang.clone(),
            max_results: speculative_cap * 2,
            freshness: req.freshness,
            allow_domains: req.allow_domains.clone(),
            deny_domains: req.deny_domains.clone(),
            providers: req.providers.clone(),
        };

        let search_start = Instant::now();
        let (mut batch_rx, detected_lang, queries) = self.search.search_streaming(&search_req);

        let mut provider_stats: Vec<ProviderStat> = Vec::new();
        let mut scheduled_urls: HashSet<String> = HashSet::new();
        let mut provider_fetch_counts: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let per_provider_spec_cap = ((max_pages + 1) / 2).max(2);
        let mut fetch_futs = FuturesUnordered::new();
        let mut fetched_pages: Vec<FetchedPage> = Vec::new();
        let mut fallback_hits: Vec<SearchHit> = Vec::new();

        // Pipeline: receive provider batches AND drive fair speculative fetches concurrently
        // (capped per provider so a 0ms cached feed never starves slower high-signal providers!).
        let mut search_done = false;
        let mut search_ms = 0u64;
        let fetch_start = Instant::now();

        while !search_done || !fetch_futs.is_empty() {
            tokio::select! {
                maybe_batch = batch_rx.recv(), if !search_done => {
                    match maybe_batch {
                        Some(batch) => {
                            let pname = batch.provider.clone();
                            provider_stats.push(batch.stat);
                            for hit in batch.hits {
                                let lower_url = hit.canonical_url.to_ascii_lowercase();
                                let looks_binary = lower_url.ends_with(".pdf")
                                    || lower_url.contains("/pdf/")
                                    || lower_url.ends_with(".zip")
                                    || lower_url.ends_with(".tar.gz");
                                let pcount = *provider_fetch_counts.get(&pname).unwrap_or(&0);
                                if !looks_binary
                                    && pcount < per_provider_spec_cap
                                    && scheduled_urls.len() < speculative_cap
                                    && scheduled_urls.insert(hit.canonical_url.clone())
                                {
                                    *provider_fetch_counts.entry(pname.clone()).or_insert(0) += 1;
                                    let fetcher = self.fetcher.clone();
                                    let hit_clone = hit.clone();
                                    fetch_futs.push(async move {
                                        let page = fetcher
                                            .fetch_one(&hit_clone.url, FetchFormat::Markdown, None, false, false)
                                            .await;
                                        (hit_clone, page)
                                    });
                                } else {
                                    fallback_hits.push(hit);
                                }
                            }
                        }
                        None => {
                            search_done = true;
                            search_ms = search_start.elapsed().as_millis() as u64;
                        }
                    }
                }
                Some((hit, page)) = fetch_futs.next(), if !fetch_futs.is_empty() => {
                    if matches!(page.status, FetchStatus::Ok | FetchStatus::Cached | FetchStatus::NotModified)
                        && !page.content.is_empty()
                    {
                        fetched_pages.push(page);
                    } else {
                        // Keep track of skipped URL and preserve search snippet as fallback lead
                        fallback_hits.push(hit);
                        fetched_pages.push(page);
                    }
                }
            }
        }
        let fetch_ms = fetch_start.elapsed().as_millis() as u64;

        // Partition fetched pages into chunks vs skipped_urls
        let rerank_start = Instant::now();
        let mut candidates: Vec<CandidateChunk> = Vec::new();
        let mut skipped_urls: Vec<SkippedUrl> = Vec::new();
        let mut fetched_ok_urls: HashSet<String> = HashSet::new();
        let mut ok_pages = 0usize;

        for page in fetched_pages {
            if matches!(
                page.status,
                FetchStatus::Ok | FetchStatus::Cached | FetchStatus::NotModified
            ) && !page.content.is_empty()
            {
                if ok_pages < speculative_cap {
                    ok_pages += 1;
                    fetched_ok_urls.insert(page.final_url.clone());
                    fetched_ok_urls.insert(page.url.clone());
                    let page_chunks = chunk_page(
                        &page,
                        self.cfg.retrieval.chunk_target_tokens,
                        self.cfg.retrieval.chunk_overlap_tokens,
                    );
                    candidates.extend(page_chunks);
                }
            } else {
                skipped_urls.push(SkippedUrl {
                    url: page.url,
                    status: page.status,
                    reason: page.error,
                });
            }
        }

        // Add snippet fallbacks ONLY for URLs that were not already extracted in full
        let mut seen_fallback = HashSet::new();
        for hit in fallback_hits {
            if !hit.snippet.trim().is_empty()
                && !fetched_ok_urls.contains(&hit.url)
                && !fetched_ok_urls.contains(&hit.canonical_url)
                && seen_fallback.insert(hit.canonical_url)
            {
                candidates.push(snippet_chunk(
                    &hit.url,
                    &hit.domain,
                    &hit.title,
                    &hit.snippet,
                    hit.published_at,
                ));
            }
        }

        let effective_mode = match req.rerank {
            RerankMode::Auto => self.cfg.retrieval.default_rerank,
            other => other,
        };

        let outcome = rerank_and_pack(
            &queries,
            candidates,
            req.freshness,
            effective_mode,
            req.max_tokens.clamp(256, 32_000),
            &self.cfg.retrieval,
        );
        let rerank_ms = rerank_start.elapsed().as_millis() as u64;

        // Optional synthesis (OFF by default — AI-first!)
        let synth_start = Instant::now();
        let answer = if req.include_answer && !outcome.chunks.is_empty() {
            if let Some(synth) = &self.synthesizer {
                match synth.synthesize(&queries, &outcome.chunks).await {
                    Ok(ans) => Some(ans),
                    Err(e) => {
                        warn!("optional synthesizer failed: {e}");
                        None
                    }
                }
            } else {
                None
            }
        } else {
            None
        };
        let synthesize_ms = synth_start.elapsed().as_millis() as u64;
        let total_ms = total_start.elapsed().as_millis() as u64;

        metrics::histogram!("krill_research_total_ms").record(total_ms as f64);

        ResearchResponse {
            queries,
            detected_lang,
            rerank_used: outcome.rerank_used,
            total_tokens: outcome.total_tokens,
            chunks: outcome.chunks,
            answer,
            skipped_urls,
            provider_stats,
            timings_ms: ResearchTimings {
                search_ms,
                fetch_ms,
                rerank_ms,
                synthesize_ms,
                total_ms,
            },
            source_trust: SourceTrust::UntrustedWeb,
        }
    }
}
