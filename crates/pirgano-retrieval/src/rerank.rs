use crate::chunker::CandidateChunk;
use crate::lexical::{score_bm25f, simhash_similarity, simhash64};
use crate::semantic::{try_neural_cross_encoder, try_static_embed, vector_cosine};
use pirgano_core::config::RetrievalConfig;
use pirgano_core::tokens::{estimate_tokens, truncate_to_tokens};
use pirgano_core::{ContextChunk, Freshness, RerankMode, ResearchSource};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

pub struct RerankOutcome {
    pub chunks: Vec<ContextChunk>,
    pub total_tokens: usize,
    pub rerank_used: String,
}

/// 3-Stage SOTA Reranking Cascade + MMR Diversity + Exact `max_tokens` Packing:
/// - Stage A: BM25F + proximity + recency (<5ms, 0 MB models)
/// - Stage B (`balanced`/`auto` w/ `static-embed`): RRF(BM25F, model2vec-rs) + semantic MMR
/// - Stage C (`precision` w/ `neural`): Cross-Encoder mmBERT/ModernBERT INT8 on top-20
pub fn rerank_and_pack(
    queries: &[String],
    candidates: Vec<CandidateChunk>,
    freshness: Freshness,
    mode: RerankMode,
    max_tokens: usize,
    cfg: &RetrievalConfig,
) -> RerankOutcome {
    if candidates.is_empty() {
        return RerankOutcome {
            chunks: Vec::new(),
            total_tokens: 0,
            rerank_used: "none (no candidates)".to_string(),
        };
    }

    // Stage A: Pure Rust BM25F + proximity + recency
    let bm25_scores = score_bm25f(queries, &candidates, freshness);
    let mut final_scores = normalize_min_max(&bm25_scores);
    let mut rerank_used = "fast (bm25f+proximity+mmr)".to_string();

    let combined_query = queries.join(" ");
    let mut chunk_vectors: Option<Vec<Vec<f32>>> = None;
    let mut semantic_sims: Option<Vec<f64>> = None;

    // Stage B: Static multilingual embeddings (model2vec-rs)
    let want_static = matches!(
        mode,
        RerankMode::Balanced | RerankMode::Precision | RerankMode::Auto
    );
    if want_static && cfg!(feature = "static-embed") && !cfg.static_embed_model.is_empty() {
        let passages: Vec<String> = candidates
            .iter()
            .map(|c| c.contextual_content.clone())
            .collect();
        if let Some(sem) = try_static_embed(&cfg.static_embed_model, &combined_query, &passages) {
            final_scores = fuse_ranks_rrf(&bm25_scores, &sem.query_similarities);
            semantic_sims = Some(sem.query_similarities);
            chunk_vectors = Some(sem.chunk_vectors);
            rerank_used = "balanced (bm25f+model2vec+mmr)".to_string();
        }
    }

    // Stage C: Neural INT8 Cross-Encoder on top-20 candidates
    let want_neural = matches!(mode, RerankMode::Precision | RerankMode::Auto)
        && cfg!(feature = "neural")
        && !cfg.neural_rerank_model.is_empty();
    let mut neural_used = false;
    let mut neural_matches = vec![false; candidates.len()];
    if want_neural {
        let mut top_idx: Vec<usize> = (0..candidates.len()).collect();
        top_idx.sort_by(|&a, &b| {
            final_scores[b]
                .partial_cmp(&final_scores[a])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        top_idx.truncate(20);

        let top_passages: Vec<String> = top_idx
            .iter()
            .map(|&i| candidates[i].contextual_content.clone())
            .collect();

        if let Ok(Some(neural_scores)) =
            try_neural_cross_encoder(&cfg.neural_rerank_model, &combined_query, &top_passages)
        {
            for (&idx, &ns) in top_idx.iter().zip(neural_scores.iter()) {
                // Blend cross-encoder logit probability (80%) with Stage A/B prior (20%)
                final_scores[idx] = 0.80 * ns + 0.20 * final_scores[idx];
                neural_matches[idx] = ns >= 0.5;
            }
            neural_used = true;
            rerank_used = "precision (bm25f+neural+mmr)".to_string();
        }
    }

    if (mode == RerankMode::Precision && !neural_used)
        || (mode == RerankMode::Balanced && semantic_sims.is_none())
    {
        let reason = match mode {
            RerankMode::Precision if !cfg!(feature = "neural") => "neural feature disabled",
            RerankMode::Precision if cfg.neural_rerank_model.is_empty() => {
                "cross-encoder not configured"
            }
            RerankMode::Precision => "local cross-encoder or runtime unavailable",
            _ if !cfg!(feature = "static-embed") => "static-embed feature disabled",
            _ if cfg.static_embed_model.is_empty() => "embeddings not configured",
            _ => "no usable local embeddings",
        };
        rerank_used.push_str(&format!(" [fallback: {reason}]"));
    }

    // Precompute SimHashes for fast lexical diversity fallback
    let simhashes: Vec<u64> = candidates.iter().map(|c| simhash64(&c.body)).collect();

    // Relevance floor: drop off-topic chunks with zero lexical match AND weak semantic similarity
    let unfocused = queries.iter().all(|q| q.trim().is_empty());
    let mut remaining: Vec<usize> = (0..candidates.len())
        .filter(|&idx| {
            let lex_ok = bm25_scores[idx] > 0.05;
            let sem_ok = semantic_sims
                .as_ref()
                .map(|s| s[idx] >= 0.30)
                .unwrap_or(false);
            unfocused || lex_ok || sem_ok || neural_matches[idx]
        })
        .collect();
    if remaining.is_empty() {
        rerank_used.push_str(" [no relevant chunks]");
    }

    // MMR Selection + Domain Cap + Exact `max_tokens` Budget Packing
    let lambda = cfg.mmr_lambda.clamp(0.3, 0.98);
    let max_per_domain = cfg.max_chunks_per_domain.max(1);
    let mut selected_indices: Vec<usize> = Vec::new();
    let mut domain_counts: HashMap<&str, usize> = HashMap::new();
    let mut used_tokens = 0usize;

    while !remaining.is_empty() && used_tokens < max_tokens {
        let mut best_pos: Option<usize> = None;
        let mut best_mmr = f64::NEG_INFINITY;

        for (pos, &idx) in remaining.iter().enumerate() {
            let cand = &candidates[idx];
            if used_tokens + cand.token_count > max_tokens && !selected_indices.is_empty() {
                continue;
            }
            let d_count = *domain_counts.get(cand.domain.as_str()).unwrap_or(&0);
            if d_count >= max_per_domain {
                continue;
            }

            let rel = final_scores[idx];
            let max_sim = selected_indices
                .iter()
                .map(|&s_idx| {
                    if let Some(vecs) = &chunk_vectors {
                        vector_cosine(&vecs[idx], &vecs[s_idx]).max(0.0)
                    } else {
                        simhash_similarity(simhashes[idx], simhashes[s_idx])
                    }
                })
                .fold(0.0f64, f64::max);

            // Hard near-duplicate rejection
            if max_sim > 0.92 {
                continue;
            }

            let mmr = lambda * rel - (1.0 - lambda) * max_sim;
            if mmr > best_mmr {
                best_mmr = mmr;
                best_pos = Some(pos);
            }
        }

        let Some(pos) = best_pos else {
            break;
        };
        let idx = remaining.swap_remove(pos);
        let cand = &candidates[idx];
        *domain_counts.entry(cand.domain.as_str()).or_insert(0) += 1;
        used_tokens += cand.token_count;
        selected_indices.push(idx);
    }

    // Build final ContextChunks sorted by score (deterministic, prompt-cache friendly)
    selected_indices.sort_by(|&a, &b| {
        final_scores[b]
            .partial_cmp(&final_scores[a])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| candidates[a].url.cmp(&candidates[b].url))
    });

    let chunks: Vec<ContextChunk> = selected_indices
        .into_iter()
        .enumerate()
        .filter_map(|(i, idx)| {
            let c = &candidates[idx];
            // Even the first candidate must fit. When the breadcrumb alone
            // would consume the budget, return source text instead of metadata.
            let truncated = c.token_count > max_tokens;
            let content = if truncated {
                let mut cut = truncate_to_tokens(&c.contextual_content, max_tokens);
                let breadcrumb = c.contextual_content.strip_suffix(&c.body).unwrap_or("");
                if cut.trim().len() <= breadcrumb.trim().len() {
                    cut = truncate_to_tokens(&c.body, max_tokens);
                    if cut.is_empty() && max_tokens >= 2 {
                        cut = c
                            .body
                            .split_whitespace()
                            .next()?
                            .chars()
                            .take(max_tokens.saturating_mul(4))
                            .collect();
                    }
                }
                cut
            } else {
                c.contextual_content.clone()
            };
            if content.is_empty() {
                return None;
            }
            Some(ContextChunk {
                citation_id: i + 1,
                url: c.url.clone(),
                source_kind: if c.is_snippet_fallback {
                    ResearchSource::SearchSnippet
                } else {
                    ResearchSource::Page
                },
                content_sha256: format!("{:x}", Sha256::digest(content.as_bytes())),
                providers: c.providers.clone(),
                truncated,
                domain: c.domain.clone(),
                title: c.title.clone(),
                heading: c.heading.clone(),
                published_at: c.published_at,
                token_count: estimate_tokens(&content),
                content,
                score: (final_scores[idx] * 10_000.0).round() / 10_000.0,
            })
        })
        .collect();

    let total_tokens = chunks.iter().map(|c| c.token_count).sum();

    RerankOutcome {
        chunks,
        total_tokens,
        rerank_used,
    }
}

fn normalize_min_max(scores: &[f64]) -> Vec<f64> {
    let max = scores.iter().copied().fold(0.0f64, f64::max);
    if max <= 0.0 {
        return vec![0.0; scores.len()];
    }
    scores.iter().map(|&s| (s / max).clamp(0.0, 1.0)).collect()
}

fn fuse_ranks_rrf(scores_a: &[f64], scores_b: &[f64]) -> Vec<f64> {
    const K: f64 = 60.0;
    let n = scores_a.len();
    let ranks_a = to_ranks(scores_a);
    let ranks_b = to_ranks(scores_b);
    let raw: Vec<f64> = (0..n)
        .map(|i| 1.0 / (K + ranks_a[i] as f64) + 1.0 / (K + ranks_b[i] as f64))
        .collect();
    normalize_min_max(&raw)
}

fn to_ranks(scores: &[f64]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| {
        scores[b]
            .partial_cmp(&scores[a])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut ranks = vec![0usize; scores.len()];
    for (rank, idx) in order.into_iter().enumerate() {
        ranks[idx] = rank + 1;
    }
    ranks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(url: &str, domain: &str, title: &str, body: &str) -> CandidateChunk {
        CandidateChunk {
            url: url.into(),
            domain: domain.into(),
            title: title.into(),
            heading: None,
            published_at: None,
            body: body.into(),
            contextual_content: format!("[Source: {domain} | Title: {title}]\n{body}"),
            token_count: 50,
            is_snippet_fallback: false,
            providers: Vec::new(),
        }
    }

    #[test]
    fn no_match_does_not_turn_into_citations_but_url_only_reads_still_work() {
        let chunks = vec![mk(
            "https://a.org/",
            "a.org",
            "Planets",
            "The moons of Saturn.",
        )];
        let run = |queries: &[String]| {
            rerank_and_pack(
                queries,
                chunks.clone(),
                Freshness::Any,
                RerankMode::Fast,
                100,
                &RetrievalConfig::default(),
            )
        };
        assert!(run(&["gardening flowerbeds".into()]).chunks.is_empty());
        for s in [
            "of the",
            "de la",
            "de l’air",
            "wie ist das wetter",
            "do rio",
            "flowers of spring",
        ] {
            assert!(run(&[s.into()]).chunks.is_empty(), "{s}");
        }
        let url_only = run(&[]);
        assert_eq!(url_only.chunks.len(), 1);
        assert_eq!(url_only.chunks[0].source_kind, ResearchSource::Page);
    }

    #[test]
    fn a_snippet_is_identified_and_hashed_after_packing() {
        let mut snippet = crate::chunker::snippet_chunk(
            "https://a.org/example",
            "a.org",
            "Rust",
            &"Rust 東京 ✨ ".repeat(120),
            None,
        );
        snippet.providers.push("mwmbl".into());
        for limit in [0, 1, 2, 12, 100, 1000] {
            let result = rerank_and_pack(
                &["rust".into()],
                vec![snippet.clone()],
                Freshness::Any,
                RerankMode::Fast,
                limit,
                &RetrievalConfig::default(),
            );
            assert!(result.total_tokens <= limit);
            if limit < 2 {
                assert!(result.chunks.is_empty());
                continue;
            }
            let c = &result.chunks[0];
            assert_eq!(c.source_kind, ResearchSource::SearchSnippet);
            assert_eq!(
                c.content_sha256,
                format!("{:x}", Sha256::digest(c.content.as_bytes()))
            );
            assert_eq!(c.providers, ["mwmbl"]);
            assert_eq!(c.truncated, snippet.token_count > limit);
            assert!(c.content.contains("Rust"));
            assert_eq!(result.total_tokens, estimate_tokens(&c.content));
        }
    }

    #[test]
    fn mmr_deduplicates_and_respects_token_budget() {
        let cfg = RetrievalConfig::default();
        let cands = vec![
            mk(
                "https://a.com/1",
                "a.com",
                "Rust Search",
                "Rust enables fast memory safe web search engines and rerankers.",
            ),
            mk(
                "https://b.com/1",
                "b.com",
                "Rust Search Copy",
                "Rust enables fast memory safe web search engines and rerankers.",
            ),
            mk(
                "https://c.com/1",
                "c.com",
                "Rust Benchmarks",
                "Benchmarks show Rust HTTP clients achieve low tail latency under high concurrency.",
            ),
        ];
        let out = rerank_and_pack(
            &["rust web search benchmarks".into()],
            cands,
            Freshness::Any,
            RerankMode::Fast,
            120,
            &cfg,
        );
        assert_eq!(out.chunks.len(), 2);
        assert!(out.total_tokens <= 120);
        // Should pick diverse domains instead of the near-duplicate copy
        let domains: Vec<&str> = out.chunks.iter().map(|c| c.domain.as_str()).collect();
        assert!(domains.contains(&"c.com"));
    }
}
