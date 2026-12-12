//! PDF loading, captures, text limits, provenance and reuse of earlier results.
use crate::{Fields, Plan, validate};
use anyhow::{Result, ensure};
use futures::{StreamExt, stream};
use pirgano_core::tokens::{estimate_tokens, truncate_to_tokens};
use pirgano_fetch::Fetcher;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};
use url::Url;

/// PDFs downloaded and parsed at once. The fetcher's own limits still apply.
const CONCURRENCY: usize = 4;
/// Characters of context on each side of a match.
const CONTEXT: usize = 80;
const MAX_TEXT_CHARS: usize = 20000;

/// Whitespace-collapsed text, with page ranges only if the extractor marks pages with form feeds.
struct Text {
    content: String,
    pages: Vec<(usize, usize)>,
}

impl Text {
    fn new(raw: &str) -> Self {
        let mut content = String::new();
        let mut pages = Vec::new();
        for page in raw.split('\x0c') {
            let mut start = None;
            for word in page.split_whitespace() {
                if !content.is_empty() {
                    content.push(' ');
                }
                start.get_or_insert(content.len());
                content.push_str(word);
            }
            pages.push((start.unwrap_or(content.len()), content.len()));
        }
        if !raw.contains('\x0c') {
            pages.clear();
        }
        Self { content, pages }
    }

    /// One-based page holding the whole range.
    fn page(&self, start: usize, end: usize) -> Option<usize> {
        self.pages
            .iter()
            .position(|&(a, b)| a < b && a <= start && end <= b)
            .map(|i| i + 1)
    }

    fn snippet(&self, start: usize, end: usize) -> &str {
        let from = self.content[..start]
            .char_indices()
            .rev()
            .nth(CONTEXT - 1)
            .map_or(0, |(i, _)| i);
        // Long captures are cut; the field itself holds the full value.
        let mut end = end.min(start + 3 * CONTEXT);
        while !self.content.is_char_boundary(end) {
            end -= 1;
        }
        let to = self.content[end..]
            .char_indices()
            .nth(CONTEXT)
            .map_or(self.content.len(), |(i, _)| end + i);
        &self.content[from..to]
    }
}

fn excerpt(text: &str, chars: usize, tokens: Option<usize>) -> Option<String> {
    if chars == 0 && tokens.is_none() {
        return None;
    }
    let cap = if chars == 0 { MAX_TEXT_CHARS } else { chars };
    let cut = text.chars().take(cap).collect::<String>();
    let Some(max) = tokens else { return Some(cut) };
    let mut out = truncate_to_tokens(&cut, max);
    if out.is_empty() {
        // Text without spaces is one "word" to the word-boundary cut.
        out = cut.chars().take(max.saturating_mul(4)).collect();
        while estimate_tokens(&out) > max {
            out.pop();
        }
    }
    Some(out)
}

#[cfg(feature = "pdf")]
fn fast_text(bytes: &[u8]) -> Option<String> {
    let doc = lopdf::Document::load_mem(bytes).ok()?;
    if doc.is_encrypted() {
        return None;
    }
    let pages = doc.get_pages();
    if pages.len() > 128 {
        return None;
    }
    let mut text = String::new();
    for page in pages.keys() {
        let block = doc.extract_text(&[*page]).ok()?;
        if block.trim().is_empty()
            || block.contains('\u{fffd}')
            || block.contains('\x0c')
            || text.len() + block.len() > 8_000_000
        {
            return None;
        }
        text.push_str(&block);
        text.push('\x0c');
    }
    Some(text)
}

impl Plan {
    pub(crate) fn read_pdf(&self, bytes: &[u8], url: &str, chars: usize) -> Result<Fields> {
        ensure!(bytes.starts_with(b"%PDF-"), "expected PDF bytes");
        #[cfg(feature = "pdf")]
        if self.fast_pdf
            && let Some(raw) = fast_text(bytes)
            && let Ok(data) = self.pdf_fields(&raw, url, chars)
            && !data.contains_key("_missing")
        {
            return Ok(data);
        }
        self.pdf_fields(&pirgano_fetch::extract::extract_pdf_text(bytes), url, chars)
    }

    fn pdf_fields(&self, raw: &str, url: &str, chars: usize) -> Result<Fields> {
        let text = Text::new(raw);
        ensure!(
            !text.content.is_empty(),
            "no readable PDF text (scan, encrypted or invalid document)"
        );
        let mut data = Fields::new();
        data.insert(
            "_pdf_chars".into(),
            text.content.chars().count().to_string(),
        );
        if let Some(cut) = excerpt(&text.content, chars, self.text_tokens) {
            data.insert("_pdf_text".into(), cut);
        }
        let mut provenance = serde_json::Map::new();
        let (mut missing, mut conflicts) = (Vec::new(), Vec::new());
        for (name, re) in &self.captures {
            let group = usize::from(re.captures_len() > 1);
            let mut found = re.captures_iter(&text.content);
            let Some(captures) = found.next() else {
                missing.push(name.as_str());
                continue;
            };
            let Some(m) = captures.get(group) else {
                missing.push(name.as_str());
                continue;
            };
            ensure!(m.len() <= 32768, "oversized capture {name}");
            data.insert(name.clone(), m.as_str().to_string());
            if self.provenance {
                let mut source = serde_json::json!({
                    "url": url,
                    "snippet": text.snippet(m.start(), m.end()),
                });
                if let Some(page) = captures
                    .get(0)
                    .and_then(|full| text.page(full.start(), full.end()))
                {
                    source["page"] = page.into();
                }
                provenance.insert(name.clone(), source);
            }
            // A typed field stated twice with different values is a contradiction.
            if let Some(&kind) = self.types.get(name)
                && let Some(first) = validate::parse(kind, m.as_str())
                && found.filter_map(|c| c.get(group)).any(|other| {
                    validate::parse(kind, other.as_str())
                        .is_some_and(|v| !validate::agree(&first, &v))
                })
            {
                conflicts.push(name.as_str());
            }
        }
        if !missing.is_empty() {
            data.insert("_missing".into(), missing.join(","));
        }
        if !conflicts.is_empty() {
            data.insert("_pdf_conflicts".into(), conflicts.join(","));
        }
        if !provenance.is_empty() {
            data.insert(
                "_provenance".into(),
                serde_json::Value::Object(provenance).to_string(),
            );
        }
        Ok(data)
    }
}

async fn load(
    fetcher: &Fetcher,
    plan: Arc<Plan>,
    url: &Url,
    chars: usize,
    previous: Option<&BTreeMap<String, Fields>>,
) -> Result<Fields> {
    let old = previous.and_then(|rows| rows.get(url.as_str()));
    let validator = |name: &str| old.and_then(|f| f.get(name)).map(String::as_str);
    let Some(doc) = fetcher
        .scrape_conditional(url, validator("_watch_etag"), validator("_watch_modified"))
        .await?
    else {
        return old
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("304 without previous document"));
    };
    let watch = previous.is_some();
    let hash = watch.then(|| format!("{:x}", Sha256::digest(&doc.bytes)));
    let cached = old.filter(|o| o.get("_pdf_sha256") == hash.as_ref());
    let mut data = if let Some(saved) = cached {
        saved.clone()
    } else {
        tokio::task::spawn_blocking(move || plan.read_pdf(&doc.bytes, doc.url.as_str(), chars))
            .await??
    };
    for (name, value) in [
        ("_pdf_sha256", hash),
        ("_watch_etag", doc.etag),
        ("_watch_modified", doc.last_modified),
    ] {
        if watch {
            data.remove(name);
            if let Some(v) = value {
                data.insert(name.into(), v);
            }
        }
    }
    Ok(data)
}

/// Download and parse with bounded concurrency, keeping the input order.
pub(crate) async fn load_all(
    fetcher: &Fetcher,
    plan: &Arc<Plan>,
    urls: Vec<Url>,
    chars: usize,
    previous: Option<&BTreeMap<String, Fields>>,
) -> Vec<(Url, Result<Fields, String>)> {
    let jobs = urls
        .into_iter()
        .map(|url| {
            let plan = plan.clone();
            async move {
                let result = load(fetcher, plan, &url, chars, previous).await;
                (url, result.map_err(|e| e.to_string()))
            }
        })
        .collect::<Vec<_>>();
    stream::iter(jobs).buffered(CONCURRENCY).collect().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Recipe;
    use serde_json::{Value, json};

    fn plan(extra: Value) -> Plan {
        let mut recipe = json!({
            "item": "li", "pdf": "doc", "fields": {"doc": "a@href"},
            "captures": {"price": "Total: ([0-9.,]+)", "ref": "Ref: (\\w+)"}
        });
        for (k, v) in extra.as_object().unwrap() {
            recipe[k] = v.clone();
        }
        Plan::new(&serde_json::from_value::<Recipe>(recipe).unwrap()).unwrap()
    }

    #[test]
    fn provenance_names_the_page_only_when_marked() {
        let p = plan(json!({"provenance": true}));
        let url = "https://example.org/a.pdf";
        let data = p.pdf_fields("intro\x0cTotal:\n 120\x0c", url, 0).unwrap();
        let source: Value = serde_json::from_str(&data["_provenance"]).unwrap();
        assert_eq!(source["price"]["url"], url);
        assert_eq!(source["price"]["page"], 2);
        assert_eq!(source["price"]["snippet"], "intro Total: 120");
        assert_eq!(data["_missing"], "ref");
        assert!(!data.contains_key("_pdf_text"));

        let data = p.pdf_fields("intro Total: 120", url, 0).unwrap();
        let source: Value = serde_json::from_str(&data["_provenance"]).unwrap();
        assert!(source["price"].get("page").is_none());

        // A match across a page break has no single page.
        let data = p.pdf_fields("Total:\x0c120", url, 0).unwrap();
        let source: Value = serde_json::from_str(&data["_provenance"]).unwrap();
        assert!(source["price"].get("page").is_none());
    }

    #[test]
    fn repeated_typed_values_that_differ_conflict() {
        let p = plan(json!({"types": {"price": "amount"}}));
        let data = p.pdf_fields("Total: 1.000 Total: 1000,00", "u", 0).unwrap();
        assert!(!data.contains_key("_pdf_conflicts"));
        let data = p.pdf_fields("Total: 1.000 Total: 900", "u", 0).unwrap();
        assert_eq!(data["price"], "1.000");
        assert_eq!(data["_pdf_conflicts"], "price");
    }

    #[test]
    fn text_respects_both_limits() {
        let p = plan(json!({"text_tokens": 5}));
        let data = p.pdf_fields("one two three four five six", "u", 0).unwrap();
        assert!(estimate_tokens(&data["_pdf_text"]) <= 5);
        assert!(!data["_pdf_text"].is_empty());
        let data = p.pdf_fields("one two three", "u", 4).unwrap();
        assert_eq!(data["_pdf_text"], "one ");
        let data = p.pdf_fields(&"語".repeat(100), "u", 0).unwrap();
        assert!(estimate_tokens(&data["_pdf_text"]) <= 5);
        assert!(!data["_pdf_text"].is_empty());
    }
}
