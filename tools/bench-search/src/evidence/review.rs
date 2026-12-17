//! Read-only inspection of a completed run. The default output contains
//! coordinates into the stored text. Only --show-text echoes source material.
mod depth;
pub use depth::depth;

use super::{RULES, Rule, Support, audit_row, inside_number, normalized, scorer_hash, whitespace};
use crate::{
    agents::read_capture,
    text::{fold, fold_pattern},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, ops::Range, path::Path};

fn sha(text: &str) -> String {
    format!("{:x}", Sha256::digest(text))
}

// Convert offsets in the folded search string back into bytes of the exact
// recorded field. A character can disappear or expand into several letters.
// Verify the mapping against the scorer before exposing coordinates.
fn original_range(
    raw: &str,
    folded: &str,
    span: Range<usize>,
    context_rule: bool,
) -> Result<Range<usize>> {
    ensure!(
        span.start < span.end && span.end <= folded.len(),
        "invalid matching range"
    );
    let mut produced = String::new();
    let mut first = None;
    let mut last = None;
    let mut gap: Option<(usize, usize, char)> = None;
    for (offset, ch) in raw.char_indices() {
        let next = offset + ch.len_utf8();
        if last == Some(offset) && unicode_normalization::char::canonical_combining_class(ch) != 0 {
            last = Some(next);
        }
        for c in fold(&ch.to_string()).chars() {
            if context_rule && matches!(c, '*' | '\x60') {
                continue;
            }
            if context_rule && c.is_whitespace() {
                if !produced.is_empty() {
                    let pending = gap.get_or_insert((offset, next, whitespace(c)));
                    pending.1 = next;
                    if whitespace(c) == '\n' {
                        pending.2 = '\n';
                    }
                }
                continue;
            }
            if let Some((from, until, separator)) = gap.take() {
                if produced.len() == span.start {
                    first = Some(from);
                }
                produced.push(separator);
                if produced.len() == span.end {
                    last = Some(until);
                }
            }
            if produced.len() == span.start {
                first = Some(offset);
            }
            produced.push(c);
            if produced.len() == span.end {
                last = Some(next);
            }
        }
    }
    ensure!(
        produced == folded,
        "source normalization differs from scorer"
    );
    let start = first.context("unmapped start")?;
    let end = last.context("unmapped end")?;
    ensure!(start < end, "empty source span");
    Ok(start..end)
}

fn locate(raw: &str, rule: &Rule, show: bool) -> Result<Value> {
    let folded = normalized(raw);
    let (support, count, span) = rule.trace(&folded);
    let mut out = json!({"source_sha256":sha(raw),"matched_groups":count,"required_groups":rule.groups.len()});
    let Some(span) = span else {
        return Ok(out);
    };
    let Range { start, end } = original_range(raw, &folded, span, true)?;
    out["match"] = json!({
        "kind":if support==Support::Candidate {"rule_window"} else {"single_term"},
        "start_byte":start,"end_byte":end,"sha256":sha(&raw[start..end])
    });
    if show {
        // Preserve the saved text, including newlines and accents. Keep the
        // preview short even if the matched window contains a long whitespace run.
        let left = raw[..start]
            .char_indices()
            .rev()
            .nth(119)
            .map_or(0, |(i, _)| i);
        let right = end
            + raw[end..]
                .char_indices()
                .nth(160)
                .map_or(raw.len() - end, |(i, _)| i);
        let stop = raw[left..right]
            .char_indices()
            .nth(1100)
            .map_or(right, |(i, _)| left + i);
        out["excerpt"] = json!({"start_byte":left, "end_byte":stop,"text":&raw[left..stop],
            "match_clipped":stop<end});
    }
    Ok(out)
}

// Expose the first occurrence of each group used by the original stop rule.
// This explains a recorded result even when the contextual check rejected it.
fn legacy(raw: &str, expressions: &[String], show: bool) -> Result<Value> {
    let folded = fold(raw);
    let mut groups = Vec::new();
    for (i, expression) in expressions.iter().enumerate() {
        let pattern = fancy_regex::Regex::new(&fold_pattern(expression))?;
        let mut group = json!({"group":i+1, "found":false});
        if let Ok(Some(m)) = pattern.find(&folded) {
            if m.start() == m.end() {
                groups.push(json!({"group":i+1, "found":true, "empty":true}));
                continue;
            }
            let Range { start, end } = original_range(raw, &folded, m.start()..m.end(), false)?;
            group = json!({"group":i+1,"found":true, "start_byte":start,"end_byte":end,
                "sha256":sha(&raw[start..end]),"inside_number":inside_number(&folded,m.start(),m.end())});
            if show {
                let left = raw[..start]
                    .char_indices()
                    .rev()
                    .nth(31)
                    .map_or(0, |(i, _)| i);
                let right = raw[left..]
                    .char_indices()
                    .nth(96)
                    .map_or(raw.len(), |(i, _)| left + i);
                group["excerpt"] =
                    json!({"start_byte":left,"end_byte":right,"text":&raw[left..right]});
            }
        }
        groups.push(group);
    }
    Ok(Value::Array(groups))
}

fn source(
    row: &Value,
    reference: &Value,
    rule: &Rule,
    show: bool,
    expressions: &[String],
) -> Result<Value> {
    let index = reference["source_index"]
        .as_u64()
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| usize::try_from(i).ok())
        .context("invalid source index")?;
    let field = match reference["via"].as_str() {
        Some("fetch") => "fetched",
        Some("snippet") => "results",
        _ => anyhow::bail!("unknown source type"),
    };
    let item = &row[field][index];
    let url = item["url"].as_str().context("missing source")?;
    let raw = if field == "fetched" {
        item["text"]
            .as_str()
            .context("missing saved text")?
            .to_owned()
    } else {
        format!(
            "{}\n{}",
            item["title"].as_str().unwrap_or_default(),
            item["snippet"].as_str().unwrap_or_default()
        )
    };
    let mut data = locate(&raw, rule, show)?;
    if field == "fetched" {
        data["field"] = json!("fetched.text");
    } else {
        data["field"] = json!("results.title+LF+snippet");
        data["title_bytes"] = json!(item["title"].as_str().unwrap_or_default().len());
    }
    if reference["recorded_match"] == true {
        data["legacy_groups"] = legacy(&raw, expressions, show)?;
    }
    data["via"] = reference["via"].clone();
    data["source_index"] = json!(index + 1);
    data["host"] = json!(
        url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
    );
    data["recording_truncated"] = json!(item["recording_truncated"] == true);
    Ok(data)
}

/// First contextual source in presentation order, irrespective of the
/// historical stop rule. Only call this on a copy or on an owned capture.
pub(crate) fn first_context_source(
    row: &mut Value,
    q: &crate::dataset::Query,
) -> Result<Option<Value>> {
    row["evidence_at"] = Value::Null;
    let case = audit_row(row, q).context("unknown audit rule")?;
    if case["status"] != "candidate" {
        return Ok(None);
    }
    let (key, _) = q.id.split_once('-').context("unknown query")?;
    Ok(Some(source(row, &case, &RULES[key], true, &q.evidence)?))
}

pub fn inspect(run: &Path, ids: &[String], engine: &str, show: bool) -> Result<Value> {
    let capture = read_capture(run)?;
    let saved: Value = serde_json::from_slice(&fs::read(run.join("summary.json"))?)?;
    let audit = &saved["evidence_audit"];
    ensure!(
        audit["rows_sha256"] == capture.rows_sha256 && audit["meta_sha256"] == capture.meta_sha256,
        "stale or incomplete summary, rerun agents --report on a copy"
    );
    let recorded = audit["cases"]
        .as_array()
        .context("missing evidence audit")?;
    let mut cases = Vec::new();
    let mut seen = HashSet::new();
    ensure!(!ids.is_empty(), "supply at least one query ID");
    for id in ids {
        ensure!(seen.insert(id), "duplicate query ID");
        let row = capture
            .rows
            .iter()
            .find(|r| r["qid"] == *id && r["engine"] == engine)
            .context("query or engine absent from run")?;
        let q = &capture.queries[id];
        let mut case = audit_row(row, q).context("unknown audit rule")?;
        // A scorer refactor can leave every decision intact. Permit inspection
        // across versions only if the selected case (including its source) agrees.
        let mut matches = recorded
            .iter()
            .filter(|c| c["qid"] == *id && c["engine"] == engine);
        ensure!(
            matches.next() == Some(&case) && matches.next().is_none(),
            "changed verdict or source, rerun agents --report on a copy"
        );
        let rule = &RULES[id.split_once('-').unwrap().0];
        case.as_object_mut().unwrap().remove("url");
        if case["source_index"].is_number() {
            case["source"] = source(row, &case, rule, show, &q.evidence)?;
        }
        if case["alternative"].is_object() {
            case["alternative"] = source(row, &case["alternative"], rule, show, &q.evidence)?;
        }
        if show {
            case["query"] = json!(q.query);
        }
        cases.push(case);
    }
    Ok(
        json!({"rows_sha256":capture.rows_sha256,"recorded_scorer_sha256":audit["scorer_sha256"],
        "scorer_sha256":scorer_hash(),"cases":cases}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_bytes_survive_normalization_and_collapsed_whitespace() {
        let raw = "📍 日本 Straße *RÉDis*\n     puerto `6379`.";
        let out = locate(raw, &RULES["017"], true).unwrap();
        let matched = &out["match"];
        let bytes = &raw[matched["start_byte"].as_u64().unwrap() as usize
            ..matched["end_byte"].as_u64().unwrap() as usize];
        assert_eq!(bytes, "RÉDis*\n     puerto `6379");
        assert_eq!(sha(bytes), matched["sha256"]);
        assert_eq!(matched["kind"], "rule_window");
        assert_eq!(out["excerpt"]["text"], raw);
        let f = normalized(raw);
        let ss = f.find("ss").unwrap();
        assert_eq!(
            &raw[original_range(raw, &f, ss..ss + 2, true).unwrap()],
            "ß"
        );
        assert!(original_range(raw, "unrelated", 0..4, true).is_err());
    }
    #[test]
    fn combining_marks_and_internal_spaces_map_back_to_the_original_scalar() {
        let raw = "Cafe\u{301} y té";
        assert_eq!(
            &raw[original_range(raw, &normalized(raw), 0..4, true).unwrap()],
            "Cafe\u{301}"
        );
        let raw = "\u{fdfa}";
        let text = normalized(raw);
        let space = text.find(' ').unwrap();
        assert_eq!(
            &raw[original_range(raw, &text, space..space + 1, true).unwrap()],
            raw
        );
    }
    #[test]
    fn inspection_identifies_the_exact_text_fields() {
        let row = json!({"results":[{"title":"日本 ☕","url":"https://example.org","snippet":"Redis port 6379"}],
                       "fetched":[{"url":"https://example.org","text":"Redis port 6379"}]});
        let inspect = |via| {
            source(
                &row,
                &json!({"source_index":1,"via":via}),
                &RULES["017"],
                false,
                &[],
            )
            .unwrap()
        };
        let snippet = inspect("snippet");
        assert_eq!(snippet["title_bytes"], "日本 ☕".len());
        assert_eq!(snippet["source_sha256"], sha("日本 ☕\nRedis port 6379"));
        assert_eq!(inspect("fetch")["field"], "fetched.text");
    }
    #[test]
    fn legacy_matching_reports_numeric_substrings_and_original_unicode() {
        let text = "東京 port: 36379 | port: 6379";
        let rows = legacy(
            text,
            &["6379".to_string(), "東京".to_string(), "absent".to_string()],
            true,
        )
        .unwrap();
        assert_eq!(rows[0]["inside_number"], true);
        assert_eq!(rows[0]["start_byte"], text.find("6379").unwrap());
        assert_eq!(rows[1]["sha256"], sha("東京"));
        assert_eq!(rows[2]["found"], false);
        assert!(
            !legacy(text, &["port".to_string()], false)
                .unwrap()
                .to_string()
                .contains("東京")
        );
    }
    #[test]
    fn single_match_does_not_assert_context_and_unbounded_spaces_are_clipped() {
        let partial = locate("redis port 36379", &RULES["017"], true).unwrap();
        assert_eq!(partial["match"]["kind"], "single_term");
        assert!(
            locate("unrelated", &RULES["017"], true)
                .unwrap()
                .get("match")
                .is_none()
        );
        let raw = format!("redis port{}6379", " ".repeat(12000));
        let out = locate(&raw, &RULES["017"], true).unwrap();
        assert_eq!(out["excerpt"]["match_clipped"], true);
        assert_eq!(out["excerpt"]["text"].as_str().unwrap().len(), 1100);
        assert_eq!(out["match"]["end_byte"], raw.len());
    }
}
