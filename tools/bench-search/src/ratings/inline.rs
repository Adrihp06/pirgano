//! Two views of one response. Review one passage per question and language.
//! A matching preview always retains priority, even when a page is clearer.
use super::{Packet, read_capture};
use crate::evidence::{audit, review::first_context_source};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const SELECTION: &str = "first_context_preview_then_page_v1";

pub fn review(run: &Path, seed: u64, show: bool, ratings: &[PathBuf]) -> Result<Value> {
    let mut capture = read_capture(run)?;
    ensure!(
        capture.meta["inline_pages"].is_number(),
        "expected an agents --inline-pages run"
    );
    let saved: Value = serde_json::from_slice(&fs::read(run.join("summary.json"))?)?;
    let recorded = &saved["evidence_audit"];
    let result = audit(&capture.rows, &capture.queries);
    ensure!(
        recorded["rows_sha256"] == capture.rows_sha256
            && recorded["meta_sha256"] == capture.meta_sha256
            && ["cases", "rules_sha256", "scorer_sha256"]
                .iter()
                .all(|&k| recorded[k] == result[k]),
        "stale or incompatible audit, rerun agents --report on a copy"
    );
    let source = json!({"rows_sha256":capture.rows_sha256, "meta_sha256":capture.meta_sha256,
        "scorer_sha256":result["scorer_sha256"],"rules_sha256":result["rules_sha256"],
        "selection":SELECTION});
    let mut packet = Packet::default();
    for view in ["previews", "previews_and_pages"] {
        packet.sources.push(json!({"view":view,"capture":source}));
    }
    let mut intents = BTreeSet::new();
    let (mut preview, mut total) = (0usize, 0usize);
    for row in &mut capture.rows {
        let q = &capture.queries[row["qid"].as_str().context("missing query")?];
        intents.insert(q.intent);
        packet
            .locales
            .insert(q.id.clone(), (q.intent.try_into()?, q.lang.clone()));
        packet.links.entry(q.id.clone()).or_default();
        let Some(chosen) = first_context_source(row, q)? else {
            continue;
        };
        let excerpt = &chosen["excerpt"];
        let text = excerpt["text"].as_str().context("missing excerpt")?;
        ensure!(!text.trim().is_empty(), "empty excerpt");
        let card =
            json!({"query":q.query, "excerpt":text, "match_clipped":excerpt["match_clipped"]});
        if chosen["via"] == "snippet" {
            packet.link(&q.id, 0, seed, card.clone());
            preview += 1;
        }
        packet.link(&q.id, 1, seed, card);
        total += 1;
    }
    let counts = &saved["inline_pages"]["all"];
    ensure!(
        counts["queries"] == packet.links.len()
            && counts["preview_candidate"] == preview
            && counts["any_candidate"] == total
            && counts["page_only"] == total - preview,
        "inline review disagrees with saved counts"
    );
    let mut out = packet.emit(seed, show, ratings)?;
    out["queries"] = json!(packet.links.len());
    out["intents"] = json!(intents.len());
    out["selection"] = json!(SELECTION);
    Ok(out)
}
