use crate::chunker::CandidateChunk;
use chrono::{DateTime, Utc};
use pirgano_core::Freshness;
use std::collections::{HashMap, HashSet};

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "that", "with", "this", "from", "are", "was", "were", "have", "has",
    "not", "but", "what", "which", "about", "into", "your", "can", "will", "los", "las", "una",
    "uno", "unos", "unas", "del", "con", "por", "para", "que", "como", "pero", "mas", "sobre",
    "este", "esta", "estos", "estas", "son", "fue", "hay", "les", "des", "dans", "pour", "avec",
    "der", "die", "das", "und", "mit", "von", "ist",
];

// Useful for phrase identity, but not meaningful evidence on their own.
const FUNCTION_WORDS: &[&str] = &[
    "zu", "den", "dem", "ein", "eine", "of", "is", "to", "in", "at", "by", "or", "on", "as", "an",
    "it", "how", "de", "la", "el", "un", "en", "es", "se", "et", "du", "le", "au", "une", "est",
    "di", "il", "do", "da", "dos", "delle", "com", "che", "nel", "per",
];

/// Break unspaced East Asian text into overlapping pairs. A Japanese
/// location can then match within a sentence without a segmentation model.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut terms = shingle_terms(text);
    terms.retain(|term| !FUNCTION_WORDS.contains(&term.as_str()));
    terms
}

fn shingle_terms(text: &str) -> Vec<String> {
    fn flush(current: &mut String, tokens: &mut Vec<String>) {
        if current.chars().nth(1).is_some() && !STOPWORDS.contains(&current.as_str()) {
            tokens.push(std::mem::take(current));
        }
        current.clear();
    }
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut last = None;
    let mut paired = false;
    for ch in text.chars().chain(std::iter::once(' ')) {
        if matches!(ch as u32, 0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0xac00..=0xd7af | 0x20000..=0x2fa1f)
            && ch.is_alphanumeric()
        {
            flush(&mut cur, &mut tokens);
            if let Some(prev) = last.replace(ch) {
                let term = String::from_iter([prev, ch]);
                if !matches!(
                    term.as_str(),
                    "です" | "ます" | "する" | "した" | "こと" | "につ" | "つい" | "いて"
                ) {
                    tokens.push(term);
                }
                paired = true;
            }
        } else {
            if let Some(single) = last.take()
                && !paired
                && !matches!(single, 'の' | 'を' | 'は' | 'に' | 'が' | 'で' | 'と')
            {
                tokens.push(single.to_string());
            }
            paired = false;
            if ch.is_alphanumeric() {
                cur.push(pirgano_core::tokens::fold_letter(ch));
            } else {
                flush(&mut cur, &mut tokens);
            }
        }
    }
    tokens
}

/// Pure-Rust BM25F (weighted fields: title > heading > domain/url > body)
/// + sliding-window proximity boost + smooth recency decay. Runs in <1ms.
pub fn score_bm25f(
    queries: &[String],
    chunks: &[CandidateChunk],
    freshness: Freshness,
) -> Vec<f64> {
    if chunks.is_empty() {
        return Vec::new();
    }

    let (query_terms, original_count) = {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for q in queries {
            for t in tokenize(q) {
                if seen.insert(t.clone()) {
                    out.push(t);
                }
            }
        }
        let original_count = out.len();
        for alias in queries
            .iter()
            .flat_map(|q| pirgano_providers::technical_aliases(q))
        {
            if seen.insert(alias.to_owned()) {
                out.push(alias.to_owned());
            }
        }
        (out, original_count)
    };

    if original_count == 0 {
        return vec![0.0; chunks.len()];
    }

    let n = chunks.len() as f64;
    let body_tokens: Vec<Vec<String>> = chunks.iter().map(|c| tokenize(&c.body)).collect();
    let title_tokens: Vec<Vec<String>> = chunks.iter().map(|c| tokenize(&c.title)).collect();
    let heading_tokens: Vec<Vec<String>> = chunks
        .iter()
        .map(|c| c.heading.as_deref().map(tokenize).unwrap_or_default())
        .collect();
    let domain_tokens: Vec<Vec<String>> = chunks.iter().map(|c| tokenize(&c.domain)).collect();

    let avg_body_len = (body_tokens.iter().map(Vec::len).sum::<usize>() as f64 / n).max(1.0);
    let avg_title_len = (title_tokens.iter().map(Vec::len).sum::<usize>() as f64 / n).max(1.0);
    let avg_heading_len = (heading_tokens.iter().map(Vec::len).sum::<usize>() as f64 / n).max(1.0);

    // Document frequency across chunks for IDF
    let mut df: HashMap<&str, usize> = HashMap::new();
    for i in 0..chunks.len() {
        let mut doc_terms: HashSet<&str> = HashSet::new();
        for t in &body_tokens[i] {
            doc_terms.insert(t.as_str());
        }
        for t in &title_tokens[i] {
            doc_terms.insert(t.as_str());
        }
        for t in &heading_tokens[i] {
            doc_terms.insert(t.as_str());
        }
        for qt in &query_terms {
            if doc_terms.contains(qt.as_str()) {
                *df.entry(qt.as_str()).or_insert(0) += 1;
            }
        }
    }

    const K1: f64 = 1.2;
    let mut scores = vec![0.0; chunks.len()];
    let now = Utc::now();

    for i in 0..chunks.len() {
        let body_tf = term_freqs(&body_tokens[i]);
        let title_tf = term_freqs(&title_tokens[i]);
        let heading_tf = term_freqs(&heading_tokens[i]);
        let domain_tf = term_freqs(&domain_tokens[i]);

        let blen = body_tokens[i].len() as f64;
        let tlen = title_tokens[i].len() as f64;
        let hlen = heading_tokens[i].len() as f64;

        let mut score = 0.0;
        let mut matched_unique = 0usize;

        for (index, qt) in query_terms.iter().enumerate() {
            // Spanish technical questions often link to English manuals.
            // Aliases can refine ranking only after an original term matched.
            if index == original_count && matched_unique == 0 {
                break;
            }
            let doc_f = *df.get(qt.as_str()).unwrap_or(&0) as f64;
            // BM25+ smoothed IDF (always positive even on small candidate sets)
            let idf = ((n - doc_f + 0.5) / (doc_f + 0.5) + 1.0).ln().max(0.1);

            let f_body = *body_tf.get(qt.as_str()).unwrap_or(&0) as f64;
            let f_title = *title_tf.get(qt.as_str()).unwrap_or(&0) as f64;
            let f_heading = *heading_tf.get(qt.as_str()).unwrap_or(&0) as f64;
            let f_domain = *domain_tf.get(qt.as_str()).unwrap_or(&0) as f64;

            // Weighted pseudo-TF across fields (BM25F)
            let norm_body = f_body / (1.0 - 0.75 + 0.75 * (blen / avg_body_len));
            let norm_title = 3.0 * f_title / (1.0 - 0.5 + 0.5 * (tlen / avg_title_len));
            let norm_heading = 2.2 * f_heading / (1.0 - 0.5 + 0.5 * (hlen / avg_heading_len));
            let norm_domain = 1.4 * f_domain;

            let weighted_tf = norm_body + norm_title + norm_heading + norm_domain;
            if weighted_tf > 0.0 {
                matched_unique += 1;
                score += idf * ((weighted_tf * (K1 + 1.0)) / (weighted_tf + K1));
            }
        }

        // Coverage & proximity boost (rewards chunks matching multiple distinct terms closely)
        if query_terms.len() > 1 && matched_unique > 1 {
            let coverage = matched_unique as f64 / query_terms.len() as f64;
            let prox = proximity_bonus(&body_tokens[i], &query_terms);
            score *= 1.0 + 0.25 * coverage + 0.20 * prox;
        }

        // Recency boost
        score *= recency_multiplier(chunks[i].published_at, now, freshness);

        // Slight penalty for snippet-only fallbacks so full extracted content wins ties
        if chunks[i].is_snippet_fallback {
            score *= 0.85;
        }

        scores[i] = score;
    }

    scores
}

fn term_freqs<'a>(tokens: &'a [String]) -> HashMap<&'a str, usize> {
    let mut map = HashMap::with_capacity(tokens.len());
    for t in tokens {
        *map.entry(t.as_str()).or_insert(0) += 1;
    }
    map
}

/// Returns [0.0, 1.0] measuring how tightly query terms cluster inside the chunk body.
fn proximity_bonus(body: &[String], query_terms: &[String]) -> f64 {
    let qset: HashSet<&str> = query_terms.iter().map(String::as_str).collect();
    let mut positions: Vec<(usize, &str)> = Vec::new();
    for (idx, tok) in body.iter().enumerate() {
        if qset.contains(tok.as_str()) {
            positions.push((idx, tok.as_str()));
        }
    }
    if positions.len() < 2 {
        return 0.0;
    }

    let mut min_span = usize::MAX;
    for w in positions.windows(2) {
        if w[0].1 != w[1].1 {
            let dist = w[1].0.saturating_sub(w[0].0);
            if dist < min_span {
                min_span = dist;
            }
        }
    }
    if min_span == usize::MAX {
        0.0
    } else {
        1.0 / (1.0 + (min_span as f64) * 0.25)
    }
}

fn recency_multiplier(
    published: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    freshness: Freshness,
) -> f64 {
    let Some(dt) = published else {
        return 1.0;
    };
    let age_days = (now - dt).num_hours().max(0) as f64 / 24.0;
    match freshness {
        Freshness::Day => 1.0 + 0.50 * (-age_days / 2.0).exp(),
        Freshness::Week => 1.0 + 0.35 * (-age_days / 7.0).exp(),
        Freshness::Month => 1.0 + 0.25 * (-age_days / 30.0).exp(),
        Freshness::Any => 1.0 + 0.12 * (-age_days / 180.0).exp(),
    }
}

/// 64-bit SimHash over token shingles for fast near-duplicate detection.
pub fn simhash64(text: &str) -> u64 {
    // Keep word adjacency for duplicate detection even when a short word
    // is excluded from BM25 scoring.
    let tokens = shingle_terms(text);
    if tokens.is_empty() {
        return 0;
    }
    let mut weights = [0i32; 64];
    let iter_len = tokens.len();
    for i in 0..iter_len {
        let h = if i + 1 < iter_len {
            fnv1a64_pair(&tokens[i], &tokens[i + 1])
        } else {
            fnv1a64(&tokens[i])
        };
        for bit in 0..64 {
            if (h >> bit) & 1 == 1 {
                weights[bit] += 1;
            } else {
                weights[bit] -= 1;
            }
        }
    }
    let mut fp = 0u64;
    for bit in 0..64 {
        if weights[bit] > 0 {
            fp |= 1u64 << bit;
        }
    }
    fp
}

pub fn simhash_similarity(a: u64, b: u64) -> f64 {
    let dist = (a ^ b).count_ones();
    1.0 - (dist as f64 / 64.0)
}

fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn fnv1a64_pair(a: &str, b: &str) -> u64 {
    let mut h = fnv1a64(a);
    h ^= b' ' as u64;
    h = h.wrapping_mul(0x100000001b3);
    for byte in b.as_bytes() {
        h ^= *byte as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn technical_aliases_improve_passage_selection_only_with_original_overlap() {
        let chunks = [
            "Docker Docker documentation with examples of tests.",
            "Docker network configuration and connection settings.",
            "Network configuration and connection settings for phones.",
        ]
        .map(|text| {
            crate::chunker::snippet_chunk("https://docs.test/", "docs.test", "", text, None)
        });
        let scores = score_bm25f(
            &["configuración de conexión Docker".into()],
            &chunks,
            Freshness::Any,
        );
        assert!(scores[1] > scores[0]);
        assert_eq!(scores[2], 0.);
        let literal = score_bm25f(
            &["\"configuración\" Docker".into()],
            &chunks,
            Freshness::Any,
        );
        assert!(literal[0] > literal[1]);
        let ordinary = score_bm25f(&["conexión de la red".into()], &chunks, Freshness::Any);
        assert_eq!(ordinary, [0., 0., 0.]);
    }

    #[test]
    fn diacritic_folding_matches_spanish_queries() {
        let toks = tokenize("¿Cuál es la economía de España?");
        assert!(toks.contains(&"cual".to_string()));
        assert!(toks.contains(&"economia".to_string()));
        assert!(toks.contains(&"espana".to_string()));
    }

    #[test]
    fn unspaced_text_and_mixed_scripts_keep_their_search_terms() {
        for (text, term) in [
            ("京都市内の庭園", "庭園"),
            ("東京Tower", "tower"),
            ("横浜の天気", "天気"),
            ("서울여행", "서울"),
            ("地图查询", "地图"),
        ] {
            assert!(tokenize(text).iter().any(|t| t == term), "{text}");
        }
        assert_eq!(tokenize("Tromsø São Łódź"), ["tromso", "sao", "lodz"]);
        assert!(tokenize("of the de la et le di il der und do da").is_empty());
    }

    #[test]
    fn simhash_detects_near_duplicates() {
        let a = simhash64(
            "Rust is a fast memory safe systems programming language built for performance and concurrency.",
        );
        let b = simhash64(
            "Rust is a fast memory safe systems programming language built for high performance and concurrency.",
        );
        let c = simhash64(
            "Traditional Mediterranean recipes use olive oil, tomatoes, basil, and fresh garlic.",
        );
        assert!(simhash_similarity(a, b) > 0.85);
        assert!(simhash_similarity(a, c) < 0.70);
    }
}
