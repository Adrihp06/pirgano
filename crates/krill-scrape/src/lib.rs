//! Declarative HTML rows and optional same-origin PDF extraction. No search providers.
use anyhow::{Context, Result, ensure};
use krill_fetch::Fetcher;
use regex::{Regex, RegexBuilder};
use schemars::JsonSchema;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use url::Url;

type Fields = BTreeMap<String, String>;
#[derive(Debug, Deserialize, JsonSchema)]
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
}

#[derive(Debug, Deserialize, JsonSchema)]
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
struct Plan {
    item: Selector,
    next: Option<Selector>,
    filter: Option<Regex>,
    fields: BTreeMap<String, (Selector, Option<String>)>,
    captures: BTreeMap<String, Regex>,
}
impl Plan {
    fn new(r: &Recipe) -> Result<Self> {
        ensure!(
            !r.fields.is_empty() && r.fields.len() + r.captures.len() <= 32,
            "expected 1..32 fields"
        );
        ensure!(r.text_chars <= 20000, "text_chars exceeds 20000");
        if let Some(key) = &r.pdf {
            ensure!(r.fields.contains_key(key), "pdf must name a field");
        } else {
            ensure!(
                r.captures.is_empty() && r.text_chars == 0,
                "PDF options require pdf"
            );
        }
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
        })
    }

    fn listing(
        &self,
        base: &Url,
        html: &str,
        limit: usize,
    ) -> Result<(Vec<Fields>, Option<String>)> {
        let doc = Html::parse_document(html);
        let mut rows = Vec::new();
        let mut bytes = 0usize;
        let mut matched_fields = false;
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
    fn read_pdf(&self, bytes: &[u8], url: &str, chars: usize) -> Result<Fields> {
        ensure!(bytes.starts_with(b"%PDF-"), "expected PDF bytes");
        let doc = krill_fetch::extract::extract_pdf_bytes(bytes, url);
        let text = doc.content.split_whitespace().collect::<Vec<_>>().join(" ");
        ensure!(
            !text.is_empty(),
            "no readable PDF text (scan, encrypted or invalid document)"
        );
        let mut data = Fields::new();
        data.insert("_pdf_chars".into(), text.chars().count().to_string());
        if chars > 0 {
            data.insert("_pdf_text".into(), text.chars().take(chars).collect());
        }
        for (name, re) in &self.captures {
            if let Some(m) = re
                .captures(&text)
                .and_then(|c| c.get(if re.captures_len() > 1 { 1 } else { 0 }))
            {
                ensure!(m.len() <= 32768, "oversized capture {name}");
                data.insert(name.clone(), m.as_str().to_string());
            }
        }
        let missing = self
            .captures
            .keys()
            .filter(|k| !data.contains_key(*k))
            .cloned()
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            data.insert("_missing".into(), missing.join(","));
        }
        Ok(data)
    }
}

pub async fn run(fetcher: &Fetcher, req: Request) -> Result<Output> {
    let pages = req.pages.unwrap_or(1);
    let limit = req.limit.unwrap_or(25);
    ensure!(
        (1..=20).contains(&pages) && (1..=200).contains(&limit),
        "invalid pages or limit"
    );
    let plan = std::sync::Arc::new(Plan::new(&req.recipe)?);
    let mut url = link(&Url::parse(&req.url)?, &req.url)?;
    let mut out = Output {
        rows: vec![],
        pages: 0,
        warnings: vec![],
        truncated: false,
    };
    let mut seen = HashSet::new();
    let mut documents = BTreeMap::new();
    let mut size = 0;
    for _ in 0..pages {
        if !seen.insert(url.clone()) {
            out.warnings.push("pagination loop".into());
            break;
        }
        let (base, bytes) = fetcher.scrape_body(&url).await?;
        if base != url && !seen.insert(base.clone()) {
            out.warnings.push("redirect loop in pagination".into());
            break;
        }
        out.pages += 1;
        // A known PDF can use the same capture rules without visiting a listing.
        if out.pages == 1 && bytes.starts_with(b"%PDF-") {
            let key = req
                .recipe
                .pdf
                .context("PDF input needs a recipe with pdf configured")?;
            let source = base.to_string();
            let mut row = tokio::task::spawn_blocking(move || {
                plan.read_pdf(&bytes, base.as_str(), req.recipe.text_chars)
            })
            .await??;
            row.insert(key, source.clone());
            row.insert("_source".into(), source);
            out.rows.push(row);
            break;
        }
        let (rows, next) = plan.listing(
            &base,
            std::str::from_utf8(&bytes).context("expected UTF-8 HTML")?,
            limit - out.rows.len(),
        )?;
        for mut row in rows {
            if out.rows.len() == limit {
                out.truncated = true;
                return Ok(out);
            }
            if let Some(key) = &req.recipe.pdf {
                let result: Result<Fields> = async {
                    let pdf = local(&base, row.get(key).context("missing PDF link")?)?;
                    if let Some(data) = documents.get(&pdf) {
                        return Ok(Fields::clone(data));
                    }
                    let (final_url, bytes) = fetcher.scrape_body(&pdf).await?;
                    let p = plan.clone();
                    let chars = req.recipe.text_chars;
                    let data = tokio::task::spawn_blocking(move || {
                        p.read_pdf(&bytes, final_url.as_str(), chars)
                    })
                    .await??;
                    documents.insert(pdf, data.clone());
                    Ok(data)
                }
                .await;
                match result {
                    Ok(data) => {
                        row.extend(data);
                    }
                    Err(e) => {
                        row.insert("_error".into(), e.to_string());
                    }
                }
            }
            size += row.values().map(String::len).sum::<usize>();
            ensure!(size <= 8_000_000, "scrape output exceeds 8 MB");
            out.rows.push(row);
        }
        let Some(next) = next else { break };
        if out.pages == pages || out.rows.len() == limit {
            out.truncated = true;
            break;
        }
        url = local(&base, &next)?;
    }
    Ok(out)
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
