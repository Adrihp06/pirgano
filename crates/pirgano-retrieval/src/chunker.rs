use chrono::{DateTime, Utc};
use pirgano_core::FetchedPage;
use pirgano_core::tokens::estimate_tokens;

#[derive(Debug, Clone)]
pub struct CandidateChunk {
    pub url: String,
    pub domain: String,
    pub title: String,
    pub heading: Option<String>,
    pub published_at: Option<DateTime<Utc>>,
    /// Raw chunk text (without breadcrumb) for clean scoring.
    pub body: String,
    /// Zero-LLM Structural Contextual Retrieval breadcrumb + body.
    pub contextual_content: String,
    pub token_count: usize,
    pub is_snippet_fallback: bool,
    pub providers: Vec<String>,
}

/// Markdown-aware chunker that preserves heading hierarchy (H1 > H2 > H3),
/// keeps fenced code blocks intact, and prepends a deterministic structural
/// context breadcrumb (Anthropic Contextual Retrieval pattern at 0 LLM cost).
pub fn chunk_page(
    page: &FetchedPage,
    target_tokens: usize,
    overlap_tokens: usize,
) -> Vec<CandidateChunk> {
    if page.content_sources.is_empty() {
        return chunk_section(
            page,
            &page.final_url,
            &page.content,
            target_tokens,
            overlap_tokens,
        );
    }
    // Never infer boundaries from Markdown headings, which may have been
    // written by the publisher. Use only spans recorded by the transport.
    let mut chunks = Vec::new();
    for span in &page.content_sources {
        if let Some(content) = page.content.get(span.start_byte..span.end_byte) {
            chunks.extend(chunk_section(
                page,
                &span.url,
                content,
                target_tokens,
                overlap_tokens,
            ));
        }
    }
    chunks
}

fn chunk_section(
    page: &FetchedPage,
    url: &str,
    content: &str,
    target_tokens: usize,
    overlap_tokens: usize,
) -> Vec<CandidateChunk> {
    let root = url == page.final_url;
    let domain = if root {
        page.domain.clone()
    } else {
        pirgano_core::url_norm::extract_domain(url)
    };
    let title = if root {
        page.title
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| domain.clone())
    } else {
        url.to_owned()
    };
    let published_at = if root { page.published_at } else { None };
    let target = target_tokens.max(80);
    let overlap = overlap_tokens.min(target / 2);

    let blocks = split_markdown_blocks(content);
    let mut chunks = Vec::new();
    let mut h1: Option<String> = None;
    let mut h2: Option<String> = None;
    let mut h3: Option<String> = None;

    let mut cur_parts: Vec<String> = Vec::new();
    let mut cur_tokens: usize = 0;

    let flush = |parts: &mut Vec<String>,
                 tokens: &mut usize,
                 heading: Option<String>,
                 out: &mut Vec<CandidateChunk>| {
        if parts.is_empty() {
            return;
        }
        let body = parts.join("\n\n").trim().to_string();
        if body.len() < 40 {
            parts.clear();
            *tokens = 0;
            return;
        }
        let breadcrumb = build_breadcrumb(&domain, &title, published_at, heading.as_deref());
        let contextual_content = format!("{breadcrumb}\n{body}");
        let tok = estimate_tokens(&contextual_content);
        out.push(CandidateChunk {
            url: url.to_owned(),
            domain: domain.clone(),
            title: title.clone(),
            heading,
            published_at,
            body,
            contextual_content,
            token_count: tok,
            is_snippet_fallback: false,
            providers: Vec::new(),
        });

        // Keep tail overlap
        if overlap > 0 {
            let mut kept = Vec::new();
            let mut kept_toks = 0;
            for p in parts.iter().rev() {
                let pt = estimate_tokens(p);
                if kept_toks + pt <= overlap {
                    kept.push(p.clone());
                    kept_toks += pt;
                } else {
                    break;
                }
            }
            kept.reverse();
            *parts = kept;
            *tokens = kept_toks;
        } else {
            parts.clear();
            *tokens = 0;
        }
    };

    for block in blocks {
        if let Some((level, text)) = parse_heading(&block) {
            let prev_heading = current_heading(&h1, &h2, &h3);
            if cur_tokens >= target / 3 {
                flush(&mut cur_parts, &mut cur_tokens, prev_heading, &mut chunks);
            }
            match level {
                1 => {
                    h1 = Some(text);
                    h2 = None;
                    h3 = None;
                }
                2 => {
                    h2 = Some(text);
                    h3 = None;
                }
                _ => {
                    h3 = Some(text);
                }
            }
            continue;
        }

        let b_tok = estimate_tokens(&block);
        if cur_tokens + b_tok > target && !cur_parts.is_empty() {
            let heading = current_heading(&h1, &h2, &h3);
            flush(&mut cur_parts, &mut cur_tokens, heading, &mut chunks);
        }

        // If a single non-code block is huge, split it softly by sentences
        if b_tok > target * 2 && !block.starts_with("```") {
            for sub in split_long_block(&block, target) {
                let st = estimate_tokens(&sub);
                cur_parts.push(sub);
                cur_tokens += st;
                if cur_tokens >= target {
                    let heading = current_heading(&h1, &h2, &h3);
                    flush(&mut cur_parts, &mut cur_tokens, heading, &mut chunks);
                }
            }
        } else {
            cur_parts.push(block);
            cur_tokens += b_tok;
        }
    }

    let heading = current_heading(&h1, &h2, &h3);
    flush(&mut cur_parts, &mut cur_tokens, heading, &mut chunks);
    chunks
}

pub fn snippet_chunk(
    url: &str,
    domain: &str,
    title: &str,
    snippet: &str,
    published_at: Option<DateTime<Utc>>,
) -> CandidateChunk {
    let breadcrumb = build_breadcrumb(domain, title, published_at, Some("Search Snippet"));
    let contextual_content = format!("{breadcrumb}\n{snippet}");
    let token_count = estimate_tokens(&contextual_content);
    CandidateChunk {
        url: url.to_string(),
        domain: domain.to_string(),
        title: title.to_string(),
        heading: Some("Search Snippet".to_string()),
        published_at,
        body: snippet.to_string(),
        contextual_content,
        token_count,
        is_snippet_fallback: true,
        providers: Vec::new(),
    }
}

fn build_breadcrumb(
    domain: &str,
    title: &str,
    published_at: Option<DateTime<Utc>>,
    heading: Option<&str>,
) -> String {
    let mut meta = vec![format!("Source: {domain}"), format!("Title: {title}")];
    if let Some(dt) = published_at {
        meta.push(format!("Date: {}", dt.format("%Y-%m-%d")));
    }
    if let Some(h) = heading {
        if !h.is_empty() {
            meta.push(format!("Section: {h}"));
        }
    }
    format!("[{}]", meta.join(" | "))
}

fn current_heading(
    h1: &Option<String>,
    h2: &Option<String>,
    h3: &Option<String>,
) -> Option<String> {
    let parts: Vec<&str> = [h1.as_deref(), h2.as_deref(), h3.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" > "))
    }
}

fn parse_heading(block: &str) -> Option<(usize, String)> {
    let trimmed = block.trim();
    if trimmed.contains('\n') {
        return None;
    }
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
        let title = trimmed[hashes + 1..].trim().to_string();
        if !title.is_empty() {
            return Some((hashes, title));
        }
    }
    None
}

/// Split markdown into logical blocks while keeping fenced ``` code blocks atomic.
fn split_markdown_blocks(md: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current = String::new();
    let mut in_code = false;

    for line in md.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(line);
            continue;
        }

        if in_code {
            current.push('\n');
            current.push_str(line);
            continue;
        }

        if trimmed.is_empty() {
            if !current.trim().is_empty() {
                blocks.push(current.trim().to_string());
                current.clear();
            }
        } else if trimmed.starts_with('#') && trimmed.contains(' ') {
            if !current.trim().is_empty() {
                blocks.push(current.trim().to_string());
                current.clear();
            }
            blocks.push(trimmed.to_string());
        } else {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(line);
        }
    }
    if !current.trim().is_empty() {
        blocks.push(current.trim().to_string());
    }
    blocks
}

fn split_long_block(block: &str, target_tokens: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for sentence in block.split_inclusive(&['.', '!', '?'][..]) {
        if !cur.is_empty() && estimate_tokens(&cur) + estimate_tokens(sentence) > target_tokens {
            out.push(cur.trim().to_string());
            cur.clear();
        }
        cur.push_str(sentence);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pirgano_core::{FetchStatus, SourceTrust};

    #[test]
    fn preserves_heading_breadcrumbs_and_code_blocks() {
        let page = FetchedPage {
            url: "https://example.org/guide".into(),
            final_url: "https://example.org/guide".into(),
            domain: "example.org".into(),
            status: FetchStatus::Ok,
            http_status: Some(200),
            title: Some("Rust Retrieval Guide".into()),
            author: None,
            published_at: None,
            language: Some("en".into()),
            page_type: None,
            extraction_quality: 0.9,
            content: "# Intro\n\nThis section introduces BM25F scoring for fast search engines in Rust with zero dependencies.\n\n## Code Example\n\n```rust\nfn score(tf: f64) -> f64 {\n    tf / (tf + 1.2)\n}\n```\n\nDetailed explanation of how saturation parameter k1 prevents single-term spam.".into(),
            token_count: 80,
            cached: false,
            latency_ms: 10,
            links: vec![],
            images: vec![],
            opening_hours_hints: vec![],
            subpages_fetched: vec![],
                content_sources: Vec::new(),
                focus_matched: None,
            render_engine: None,
            structured_data: vec![],
            versions: vec![],
            error: None,
            source_trust: SourceTrust::UntrustedWeb,
        };

        let chunks = chunk_page(&page, 120, 20);
        assert!(!chunks.is_empty());
        assert!(chunks[0].contextual_content.contains("Source: example.org"));
        assert!(chunks.iter().any(|c| c.body.contains("fn score(tf: f64)")));
    }
}
