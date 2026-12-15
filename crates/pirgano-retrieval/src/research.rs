use crate::chunker::{CandidateChunk, chunk_page, snippet_chunk};
use crate::rerank::rerank_and_pack;
use crate::synthesize::{OpenAiSynthesizer, Synthesizer};
use futures::stream::{FuturesUnordered, StreamExt};
use pirgano_core::tokens::{detect_language, estimate_tokens};
use pirgano_core::url_norm::normalize_url;
use pirgano_core::{
    FetchFormat, FetchRequest, FetchResponse, FetchStatus, FetchedPage, Freshness,
    ImageSearchRequest, ImageSearchResponse, PirganoConfig, ProviderStat, RerankMode,
    ResearchRequest, ResearchResponse, ResearchTimings, SearchHit, SearchRequest, SkippedUrl,
    SourceTrust,
};
use pirgano_fetch::Fetcher;
use pirgano_providers::{ImageSearchEngine, SearchEngine};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;
use tracing::warn;

#[derive(Clone)]
pub struct ResearchEngine {
    cfg: Arc<PirganoConfig>,
    search: SearchEngine,
    images: ImageSearchEngine,
    fetcher: Fetcher,
    synthesizer: Option<Arc<dyn Synthesizer>>,
}

impl ResearchEngine {
    pub fn new(
        cfg: Arc<PirganoConfig>,
        search: SearchEngine,
        images: ImageSearchEngine,
        fetcher: Fetcher,
    ) -> Self {
        let synthesizer = OpenAiSynthesizer::from_config(&cfg.synthesizer)
            .map(|s| Arc::new(s) as Arc<dyn Synthesizer>);
        Self {
            cfg,
            search,
            images,
            fetcher,
            synthesizer,
        }
    }

    pub fn config(&self) -> Arc<PirganoConfig> {
        self.cfg.clone()
    }

    pub fn search_engine(&self) -> &SearchEngine {
        &self.search
    }

    pub fn image_engine(&self) -> &ImageSearchEngine {
        &self.images
    }

    pub async fn search_images(&self, req: &ImageSearchRequest) -> ImageSearchResponse {
        self.images.search(req).await
    }

    pub fn fetcher(&self) -> &Fetcher {
        &self.fetcher
    }

    /// Federated search with optional 1-call Search+Fetch fusion (`req.fetch_top > 0`).
    /// When enabled, fetches up to `fetch_top` (clamped `1..=5`) top non-OSM/non-stub URLs
    /// in parallel (requiring `entity_match >= 0.55` on `Places` queries) and returns clean
    /// Markdown, `images`, and `opening_hours_hints` inside `SearchResponse::fetched_pages`.
    pub async fn search_with_fetch(&self, req: &SearchRequest) -> pirgano_core::SearchResponse {
        let start = Instant::now();
        let mut resp = self.search.search(req).await;
        let cap = req.fetch_top.min(5);
        if cap == 0
            || resp.results.is_empty()
            || self
                .search
                .social_local_only(&req.providers, &req.exclude_providers)
        {
            return resp;
        }

        let is_places = matches!(req.category, pirgano_core::SearchCategory::Places);
        let mut seen: HashSet<String> = HashSet::new();
        let mut urls: Vec<String> = Vec::new();

        for hit in &resp.results {
            if urls.len() >= cap {
                break;
            }
            if is_places && hit.entity_match < 0.55 {
                continue;
            }
            // Prefer verified official website first if attached in `place.website`
            if let Some(web) = hit.place.as_ref().and_then(|p| p.website.as_deref()) {
                if !web.is_empty() && seen.insert(web.to_string()) {
                    urls.push(web.to_string());
                    if urls.len() >= cap {
                        break;
                    }
                }
            }
            // Skip raw openstreetmap.org node/way pages and wikidata.org QID stubs
            if hit.domain.ends_with("openstreetmap.org") || hit.domain.ends_with("wikidata.org") {
                if let Some(wiki) = hit.place.as_ref().and_then(|p| p.wikipedia.as_deref()) {
                    if !wiki.is_empty() && seen.insert(wiki.to_string()) {
                        urls.push(wiki.to_string());
                    }
                }
                continue;
            }
            if seen.insert(hit.canonical_url.clone()) {
                urls.push(hit.canonical_url.clone());
            }
        }

        if !urls.is_empty() {
            let extract_place = is_places && (req.near.is_some() || req.locality.is_some());
            let fetch_req = FetchRequest {
                urls,
                format: FetchFormat::Markdown,
                max_tokens: Some(1_800),
                query: req.queries.first().cloned(),
                rerank: RerankMode::Fast,
                selector: None,
                extract_links: false,
                extract_images: true,
                follow_place_links: req.follow_place_links,
                follow_links: req.follow_links.min(3),
                follow_external_links: req.follow_links > 0,
                js_fallback: true,
                force_refresh: false,
                ignore_robots: false,
                extract_schema: if extract_place {
                    crate::place_data::schemas()
                } else {
                    Vec::new()
                },
            };
            let fetched = self.fetch(&fetch_req).await;
            resp.fetched_pages = fetched.pages;
            if extract_place {
                for page in &mut resp.fetched_pages {
                    crate::place_data::select(&mut page.structured_data, req);
                }
            }
            resp.latency_ms = start.elapsed().as_millis() as u64;
        }

        resp
    }

    /// Fetch one or more URLs; when `req.query` is provided, chunks and reranks each
    /// page with BM25F / model2vec-rs instead of truncating blindly from the top!
    pub async fn fetch(&self, req: &FetchRequest) -> FetchResponse {
        let focus = req
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty());

        let Some(focus_q) = focus else {
            return self.fetcher.fetch_many(req).await;
        };

        let start = Instant::now();
        // Fetch full pages without premature top-truncation
        let mut raw_req = req.clone();
        raw_req.max_tokens = None;
        let mut resp = self.fetcher.fetch_many(&raw_req).await;

        let budget = req.max_tokens.unwrap_or(2_500).clamp(128, 32_000);
        let effective_mode = match req.rerank {
            RerankMode::Auto => self.cfg.retrieval.default_rerank,
            other => other,
        };
        let queries = vec![focus_q.to_string()];

        for page in &mut resp.pages {
            if !matches!(
                page.status,
                FetchStatus::Ok | FetchStatus::Cached | FetchStatus::NotModified
            ) || page.content.is_empty()
                || page.token_count <= budget
            {
                continue;
            }
            let candidates = chunk_page(
                page,
                self.cfg.retrieval.chunk_target_tokens,
                self.cfg.retrieval.chunk_overlap_tokens,
            );
            if candidates.is_empty() {
                continue;
            }
            // Allow all chunks from this single explicit page to compete fairly
            let mut single_cfg = self.cfg.retrieval.clone();
            single_cfg.max_chunks_per_domain = 64;
            let outcome = rerank_and_pack(
                &queries,
                candidates,
                Freshness::Any,
                effective_mode,
                budget,
                &single_cfg,
            );
            if !outcome.chunks.is_empty() {
                page.content = outcome
                    .chunks
                    .into_iter()
                    .map(|c| c.content)
                    .collect::<Vec<_>>()
                    .join("\n\n---\n\n");
                page.token_count = estimate_tokens(&page.content);
            }
        }

        resp.latency_ms = start.elapsed().as_millis() as u64;
        resp
    }

    /// Full AI-first research pipeline with:
    /// - Automatic direct fetch for any URLs embedded in `req.queries`
    /// - Speculative Pipelined Fetch across federated search providers
    pub async fn research(&self, req: &ResearchRequest) -> ResearchResponse {
        let total_start = Instant::now();
        let max_pages = req.max_pages.clamp(1, 15);
        let speculative_cap = (max_pages + 3).min(18);

        let local_only = self
            .search
            .social_local_only(&req.providers, &req.exclude_providers);
        let parsed_input = if local_only {
            // Search terms and URLs both stay in SQLite, including URL-only queries.
            ParsedResearchInput {
                search_queries: req.queries.clone(),
                ..Default::default()
            }
        } else {
            split_urls_and_queries(&req.queries)
        };
        let mut provider_stats: Vec<ProviderStat> = Vec::new();
        let mut scheduled_urls: HashSet<String> = HashSet::new();
        let mut provider_fetch_counts: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let per_provider_spec_cap = ((max_pages + 1) / 2).max(2);
        let mut fetch_futs = FuturesUnordered::new();
        let mut fetched_pages: Vec<FetchedPage> = Vec::new();
        let mut fallback_hits: Vec<SearchHit> = Vec::new();

        // Schedule direct fetches for any explicit URLs passed inside queries!
        for raw_url in &parsed_input.explicit_urls {
            let canonical = normalize_url(raw_url).unwrap_or_else(|| raw_url.clone());
            if scheduled_urls.insert(canonical.clone()) {
                let fetcher = self.fetcher.clone();
                let u = raw_url.clone();
                let dummy_hit = SearchHit {
                    url: u.clone(),
                    canonical_url: canonical,
                    domain: pirgano_core::url_norm::extract_domain(&u),
                    title: u.clone(),
                    snippet: String::new(),
                    sources: vec!["direct_url".to_string()],
                    published_at: None,
                    score: 1.0,
                    entity_match: 1.0,
                    social: None,
                    place: None,
                };
                fetch_futs.push(fetch_hit(fetcher, dummy_hit));
            }
        }

        let search_start = Instant::now();
        let fetch_start = Instant::now();
        let detected_lang;
        let rerank_queries: Vec<String>;
        let mut search_ms = 0u64;

        // Run federated search only when there are pure search queries (or no explicit URLs)
        if !parsed_input.search_queries.is_empty() {
            let search_req = SearchRequest {
                time_budget_ms: None,
                queries: parsed_input.search_queries.clone(),
                category: req.category,
                lang: req.lang.clone(),
                max_results: speculative_cap * 2,
                freshness: req.freshness,
                allow_domains: req.allow_domains.clone(),
                deny_domains: req.deny_domains.clone(),
                providers: req.providers.clone(),
                exclude_providers: req.exclude_providers.clone(),
                near: req.near,
                locality: None,
                place_type: None,
                batch: false,
                fetch_top: 0,
                follow_place_links: false,
                follow_links: 0,
                max_per_domain: req.max_per_domain,
                min_entity_match: req.min_entity_match,
                require_dated: req.require_dated,
                output_format: pirgano_core::OutputFormat::Json,
                verbosity: pirgano_core::OutputVerbosity::Standard,
            };

            let (mut batch_rx, lang, q_norm) = self.search.search_streaming(&search_req);
            detected_lang = lang;
            rerank_queries = if parsed_input.focus_queries.is_empty() {
                q_norm
            } else {
                parsed_input.focus_queries.clone()
            };

            let mut search_done = false;
            while !search_done || !fetch_futs.is_empty() {
                tokio::select! {
                    maybe_batch = batch_rx.recv(), if !search_done => {
                        match maybe_batch {
                            Some(batch) => {
                                let pname = batch.provider.clone();
                                provider_stats.push(batch.stat);
                                for hit in batch.hits {
                                    if pname == "social_local" {
                                        fallback_hits.push(hit);
                                        continue;
                                    }
                                    let lower_url = hit.canonical_url.to_ascii_lowercase();
                                    let looks_heavy_archive = lower_url.ends_with(".zip")
                                        || lower_url.ends_with(".tar.gz");
                                    let non_arxiv_pdf = (lower_url.ends_with(".pdf")
                                        || lower_url.contains("/pdf/"))
                                        && !lower_url.contains("arxiv.org");
                                    let pcount = *provider_fetch_counts.get(&pname).unwrap_or(&0);
                                    if !looks_heavy_archive
                                        && !non_arxiv_pdf
                                        && pcount < per_provider_spec_cap
                                        && scheduled_urls.len() < speculative_cap
                                        && scheduled_urls.insert(hit.canonical_url.clone())
                                    {
                                        *provider_fetch_counts.entry(pname.clone()).or_insert(0) += 1;
                                        let fetcher = self.fetcher.clone();
                                        let hit_clone = hit.clone();
                                        fetch_futs.push(fetch_hit(fetcher, hit_clone));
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
                            fallback_hits.push(hit);
                            fetched_pages.push(page);
                        }
                    }
                }
            }
        } else {
            // Direct-URL mode: user passed explicit URL(s) + optional focus question
            rerank_queries = parsed_input.focus_queries.clone();
            detected_lang = req.lang.clone().unwrap_or_else(|| {
                if rerank_queries.is_empty() {
                    "en".to_string()
                } else {
                    detect_language(&rerank_queries.join(" "))
                }
            });
            while let Some((hit, page)) = fetch_futs.next().await {
                if matches!(
                    page.status,
                    FetchStatus::Ok | FetchStatus::Cached | FetchStatus::NotModified
                ) && !page.content.is_empty()
                {
                    fetched_pages.push(page);
                } else {
                    fallback_hits.push(hit);
                    fetched_pages.push(page);
                }
            }
        }
        let queries = rerank_queries;

        // 1-hop query-guided hyperlink expansion: runs when `req.follow_links > 0` OR automatically
        // rescues thin Wikipedia/Commons stubs (< 180 tokens) that link directly to heritage registers,
        // official websites, Commons File pages, or richer sibling-language Wikipedia articles.
        let has_thin_wiki_stub = fetched_pages.iter().any(|p| {
            matches!(
                p.status,
                FetchStatus::Ok | FetchStatus::Cached | FetchStatus::NotModified
            ) && p.token_count < 180
                && !p.links.is_empty()
                && (p.domain.ends_with("wikipedia.org") || p.domain.ends_with("wikimedia.org"))
        });
        let hop_cap = if req.follow_links > 0 {
            req.follow_links.min(3)
        } else if has_thin_wiki_stub {
            2
        } else {
            0
        };
        if hop_cap > 0 {
            let focus_q = queries.join(" ");
            let mut hop_urls: Vec<String> = Vec::new();
            for page in &fetched_pages {
                if !matches!(
                    page.status,
                    FetchStatus::Ok | FetchStatus::Cached | FetchStatus::NotModified
                ) || page.links.is_empty()
                {
                    continue;
                }
                let is_wiki = page.domain.ends_with("wikipedia.org")
                    || page.domain.ends_with("wikimedia.org")
                    || page.domain.ends_with("wikivoyage.org");
                if req.follow_links == 0 && !(is_wiki && page.token_count < 180) {
                    continue;
                }
                let ranked = pirgano_fetch::extract::rank_outgoing_links(
                    &page.links,
                    &page.final_url,
                    (!focus_q.is_empty()).then_some(focus_q.as_str()),
                    true,
                    hop_cap,
                );
                for u in ranked {
                    let canon = normalize_url(&u).unwrap_or_else(|| u.clone());
                    if scheduled_urls.insert(canon) {
                        hop_urls.push(u);
                        if hop_urls.len() >= hop_cap {
                            break;
                        }
                    }
                }
                if hop_urls.len() >= hop_cap {
                    break;
                }
            }
            if !hop_urls.is_empty() {
                let mut hop_futs = FuturesUnordered::new();
                for u in hop_urls {
                    let fetcher = self.fetcher.clone();
                    hop_futs.push(async move {
                        fetcher
                            .fetch_one(&u, FetchFormat::Markdown, None, false, false)
                            .await
                    });
                }
                while let Some(hop_page) = hop_futs.next().await {
                    if matches!(
                        hop_page.status,
                        FetchStatus::Ok | FetchStatus::Cached | FetchStatus::NotModified
                    ) && !hop_page.content.is_empty()
                    {
                        fetched_pages.push(hop_page);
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
            _ if local_only => RerankMode::Fast,
            RerankMode::Auto => self.cfg.retrieval.default_rerank,
            other => other,
        };

        // If user passed explicit URLs only, allow more chunks from those domains
        let mut r_cfg = self.cfg.retrieval.clone();
        if let Some(cap) = req.max_per_domain.filter(|&c| c > 0) {
            r_cfg.max_chunks_per_domain = cap;
        }
        if !parsed_input.explicit_urls.is_empty() && parsed_input.search_queries.is_empty() {
            r_cfg.max_chunks_per_domain = 64;
        }

        let outcome = rerank_and_pack(
            &queries,
            candidates,
            req.freshness,
            effective_mode,
            req.max_tokens.clamp(256, 32_000),
            &r_cfg,
        );
        let rerank_ms = rerank_start.elapsed().as_millis() as u64;

        // Optional synthesis (OFF by default — AI-first!)
        let synth_start = Instant::now();
        let answer = if !local_only && req.include_answer && !outcome.chunks.is_empty() {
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

        metrics::histogram!("pirgano_research_total_ms").record(total_ms as f64);

        let formatted = pirgano_core::format_research_chunks(&outcome.chunks, req.output_format);
        if req.verbosity == pirgano_core::OutputVerbosity::Minimal {
            provider_stats.clear();
            skipped_urls.clear();
        }

        ResearchResponse {
            queries,
            detected_lang,
            rerank_used: outcome.rerank_used,
            total_tokens: outcome.total_tokens,
            chunks: outcome.chunks,
            answer,
            skipped_urls,
            provider_stats,
            formatted,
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

async fn fetch_hit(fetcher: Fetcher, hit: SearchHit) -> (SearchHit, FetchedPage) {
    let page = fetcher
        .fetch_one(&hit.url, FetchFormat::Markdown, None, true, false)
        .await;
    (hit, page)
}

#[derive(Debug, Default)]
struct ParsedResearchInput {
    explicit_urls: Vec<String>,
    /// Pure search queries (items that did not contain an embedded URL).
    search_queries: Vec<String>,
    /// Text used to rerank chunks (includes focus questions paired with URLs).
    focus_queries: Vec<String>,
}

fn split_urls_and_queries(raw_queries: &[String]) -> ParsedResearchInput {
    let mut out = ParsedResearchInput::default();
    for item in raw_queries {
        let mut item_urls = Vec::new();
        let mut text_parts = Vec::new();

        for tok in item.split_whitespace() {
            let trimmed = tok.trim_matches(|c: char| {
                matches!(
                    c,
                    ',' | ';' | ')' | ']' | '>' | '"' | '\'' | '(' | '[' | '<'
                )
            });
            if (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
                && normalize_url(trimmed).is_some()
            {
                item_urls.push(trimmed.to_string());
            } else {
                text_parts.push(tok);
            }
        }

        let remaining_text = text_parts.join(" ").trim().to_string();
        if item_urls.is_empty() {
            if !remaining_text.is_empty() {
                out.search_queries.push(remaining_text.clone());
                out.focus_queries.push(remaining_text);
            }
        } else {
            out.explicit_urls.extend(item_urls);
            if !remaining_text.is_empty() {
                out.focus_queries.push(remaining_text);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_embedded_urls_and_focus_question() {
        let parsed = split_urls_and_queries(&[
            "https://docs.rs/rmcp/latest/rmcp/ cómo configurar Streamable HTTP".into(),
        ]);
        assert_eq!(
            parsed.explicit_urls,
            vec!["https://docs.rs/rmcp/latest/rmcp/"]
        );
        assert!(parsed.search_queries.is_empty());
        assert_eq!(
            parsed.focus_queries,
            vec!["cómo configurar Streamable HTTP"]
        );
    }

    #[test]
    fn mixes_explicit_url_and_separate_search_query() {
        let parsed =
            split_urls_and_queries(&["https://example.org/spec".into(), "open web index".into()]);
        assert_eq!(parsed.explicit_urls, vec!["https://example.org/spec"]);
        assert_eq!(parsed.search_queries, vec!["open web index"]);
        assert_eq!(parsed.focus_queries, vec!["open web index"]);
    }
}
