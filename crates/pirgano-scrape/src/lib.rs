//! Declarative HTML rows and optional same-origin PDF extraction. No search providers.
pub mod auto;
mod discovery;
pub use discovery::Discovery;
mod pdf;
mod validate;
pub mod watch;

use anyhow::{Context, Result, ensure};
use pirgano_fetch::Fetcher;
use regex::{Regex, RegexBuilder};
use schemars::JsonSchema;
use scraper::Selector;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};
use url::Url;

/// One output row: field name to value. Names starting with `_` are metadata.
pub type Fields = BTreeMap<String, String>;

/// How `types` fields are checked.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    Amount,
    /// ISO, day-first numeric, Spanish or English.
    Date,
    Currency,
}

#[derive(Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    /// CSS for one repeated record.
    pub item: String,
    /// Field name to CSS, optionally ending in @href, @src or another attribute.
    pub fields: Fields,
    /// CSS for an anchor leading to the next listing.
    pub next: Option<String>,
    /// Regex applied to the combined extracted field values.
    pub filter: Option<String>,
    /// Name of the field with the PDF URL.
    pub pdf: Option<String>,
    /// Regex per PDF field. First capture or whole match, on whitespace-normalized text.
    #[serde(default)]
    pub captures: Fields,
    /// Include this many characters of PDF text (0..=20000).
    #[serde(default)]
    pub text_chars: usize,
    /// Include PDF text up to about this many tokens (1..=20000), also bounded by `text_chars`.
    #[serde(default)]
    pub text_tokens: Option<usize>,
    /// Add `_listing_provenance` (URL, selector, excerpt and SHA-256) and `_provenance` for PDF fields.
    #[serde(default)]
    pub provenance: bool,
    /// Try page-by-page lopdf, falling back when required captures are missing.
    #[serde(default)]
    pub fast_pdf: bool,
    /// Field name to type. Failures are listed in `_invalid`; values are kept as found.
    #[serde(default)]
    pub types: BTreeMap<String, FieldType>,
    /// Groups of fields that must agree. Contradictions are listed in `_conflicts`.
    #[serde(default)]
    pub same: Vec<Vec<String>>,
    /// Compare typed values across rows sharing this identity, such as a tender ID.
    #[serde(default)]
    pub compare_by: Option<String>,
    /// Estimated JSON budget for the entire scrape response, including metadata.
    #[serde(default)]
    pub output_tokens: Option<usize>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub url: String,
    pub recipe: Recipe,
    /// 1..=20, defaults to 1.
    pub pages: Option<usize>,
    /// 1..=200, defaults to 25.
    pub limit: Option<usize>,
}
#[derive(Debug, Serialize, JsonSchema)]
pub struct Output {
    pub pages: usize,
    pub rows: Vec<Fields>,
    pub warnings: Vec<String>,
    pub truncated: bool,
}

fn css(s: &str) -> Result<Selector> {
    ensure!(s.len() <= 512, "CSS too long");
    Selector::parse(s).map_err(|_| anyhow::anyhow!("invalid CSS: {s}"))
}
fn pattern(s: &str) -> Result<Regex> {
    ensure!(s.len() <= 1024, "regex too long");
    Ok(RegexBuilder::new(s).size_limit(512 * 1024).build()?)
}
fn link(base: &Url, raw: &str) -> Result<Url> {
    ensure!(!raw.trim().is_empty(), "empty link");
    let mut url = base.join(raw)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none(),
        "invalid link"
    );
    url.set_fragment(None);
    Ok(url)
}
fn local(base: &Url, raw: &str) -> Result<Url> {
    let url = link(base, raw)?;
    ensure!(url.origin() == base.origin(), "cross-origin link refused");
    Ok(url)
}
const LISTING_EXCERPT_CHARS: usize = 240;
fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn listing_provenance(
    recipe_fields: &Fields,
    row: &Fields,
    base: &Url,
) -> Result<(String, String)> {
    // Hash only extracted values in sorted field order. An unrelated change
    // elsewhere on the listing must not alter this item's fingerprint.
    let mut canonical = BTreeMap::new();
    let mut evidence = serde_json::Map::new();
    for (field, selector) in recipe_fields {
        let Some(value) = row.get(field) else {
            continue;
        };
        canonical.insert(field, value);
        evidence.insert(
            field.clone(),
            serde_json::json!({
                "url": base.as_str(),
                "selector": selector,
                "snippet": value.chars().take(LISTING_EXCERPT_CHARS).collect::<String>(),
                "sha256": sha256_hex(value.as_bytes()),
            }),
        );
    }
    let digest = sha256_hex(&serde_json::to_vec(&canonical)?);
    Ok((serde_json::Value::Object(evidence).to_string(), digest))
}
struct Plan {
    item: Selector,
    next: Option<Selector>,
    filter: Option<Regex>,
    fields: BTreeMap<String, (Selector, Option<String>)>,
    captures: BTreeMap<String, Regex>,
    pdf: Option<String>,
    text_tokens: Option<usize>,
    provenance: bool,
    #[cfg(feature = "pdf")]
    fast_pdf: bool,
    types: BTreeMap<String, FieldType>,
    same: Vec<Vec<String>>,
}
impl Plan {
    fn new(r: &Recipe) -> Result<Self> {
        ensure!(
            !r.fields.is_empty() && r.fields.len() + r.captures.len() <= 32,
            "expected 1..32 fields"
        );
        ensure!(r.text_chars <= 20000, "text_chars exceeds 20000");
        if let Some(key) = &r.pdf {
            ensure!(
                cfg!(feature = "pdf"),
                "PDF support is disabled in this build"
            );
            ensure!(r.fields.contains_key(key), "pdf must name a field");
        } else {
            ensure!(
                r.captures.is_empty()
                    && r.text_chars == 0
                    && r.text_tokens.is_none()
                    && !r.fast_pdf,
                "PDF options require pdf"
            );
        }
        ensure!(
            r.text_tokens.is_none_or(|n| (1..=20000).contains(&n)),
            "text_tokens must be 1..=20000"
        );
        let known = |k: &String| r.fields.contains_key(k) || r.captures.contains_key(k);
        ensure!(r.types.keys().all(known), "types must name fields");
        ensure!(
            r.compare_by
                .as_ref()
                .is_none_or(|key| known(key) && !r.types.is_empty()),
            "compare_by requires an identity field and types"
        );
        ensure!(
            r.output_tokens
                .is_none_or(|v| (100..=2_000_000).contains(&v)),
            "output_tokens outside 100..=2000000"
        );
        ensure!(
            r.same.len() <= 32
                && r.same
                    .iter()
                    .all(|g| (2..=32).contains(&g.len()) && g.iter().all(known)),
            "same needs groups of 2..32 fields"
        );
        let mut fields = BTreeMap::new();
        for (k, v) in &r.fields {
            let (sel, attr) = match v.rsplit_once('@') {
                Some((s, a))
                    if !a.is_empty()
                        && a.chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':')) =>
                {
                    (s, Some(a.to_string()))
                }
                _ => (v.as_str(), None),
            };
            fields.insert(k.clone(), (css(sel)?, attr));
        }
        let mut captures = BTreeMap::new();
        for (k, v) in &r.captures {
            ensure!(!fields.contains_key(k), "duplicate field {k}");
            captures.insert(k.clone(), pattern(v)?);
        }
        for k in r.fields.keys().chain(r.captures.keys()) {
            ensure!(
                !k.is_empty() && k.len() <= 64 && !k.starts_with('_'),
                "empty, long or reserved field {k}"
            );
        }
        Ok(Self {
            fields,
            captures,
            item: css(&r.item)?,
            next: r.next.as_deref().map(css).transpose()?,
            filter: r.filter.as_deref().map(pattern).transpose()?,
            pdf: r.pdf.clone(),
            text_tokens: r.text_tokens,
            provenance: r.provenance,
            #[cfg(feature = "pdf")]
            fast_pdf: r.fast_pdf,
            types: r.types.clone(),
            same: r.same.clone(),
        })
    }

    fn listing(
        &self,
        base: &Url,
        html: &str,
        limit: usize,
    ) -> Result<(Vec<Fields>, Option<String>)> {
        let doc = pirgano_fetch::extract::visible_dom(html);
        let mut rows = Vec::new();
        let mut bytes = 0usize;
        let mut matched_fields = false;
        let mut unique = HashSet::new();
        let mut items = doc.select(&self.item).peekable();
        ensure!(
            items.peek().is_some(),
            "item selector matched no rows at {base}"
        );
        for item in items {
            let mut row = Fields::new();
            for (name, (sel, attr)) in &self.fields {
                let Some(el) = item.select(sel).next() else {
                    continue;
                };
                let value = match attr.as_deref() {
                    None => el
                        .text()
                        .flat_map(str::split_whitespace)
                        .collect::<Vec<_>>()
                        .join(" "),
                    Some(a) => {
                        let Some(value) = el.value().attr(a) else {
                            continue;
                        };
                        if matches!(a, "href" | "src") {
                            let Ok(url) = link(base, value) else { continue };
                            url.to_string()
                        } else {
                            value.to_string()
                        }
                    }
                };
                ensure!(value.len() <= 32768, "oversized field {name}");
                if !value.is_empty() {
                    row.insert(name.clone(), value);
                }
            }
            matched_fields |= !row.is_empty();
            if row.is_empty()
                || self.filter.as_ref().is_some_and(|re| {
                    !re.is_match(
                        &row.values()
                            .map(String::as_str)
                            .collect::<Vec<_>>()
                            .join(" "),
                    )
                })
            {
                continue;
            }
            // Repeats of a record with the same document must not use up the limit.
            if self.pdf.as_ref().is_some_and(|k| row.contains_key(k)) && !unique.insert(row.clone())
            {
                continue;
            }
            row.insert("_source".into(), base.to_string());
            bytes += row.values().map(String::len).sum::<usize>();
            ensure!(bytes <= 8_000_000, "listing exceeds 8 MB");
            rows.push(row);
            if rows.len() > limit {
                break;
            }
        }
        ensure!(matched_fields, "field selectors matched no data at {base}");
        let next = self
            .next
            .as_ref()
            .and_then(|sel| doc.select(sel).next()?.value().attr("href"))
            .map(str::to_owned);
        Ok((rows, next))
    }
}

/// Scrape the listing and its PDFs. After the first page, failures keep the rows already read.
pub async fn run(fetcher: &Fetcher, req: Request) -> Result<Output> {
    let max = req.recipe.output_tokens;
    let mut out = scrape(fetcher, req, None).await?;
    if let Some(max) = max {
        limit_output(&mut out, max)?;
    }
    Ok(out)
}

fn limit_output(out: &mut Output, max: usize) -> Result<()> {
    use pirgano_core::tokens::estimate_tokens;
    if estimate_tokens(&serde_json::to_string(out)?) <= max {
        return Ok(());
    }
    out.truncated = true;
    out.warnings.push("output_tokens reached".into());
    let rows = std::mem::take(&mut out.rows);
    let mut size = estimate_tokens(&serde_json::to_string(out)?);
    ensure!(size <= max, "output_tokens too small for warnings");
    for row in rows {
        size += estimate_tokens(&serde_json::to_string(&row)?) + 1;
        if size > max {
            break;
        }
        out.rows.push(row);
    }
    while estimate_tokens(&serde_json::to_string(out)?) > max {
        out.rows.pop().context("output_tokens too small")?;
    }
    Ok(())
}

async fn scrape(
    fetcher: &Fetcher,
    req: Request,
    previous: Option<&BTreeMap<String, Fields>>,
) -> Result<Output> {
    let pages = req.pages.unwrap_or(1);
    let limit = req.limit.unwrap_or(25);
    ensure!(
        (1..=20).contains(&pages) && (1..=200).contains(&limit),
        "pages must be 1..=20 and limit must be 1..=200"
    );
    let recipe = req.recipe;
    let chars = recipe.text_chars;
    let plan = Arc::new(Plan::new(&recipe)?);

    let mut url = link(&Url::parse(&req.url)?, &req.url)?;
    let mut out = Output {
        rows: vec![],
        pages: 0,
        warnings: vec![],
        truncated: false,
    };
    let mut seen = HashSet::new();
    let mut records = HashSet::new();
    let mut documents: BTreeMap<Url, Result<Fields, String>> = BTreeMap::new();
    let mut size = 0;
    for number in 1..=pages {
        if !seen.insert(url.clone()) {
            out.warnings.push("pagination loop".into());
            break;
        }
        let (base, bytes) = match fetcher.scrape_body(&url).await {
            Ok(body) => body,
            Err(e) => {
                stop(&mut out, number, &url, e.into())?;
                break;
            }
        };
        if base != url && !seen.insert(base.clone()) {
            out.warnings.push("redirect loop in pagination".into());
            break;
        }
        out.pages += 1;
        // A known PDF can use the same capture rules without visiting a listing.
        if number == 1 && bytes.starts_with(b"%PDF-") {
            let key = recipe
                .pdf
                .context("PDF input needs a recipe with pdf configured")?;
            let source = base.to_string();
            let parser = plan.clone();
            let mut row = pirgano_fetch::pdf::blocking(None, move || {
                parser.read_pdf(&bytes, base.as_str(), chars)
            })
            .await??;

            row.insert(key, source.clone());
            row.insert("_source".into(), source);
            validate::check(&plan.types, &plan.same, &mut row);
            out.rows.push(row);
            break;
        }
        let listing = std::str::from_utf8(&bytes)
            .context("expected UTF-8 HTML")
            .and_then(|html| plan.listing(&base, html, limit));
        let (rows, next) = match listing {
            Ok(listing) => listing,
            Err(e) => {
                stop(&mut out, number, &base, e)?;
                break;
            }
        };

        let mut batch = Vec::new();
        for row in rows {
            if recipe.pdf.as_ref().is_some_and(|k| row.contains_key(k)) {
                let mut record = row.clone();
                record.remove("_source");
                if !records.insert(record) {
                    continue;
                }
            }
            if out.rows.len() + batch.len() == limit {
                out.truncated = true;
                break;
            }
            batch.push(row);
        }

        // One download per distinct document, then rows are filled in listing order.
        let links = batch
            .iter()
            .map(|row| {
                let key = recipe.pdf.as_ref()?;
                let pdf = row
                    .get(key)
                    .context("missing PDF link")
                    .and_then(|raw| local(&base, raw));
                Some(pdf.map_err(|e| e.to_string()))
            })
            .collect::<Vec<_>>();
        let mut queued = HashSet::new();
        let mut pending = Vec::new();
        for pdf in links.iter().flatten().flatten() {
            if documents.contains_key(pdf) || !queued.insert(pdf) {
                continue;
            }
            pending.push(pdf.clone());
        }
        for (pdf, result) in pdf::load_all(fetcher, &plan, pending, chars, previous).await {
            documents.insert(pdf, result);
        }
        for (mut row, pdf) in batch.into_iter().zip(links) {
            if let Some(pdf) = pdf {
                match pdf.and_then(|pdf| documents[&pdf].clone()) {
                    Ok(data) => row.extend(data),
                    Err(e) => {
                        row.insert("_error".into(), e);
                    }
                }
            }
            if plan.provenance {
                let (provenance, digest) = listing_provenance(&recipe.fields, &row, &base)?;
                row.insert("_listing_provenance".into(), provenance);
                row.insert("_listing_sha256".into(), digest);
            }
            validate::check(&plan.types, &plan.same, &mut row);
            size += row.values().map(String::len).sum::<usize>();
            if size > 8_000_000 {
                out.warnings.push("scrape output exceeds 8 MB".into());
                out.truncated = true;
                return Ok(out);
            }
            out.rows.push(row);
        }

        if out.truncated {
            break;
        }
        let Some(next) = next else { break };
        if number == pages || out.rows.len() == limit {
            out.truncated = true;
            break;
        }
        url = match local(&base, &next) {
            Ok(url) => url,
            Err(e) => {
                stop(&mut out, number + 1, &base, e)?;
                break;
            }
        };
    }
    if let Some(key) = recipe.compare_by.as_deref() {
        validate::compare_documents(&mut out.rows, key, &plan.types);
    }
    Ok(out)
}

/// The first page fails the run; later pages keep what was read and say why it stopped.
fn stop(out: &mut Output, page: usize, url: &Url, error: anyhow::Error) -> Result<()> {
    if page == 1 {
        return Err(error);
    }
    out.warnings.push(format!("page {page} ({url}): {error}"));
    out.truncated = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn recipe() -> Recipe {
        serde_json::from_value(json!({
            "item": "li", "next":"a.next", "pdf":"doc",
            "fields":{"name":"b","doc":"a@href"}, "filter":"(?i)café",
            "captures":{"price":"Total: ([0-9]+)"}
        }))
        .unwrap()
    }

    #[test]
    fn response_budget_keeps_whole_rows() {
        let row = Fields::from([("long".into(), "data ".repeat(110))]);
        let mut out = Output {
            rows: vec![row.clone(), row.clone(), row.clone()],
            pages: 1,
            truncated: false,
            warnings: vec![],
        };
        limit_output(&mut out, 210).unwrap();
        assert_eq!(out.rows, vec![row]);
        assert!(out.truncated);
        assert!(
            pirgano_core::tokens::estimate_tokens(&serde_json::to_string(&out).unwrap()) <= 210
        );
    }

    #[test]
    fn rows_are_scoped_and_links_resolved() {
        let p = Plan::new(&recipe()).unwrap();
        let base = Url::parse("https://example.org/a/index").unwrap();
        let (rows,next)=p.listing(&base,r#"<ul><li><b>Café  1</b><a href='../file.pdf#page=1'>PDF</a></li><li><b>Shop</b></li><li><b>CAFÉ 2</b></li></ul><a class='next' href='?page=2'>Next</a>"#,10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["name"], "Café 1");
        assert_eq!(rows[0]["doc"], "https://example.org/file.pdf");
        assert!(!rows[1].contains_key("doc"));
        assert_eq!(
            local(&base, &next.unwrap()).unwrap().as_str(),
            "https://example.org/a/index?page=2"
        );
        assert!(p.listing(&base, "<li>no fields</li>", 2).is_err());
        assert!(p.listing(&base, "<article>unrelated</article>", 2).is_err());
    }

    #[test]
    fn reject_unsafe_navigation() {
        let base = Url::parse("https://example.org/").unwrap();
        for link in [
            "//evil.example",
            "http://example.org/",
            "https://example.org:8080/",
            "javascript:void(0)",
            "https://user@example.org/",
            "",
        ] {
            assert!(local(&base, link).is_err());
        }
    }

    #[test]
    fn reject_invalid_recipes_before_network() {
        let mut r = recipe();
        r.item = "[".into();
        assert!(Plan::new(&r).is_err());
        r = recipe();
        r.filter = Some("(".into());
        assert!(Plan::new(&r).is_err());
        r = recipe();
        r.captures.insert("name".into(), ".".into());
        assert!(Plan::new(&r).is_err());
        r = recipe();
        r.pdf = None;
        assert!(Plan::new(&r).is_err());
    }

    #[test]
    fn reject_html_instead_of_pdf() {
        let p = Plan::new(&recipe()).unwrap();
        assert!(
            p.read_pdf(b"<html>Error</html>", "https://example.org/doc.pdf", 5)
                .is_err()
        );
    }
}
