//! Evaluate what a caller actually sees in a single web_search response.
//! Only focused page bodies and the usual agent previews may supply evidence.
use super::{found, fresh_row};
use crate::{
    dataset::Query,
    engines::parse_pirgano,
    evidence::audit,
    mcp::Mcp,
    model::{Fetched, Inline, PageUsage, Row},
    pyjson::round_digits,
    scoring::paired_rate_interval,
    text::coverage,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

mod sensitivity;

pub(super) const ATTRIBUTION: &str = "inline_final_url_v1";
pub(super) const BUDGET: &str = "lite_page_shares_v1";

// Identify the report logic separately from the V4 rule implementation and
// the executable that collected the run. Old captures can be audited offline.
fn report_hash() -> String {
    let mut hasher = Sha256::new();
    for source in [
        include_str!("inline.rs"),
        include_str!("inline/sensitivity.rs"),
        include_str!("../agents.rs"),
        include_str!("../model.rs"),
        include_str!("../scoring.rs"),
        include_str!("../engines.rs"),
        include_str!("../pyrandom.rs"),
    ] {
        hasher.update(source.as_bytes());
        hasher.update([0]);
    }
    format!("{:x}", hasher.finalize())
}

// Mirror pirgano_core::tokens::estimate_tokens without linking the engine into
// the standalone benchmark. The lite server splits the shared budget across
// all returned pages, including those subsequently excluded for lack of focus.
fn page_tokens(text: &str) -> usize {
    text.chars()
        .count()
        .div_ceil(4)
        .max((text.split_whitespace().count() * 13).div_ceil(10))
}

fn share(total: usize, index: usize, count: usize) -> usize {
    (total / count + usize::from(index < total % count)).min(1_800)
}

fn check_usage(info: &Inline, pages: &[Fetched], budget: usize, measured: bool) -> Result<()> {
    let n = info.returned_pages;
    ensure!(
        info.page_usage.is_some() == measured,
        "missing or unexpected page measurements"
    );
    if let Some(use_by_page) = &info.page_usage {
        ensure!(use_by_page.len() == n, "wrong number of page measurements");
        let mut saved = pages.iter();
        for (index, used) in use_by_page.iter().enumerate() {
            ensure!(
                (1..=share(budget, index, n)).contains(&used.tokens),
                "page exceeds inline budget"
            );
            if used.focused {
                let body = saved.next().context("missing focused body")?;
                ensure!(
                    page_tokens(&body.text) == used.tokens,
                    "page text differs from measured usage"
                );
            }
        }
        ensure!(saved.next().is_none(), "unexpected focused page");
    } else {
        // Older captures omitted the positions and lengths of excluded pages.
        // Each focused page could occur no earlier than its retained index.
        for (index, p) in pages.iter().enumerate() {
            ensure!(
                page_tokens(&p.text) <= share(budget, index, n),
                "page exceeds inline budget"
            );
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Search {
    results: Vec<Preview>,
    #[serde(default)]
    pages: Vec<Page>,
    #[serde(default)]
    warnings: Vec<String>,
}

#[derive(Deserialize)]
struct Preview {
    url: String,
    title: String,
    snippet: String,
}

#[derive(Deserialize)]
struct Page {
    url: String,
    content: String,
    focus_matched: Option<bool>,
}

fn select(row: &mut Row, q: &Query) {
    row.evidence_at = None;
    for (i, hit) in row.results.iter().enumerate() {
        let text = format!("{}\n{}", hit.title, hit.snippet);
        if coverage(&q.evidence, &text) == 1.0 {
            found(row, "snippet", &hit.url.clone(), i + 1);
            return;
        }
    }
    for (i, page) in row.fetched.iter().enumerate() {
        if coverage(&q.evidence, &page.text) == 1.0 {
            found(row, "fetch", &page.url.clone(), i + 1);
            return;
        }
    }
}

fn accept(row: &mut Row, text: &str, k: usize, count: usize, budget: usize) -> Result<()> {
    let output: Search = serde_json::from_str(text)?;
    ensure!(
        output.results.len() <= k
            && output.pages.len() <= count
            && (output.pages.is_empty() || !output.results.is_empty())
            && output
                .pages
                .iter()
                .all(|p| !p.url.trim().is_empty() && !p.content.trim().is_empty()),
        "invalid page response"
    );
    // Match the existing agent projection, including any visible place facts.
    let hits = parse_pirgano(text)?;
    ensure!(
        hits.len() == output.results.len()
            && hits
                .iter()
                .zip(&output.results)
                .all(|(h, r)| !r.url.trim().is_empty()
                    && h.url == r.url
                    && h.title == r.title
                    && h.snippet.starts_with(r.snippet.trim())),
        "invalid search preview"
    );
    let returned_pages = output.pages.len();
    let usage = output
        .pages
        .iter()
        .map(|p| PageUsage {
            focused: p.focus_matched != Some(false),
            tokens: page_tokens(&p.content),
        })
        .collect();
    let pages: Vec<_> = output
        .pages
        .into_iter()
        .filter(|p| p.focus_matched != Some(false))
        .map(|p| Fetched::new(&p.url, None, p.content))
        .collect();
    let info = Inline {
        response_bytes: text.len(),
        returned_pages,
        unfocused_pages: returned_pages - pages.len(),
        page_usage: Some(usage),
    };
    check_usage(&info, &pages, budget, true)?;
    row.inline = Some(info);
    row.tokens = (text.chars().count() / 4) as u64;
    row.warnings = Some(output.warnings);
    row.results = hits;
    row.fetched = pages;
    Ok(())
}

pub(super) fn query(mcp: &mut Mcp, q: &Query, k: usize, count: usize, budget: usize) -> Row {
    let mut row = fresh_row("pirgano", q);
    row.calls = 1;
    let args = json!({"query":q.query,"max_results":k,"fetch_top":count,"max_tokens":budget});
    let started = Instant::now();
    let answer = mcp.call("web_search", args);
    row.time_s = round_digits(started.elapsed().as_secs_f64(), 3);
    match answer {
        Ok(text) if accept(&mut row, &text, k, count, budget).is_ok() => select(&mut row, q),
        Ok(_) => row.errors.push("search: invalid inline response".into()),
        Err(e) => row.errors.push(format!(
            "search: {}",
            e.to_string().chars().take(200).collect::<String>()
        )),
    }
    row
}

pub(super) fn validate(meta: &Value, data: &Value, q: &Query) -> Result<()> {
    let Some(limit) = meta.get("inline_pages") else {
        ensure!(
            meta["fetch_attribution"] != ATTRIBUTION
                && data.get("inline").is_none()
                && meta.get("inline_budget").is_none(),
            "missing inline page budget"
        );
        return Ok(());
    };
    let limit = limit.as_u64().context("missing inline page count")? as usize;
    let k = meta["top_k"].as_u64().context("missing top_k")? as usize;
    let budget = meta["fetch_tokens"]
        .as_u64()
        .context("missing inline token budget")?;
    let measured = meta.get("inline_budget").is_some();
    let mut row: Row = serde_json::from_value(data.clone()).context("invalid single-call row")?;
    ensure!(
        (1..=3).contains(&limit)
            && (1..=20).contains(&k)
            && meta["engines"] == json!(["pirgano"])
            && meta["fetch_attribution"] == ATTRIBUTION
            && meta["fetches"] == 0
            && meta["fixed_fetches"] == false
            && (200..=20000).contains(&budget)
            && (!measured || meta["inline_budget"] == BUDGET)
            && row.calls == 1
            && row.results.len() <= k
            && row.time_s >= 0.
            && row.results.iter().all(|h| !h.url.trim().is_empty())
            && row.fetched.iter().all(|p| !p.url.trim().is_empty()
                && p.requested_url.is_none()
                && !p.text.trim().is_empty()
                && !p.recording_truncated),
        "invalid single-call budget or evidence"
    );
    if let Some(info) = &row.inline {
        ensure!(
            row.errors.is_empty()
                && row.warnings.is_some()
                && info.returned_pages <= limit
                && info.unfocused_pages <= info.returned_pages
                && info.returned_pages - info.unfocused_pages == row.fetched.len()
                && (info.returned_pages == 0 || !row.results.is_empty())
                && info.response_bytes > 0
                && info.response_bytes >= row.fetched.iter().map(|p| p.text.len()).sum::<usize>(),
            "invalid inline accounting"
        );
        check_usage(info, &row.fetched, budget as usize, measured)?;
    } else {
        ensure!(
            row.errors.len() == 1
                && row.errors[0].starts_with("search:")
                && row.tokens == 0
                && row.results.is_empty()
                && row.fetched.is_empty(),
            "missing inline response"
        );
    }
    let proof = row.evidence_at.take();
    select(&mut row, q);
    ensure!(row.evidence_at == proof, "first inline match changed");
    Ok(())
}

#[derive(Default, serde::Serialize)]
struct Counts {
    queries: usize,
    tool_errors: usize,
    empty_results: usize,
    with_warnings: usize,
    pages_returned: usize,
    unfocused_pages: usize,
    queries_by_returned_pages: [usize; 4],
    response_bytes: u64,
    preview_candidate: usize,
    page_candidate: usize,
    page_only: usize,
    any_candidate: usize,
    first_candidate: usize,
}

impl Counts {
    fn add(&mut self, row: &Value, preview: bool, body: bool, first: bool) {
        self.queries += 1;
        if let Some(info) = row.get("inline").filter(|v| v.is_object()) {
            let pages = info["returned_pages"].as_u64().unwrap() as usize;
            self.pages_returned += pages;
            self.queries_by_returned_pages[pages] += 1;
            self.unfocused_pages += info["unfocused_pages"].as_u64().unwrap() as usize;
            self.response_bytes += info["response_bytes"].as_u64().unwrap();
            self.empty_results += usize::from(row["results"].as_array().unwrap().is_empty());
            self.with_warnings += usize::from(!row["warnings"].as_array().unwrap().is_empty());
        } else {
            self.tool_errors += 1;
        }
        self.preview_candidate += usize::from(preview);
        self.page_candidate += usize::from(body);
        self.page_only += usize::from(body && !preview);
        self.any_candidate += usize::from(preview || body);
        self.first_candidate += usize::from(first);
    }
}

/// Both views use exactly the same reply. Removing one source type must
/// also clear the recorded match or the audit stays pinned to that source.
pub(super) fn report(
    meta: &Value,
    rows: &[Value],
    qs: &HashMap<String, Query>,
    original: &Value,
) -> Result<Value> {
    let view = |field: &str| {
        let filtered: Vec<_> = rows
            .iter()
            .map(|r| {
                json!({
                    "qid":r["qid"],"engine":r["engine"],(field):r[field]
                })
            })
            .collect();
        audit(&filtered, qs)["cases"].take()
    };
    let previews = view("results");
    let pages = view("fetched");
    let mut total = Counts::default();
    let mut lang = BTreeMap::<&str, Counts>::new();
    let mut category = BTreeMap::<&str, Counts>::new();
    let mut groups = BTreeMap::<i64, (i32, usize)>::new();
    let mut stable = Counts::default();
    for (i, r) in rows.iter().enumerate() {
        let selected = &original["cases"][i];
        let q = &qs[r["qid"].as_str().context("missing query")?];
        ensure!(
            [selected, &previews[i], &pages[i]]
                .iter()
                .all(|c| c["qid"] == q.id),
            "incomplete inline audit"
        );
        let preview = previews[i]["status"] == "candidate";
        let page = pages[i]["status"] == "candidate";
        let first = selected["recorded_match"] == true && selected["status"] == "candidate";
        ensure!(
            (preview || page)
                == (selected["status"] == "candidate" || selected["alternative"].is_object()),
            "inconsistent inline audit"
        );
        total.add(r, preview, page, first);
        lang.entry(&q.lang)
            .or_default()
            .add(r, preview, page, first);
        category
            .entry(&q.cat)
            .or_default()
            .add(r, preview, page, first);
        if !q.fresh && !crate::dataset::FRESH_CATEGORIES.contains(&q.cat.as_str()) {
            stable.add(r, preview, page, first);
        }
        let count = groups.entry(q.intent).or_default();
        count.0 += i32::from(page && !preview);
        count.1 += 1;
    }
    let seed = meta["seed"].as_i64().context("missing seed")?;
    let ci = if groups.len() < 2 {
        None
    } else {
        paired_rate_interval(&groups.values().copied().collect::<Vec<_>>(), seed)
    };
    Ok(
        json!({"all":total,"by_language":lang,"by_category":category,"excluding_news_and_releases":stable,
        "intents":groups.len(),"page_only_rate":total.page_only as f64/rows.len() as f64,
        "ci95_by_intent":ci,"fetch_top":meta["inline_pages"],"max_tokens":meta["fetch_tokens"],
        "without_page_metadata": sensitivity::report(rows,qs,&previews,&pages)?,
        "scope":"one_web_search_same_response","report_sha256":report_hash(),
        "collector_sha256":meta["collector_sha256"],"budget_check":meta.get("inline_budget").cloned().unwrap_or(json!("retained_bodies_only"))}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset::suite;

    fn question() -> Query {
        suite(false)
            .queries
            .into_iter()
            .find(|q| q.id == "006-en")
            .unwrap()
    }

    fn budget() -> Value {
        json!({"engines":["pirgano"],"fetches":0,"fixed_fetches":false,"top_k":8,"fetch_tokens":4000,
            "seed":290,"inline_pages":2,"fetch_attribution":ATTRIBUTION,"inline_budget":BUDGET})
    }

    #[test]
    fn warnings_and_unfocused_bodies_never_supply_inline_evidence() -> Result<()> {
        let q = question();
        let body = "429 Too Many Requests";
        let mut reply = json!({"results":[{"url":"https://x.example/a","title":"Status","snippet":"Example"}],
            "warnings":[body],"pages":[{"url":"https://x.example/b","title":body,"content":"Unknown"},
            {"url":"https://x.example/c","focus_matched":false,"content":body}]});
        let mut row = fresh_row("pirgano", &q);
        row.calls = 1;
        accept(&mut row, &reply.to_string(), 8, 2, 4000)?;
        select(&mut row, &q);
        assert!(row.evidence_at.is_none());
        assert_eq!(row.fetched.len(), 1);
        assert!(validate(&budget(), &row.to_value(), &q).is_ok());
        // Retain both sources when both match. Only one query can gain credit.
        reply["results"][0]["snippet"] = json!(body);
        reply["pages"][0]["content"] = json!(body);
        accept(&mut row, &reply.to_string(), 8, 2, 4000)?;
        select(&mut row, &q);
        let rows = [row.to_value()];
        assert_eq!(rows[0]["evidence_at"]["via"], "snippet");
        let qs = HashMap::from([(q.id.clone(), q)]);
        let result = report(&budget(), &rows, &qs, &audit(&rows, &qs))?;
        let counts = &result["all"];
        assert_eq!(counts["any_candidate"], 1);
        assert_eq!(counts["page_candidate"], 1);
        assert_eq!(counts["page_only"], 0);
        Ok(())
    }

    #[test]
    fn report_separates_page_metadata_from_matching_prose() -> Result<()> {
        let q = question();
        let reply = |body: &str| {
            json!({"engine":"pirgano","qid":q.id,
                "results":[],"fetched":[{"url":"https://example.org/page","text":body}]})
        };
        let header = "[Source: example.org | Title: HTTP 429 Too Many Requests | Section: Detail]";
        let link = "[Too many requests](https://example.org/HTTP-429)";
        for (text, lost) in [
            (
                format!("Introduction\n\n---\n\n{header}\nNothing specific."),
                1,
            ),
            (link.to_string(), 1),
            (
                "[Source: example.org | Title: Status | Section: HTTP 429 Too Many Requests]"
                    .to_string(),
                1,
            ),
            (
                format!("{header}\n[HTTP 429 Too Many Requests](https://example.org/a_(b))"),
                0,
            ),
        ] {
            let rows = [reply(&text)];
            let qs = HashMap::from([(q.id.clone(), q.clone())]);
            let result = report(&budget(), &rows, &qs, &audit(&rows, &qs))?;
            assert_eq!(result["all"]["page_only"], 1);
            let filtered = &result["without_page_metadata"];
            assert_eq!(filtered["all"]["lost"], lost);
            let heading = text.contains("Section: HTTP");
            assert_eq!(
                filtered["keeping_section_text"]["lost"],
                if heading { 0 } else { lost }
            );
            assert_eq!(filtered["all"]["page_only"], 1 - lost);
            assert_eq!(filtered["by_language"]["en"], filtered["all"]);
            assert_eq!(result["all"]["any_candidate"], 1);
        }
        Ok(())
    }

    #[test]
    fn live_and_saved_bodies_obey_the_actual_split_before_focus_filtering() -> Result<()> {
        let q = question();
        let mut row = fresh_row("pirgano", &q);
        row.calls = 1;
        let mut meta = budget();
        meta["fetch_tokens"] = json!(201);
        let mut reply = json!({"results":[{"title":"Test","url":"https://a.example","snippet":"t"}],
          "pages":[{"url":"https://a.example","focus_matched":false,"content":"水".repeat(404)},
            {"url":"https://b.example","content":"é".repeat(400)}]});
        assert_eq!(page_tokens(&"a ".repeat(77)), 101);
        assert_eq!(share(20_000, 0, 1), 1800);
        accept(&mut row, &reply.to_string(), 8, 2, 201)?;
        validate(&meta, &row.to_value(), &q)?;
        let mut oversized = row.to_value();
        oversized["inline"]["response_bytes"] = json!(200_000);
        oversized["fetched"][0]["text"] = json!("x".repeat(100_000));
        assert!(validate(&meta, &oversized, &q).is_err());
        oversized["inline"]
            .as_object_mut()
            .unwrap()
            .remove("page_usage");
        assert!(validate(&meta, &oversized, &q).is_err());
        meta.as_object_mut().unwrap().remove("inline_budget");
        assert!(validate(&meta, &oversized, &q).is_err());
        oversized["fetched"] = row.to_value()["fetched"].take();
        validate(&meta, &oversized, &q)?;
        let mut changed = row.to_value();
        changed["inline"]["page_usage"][1]["tokens"] = json!(101);
        assert!(validate(&budget(), &changed, &q).is_err());
        reply["pages"][1]["content"] = json!("a ".repeat(77));
        assert!(accept(&mut row, &reply.to_string(), 8, 2, 201).is_err());
        reply["pages"][1]["content"] = json!("ok");
        reply["pages"][0]["content"] = json!("x".repeat(405));
        assert!(accept(&mut row, &reply.to_string(), 8, 2, 201).is_err());
        Ok(())
    }

    #[test]
    fn malformed_success_is_not_an_empty_reply_or_a_page() -> Result<()> {
        let q = question();
        let mut row = fresh_row("pirgano", &q);
        row.calls = 1;
        for bad in [
            json!({}),
            json!({"error":"blocked","results":[]}),
            json!({"results":[{}]}),
            json!({"results":[],"pages":[{"url":"https://x.example","content":"unexpected"}]}),
            json!({"results":[{"url":"https://x.example","title":"Test","snippet":"t"}],
              "pages":[{"url":"a","content":"body"},{"url":"b","content":"body"}]}),
        ] {
            assert!(accept(&mut row, &bad.to_string(), 8, 1, 4000).is_err());
            assert!(row.inline.is_none());
        }
        let qs = HashMap::from([(q.id.clone(), q.clone())]);
        row.errors.push("search: timeout".into());
        validate(&budget(), &row.to_value(), &q)?;
        let rows = [row.to_value()];
        let result = report(&budget(), &rows, &qs, &audit(&rows, &qs))?;
        assert_eq!(result["all"]["queries"], 1);
        assert_eq!(result["all"]["empty_results"], 0);
        assert_eq!(result["all"]["tool_errors"], 1);
        assert_eq!(
            result["all"]["queries_by_returned_pages"],
            json!([0, 0, 0, 0])
        );
        row.errors.clear();
        accept(&mut row, r#"{"results":[]}"#, 8, 2, 4000)?;
        let rows = [row.to_value()];
        let result = report(&budget(), &rows, &qs, &audit(&rows, &qs))?;
        assert_eq!(result["all"]["empty_results"], 1);
        assert_eq!(
            result["all"]["queries_by_returned_pages"],
            json!([1, 0, 0, 0])
        );
        assert!(result["ci95_by_intent"].is_null());
        Ok(())
    }
}
