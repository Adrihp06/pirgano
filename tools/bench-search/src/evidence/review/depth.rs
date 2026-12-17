//! Counterfactual coverage at each read limit. The collector fetches distinct
//! URLs in rank order but stores only successful pages in "fetched".
use super::{audit_row, read_capture};
use crate::evidence::audit;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
};

#[derive(Default, Serialize)]
struct Step {
    budget: usize,
    attempts: usize,
    reads: usize,
    failed_attempts: usize,
    failure_labels: BTreeMap<&'static str, usize>,
    any_candidate: usize,
    added_candidates: usize,
    page_candidate: usize,
    listed_page_candidate: usize,
}

// Labels describe the visible tool error, not its root cause. Do not copy
// provider messages (possibly containing a URL) into the aggregate report.
fn failure_label(message: &str) -> &'static str {
    let message = message
        .split_whitespace()
        .filter(|w| !w.contains("://"))
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    if message.contains("robotsdisallowed") || message.contains("disallowed by robots.txt") {
        "robots_disallowed"
    } else if message.contains("could not verify robots.txt") {
        "robots_unavailable"
    } else if message.contains("timeout") || message.contains("timed out") {
        "timeout"
    } else if message.contains("server exited") {
        "server_exited"
    } else if message.contains("http 429") {
        "rate_limited"
    } else if message.contains("http 403") {
        "forbidden"
    } else if message.contains("http 404") {
        "not_found"
    } else {
        "other"
    }
}

// Match by *requested* URL, since a redirect may change the URL of the
// evidence. Reconstruct gaps, including failures before the first success.
fn slots(row: &Value, limit: usize) -> Result<Vec<Option<&Value>>> {
    let hits = row["results"]
        .as_array()
        .context("missing search results")?;
    let pages = row["fetched"].as_array().context("missing fetched pages")?;
    let errors = row["errors"].as_array().context("missing errors")?;
    let mut seen = HashSet::new();
    let mut slots = Vec::new();
    let mut pages = pages.iter().peekable();
    for hit in hits {
        if slots.len() == limit {
            break;
        }
        // The live collector also spends an attempt on a malformed empty URL.
        let url = hit["url"].as_str().context("missing result URL")?;
        if !seen.insert(url) {
            continue;
        }
        slots
            .push(pages.next_if(|p| {
                !url.is_empty() && p.get("requested_url").unwrap_or(&p["url"]) == url
            }));
    }
    let failed = slots.iter().filter(|s| s.is_none()).count();
    let fetch_errors = errors
        .iter()
        .filter(|s| s.as_str().is_some_and(|s| s.starts_with("fetch:")))
        .count();
    let search_errors = errors
        .iter()
        .filter(|s| s.as_str().is_some_and(|s| s.starts_with("search:")))
        .count();
    ensure!(
        pages.next().is_none()
            && row["calls"] == slots.len() + 1
            && failed == fetch_errors
            && fetch_errors + search_errors == errors.len()
            && (search_errors == 0 || (search_errors == 1 && hits.is_empty())),
        "inconsistent fetch order, error counts or read budget"
    );
    // The first selected page carries an independent count of actual tool
    // calls. A failure before it must shift its rank, even after a redirect.
    let proof = &row["evidence_at"];
    if proof["via"] == "fetch" {
        let index = proof["source_index"]
            .as_u64()
            .and_then(|i| i.checked_sub(1))
            .context("missing selected page position")?;
        let (attempt, page) = slots
            .iter()
            .enumerate()
            .filter_map(|(i, page)| page.map(|p| (i, p)))
            .nth(usize::try_from(index)?)
            .context("selected page is absent")?;
        ensure!(
            proof["calls"] == attempt + 2 && proof["url"] == page["url"],
            "selected page and attempt disagree"
        );
    }
    Ok(slots)
}

pub fn depth(run: &Path, engine: &str) -> Result<Value> {
    let capture = read_capture(run)?;
    let meta = &capture.meta;
    ensure!(
        meta["fixed_fetches"] == true && meta["fetch_attribution"] == "returned_url_v1",
        "depth requires a complete --fixed-fetches run with requested URL attribution"
    );
    let limit = usize::try_from(meta["fetches"].as_u64().context("missing fetch limit")?)?;
    let saved: Value = serde_json::from_slice(&fs::read(run.join("summary.json"))?)?;
    let mut verified = audit(&capture.rows, &capture.queries);
    verified["rows_sha256"] = json!(capture.rows_sha256);
    verified["meta_sha256"] = json!(capture.meta_sha256);
    ensure!(
        verified == saved["evidence_audit"],
        "stale or changed audit, rerun agents --report on a copy"
    );

    let rows = capture
        .rows
        .iter()
        .filter(|row| row["engine"] == engine)
        .map(|r| Ok((r, slots(r, limit)?)))
        .collect::<Result<Vec<_>>>()?;
    let last = rows
        .iter()
        .map(|(_, slots)| slots.len())
        .max()
        .context("engine absent")?;
    let mut curve: Vec<_> = (0..=last)
        .map(|budget| Step {
            budget,
            ..Step::default()
        })
        .collect();
    for (row, slots) in &rows {
        let q = &capture.queries[row["qid"].as_str().context("missing query ID")?];
        // Omit evidence_at so every source can qualify independently. Never
        // combine two excerpts or change the score of the recorded evidence.
        let snippets = audit_row(&json!({"qid":q.id,"results":row["results"]}), q)
            .context("missing query rule")?;
        let mut any = snippets["status"] == "candidate";
        let mut has_page = false;
        let mut listed = false;
        let mut errors = row["errors"]
            .as_array()
            .context("missing errors")?
            .iter()
            .filter_map(|s| s.as_str()?.strip_prefix("fetch:"));
        let mut failures = Vec::new();
        for step in &mut curve {
            if step.budget > 0
                && let Some(slot) = slots.get(step.budget - 1)
            {
                if let Some(page) = slot {
                    ensure!(
                        page["url"].as_str().is_some_and(|u| !u.is_empty())
                            && page["text"].is_string(),
                        "invalid recorded page"
                    );
                    let case = audit_row(&json!({"qid":q.id,"fetched":[page]}), q)
                        .context("missing page rule")?;
                    if case["status"] == "candidate" {
                        has_page = true;
                        listed |= case["listed_domain"] == true;
                        any = true;
                    }
                } else {
                    failures.push(failure_label(
                        errors.next().context("missing failed attempt")?,
                    ));
                }
            }
            step.attempts += slots.len().min(step.budget);
            step.failed_attempts += failures.len();
            for label in &failures {
                *step.failure_labels.entry(*label).or_default() += 1;
            }
            step.any_candidate += usize::from(any);
            step.page_candidate += usize::from(has_page);
            step.listed_page_candidate += usize::from(listed);
        }
    }
    let mut previous = 0;
    for step in &mut curve {
        step.reads = step.attempts - step.failed_attempts;
        step.added_candidates = step.any_candidate - previous;
        previous = step.any_candidate;
    }
    ensure!(
        verified["by_engine"][engine]["all"]["any_candidate"] == previous,
        "coverage does not reproduce the full audit"
    );
    Ok(
        json!({"engine":engine, "queries": rows.len(), "limit":limit, "curve":curve,
        "depth_sha256":format!("{:x}", Sha256::digest(include_bytes!("depth.rs"))),
        "fixed_fetches":true, "fetch_attribution":meta["fetch_attribution"],
        "domain_basis":if engine=="pirgano" {"returned_or_requested_url"} else {"requested_url"},
        "fetch_tokens":meta["fetch_tokens"],"top_k":meta["top_k"],"collector_sha256":meta["collector_sha256"],
        "rows_sha256":capture.rows_sha256,"meta_sha256":capture.meta_sha256,
        "rules_sha256":verified["rules_sha256"],"scorer_sha256":verified["scorer_sha256"],
        "audit_version":verified["version"]}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_to_failed_result_keeps_its_original_slot() {
        let mut row = json!({"results":[{"url":"a"},{"url":"b"},{"url":"c"}],
            "fetched":[{"url":"a","requested_url":"b","text":"ok"}],
            "calls":4,"errors":["fetch: timeout","fetch: 403"],
            "evidence_at":{"via":"fetch","url":"a","source_index":1,"calls":3}});
        let slots = slots(&row, 3).unwrap();
        assert_eq!(slots, vec![None, Some(&row["fetched"][0]), None]);
        row["fetched"][0]
            .as_object_mut()
            .unwrap()
            .remove("requested_url");
        assert!(super::slots(&row, 3).is_err());
    }

    #[test]
    fn all_failed_attempts_still_consume_slots() {
        let mut row = json!({"results":[{"url":""},{"url":"a"},{"url":"a"}],
            "fetched":[],"calls":3,"errors":["fetch: bad URL","fetch: timeout"]});
        assert_eq!(slots(&row, 2).unwrap(), vec![None, None]);
        row["errors"] = json!(["fetch: bad URL"]);
        assert!(slots(&row, 2).is_err());
    }
}
