//! Offline analysis of two separate collections per executable. Keep all
//! languages and repetitions of an intent in the same bootstrap draw.
use super::{V, bootstrap, candidate, compatible, intent, language, load};
use anyhow::{Context, Result, ensure};
use chrono::NaiveDateTime;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

type Capture<'a> = (&'a V, &'a [V]);
type Four<'a> = [&'a V; 4];

// The collector records local time without an offset. This describes the
// schedule on a single machine. It cannot establish that the requests did
// not overlap or that two hosts' clocks agree.
fn timing(starts: [i64; 4], resumed: bool, unknown_history: bool) -> V {
    let mut order = [0usize, 1, 2, 3];
    order.sort_by_key(|&i| starts[i]);
    let counterbalanced = matches!(
        order,
        [0, 1, 3, 2] | [1, 0, 2, 3] | [3, 2, 0, 1] | [2, 3, 1, 0]
    );
    let before = starts[0].abs_diff(starts[2]);
    let after = starts[1].abs_diff(starts[3]);
    let mut warnings = Vec::new();
    if !counterbalanced {
        warnings.push("order_not_counterbalanced");
    }
    if before.max(after) > before.min(after).saturating_mul(2) {
        warnings.push("unequal_repeat_intervals");
    }
    if resumed {
        warnings.push("resumed_collection");
    }
    if unknown_history {
        warnings.push("resume_history_unavailable");
    }
    json!({
        "order":order.map(|i| ["before_1","after_1","before_2","after_2"][i]),
        "counterbalanced":counterbalanced,
        "repeat_gap_seconds":{"before":before,"after":after},
        "warnings":warnings
    })
}

pub(super) fn report(
    first: Capture<'_>,
    second: Capture<'_>,
    paths: (&Path, &Path),
    allow_date_drift: bool,
) -> Result<V> {
    let (a, old) = load(paths.0, false)?;
    let (b, new) = load(paths.1, false)?;
    let runs = [first, second, (&a, old.as_slice()), (&b, new.as_slice())];
    let (meta, rows) = first;
    ensure!(
        meta["audit"].is_object() && meta["collector_sha256"].is_string(),
        "repetitions require an audited capture with a recorded collector"
    );
    let mut starts = [0; 4];
    let mut traces = BTreeSet::new();
    let mut resumed = false;
    let mut unknown_history = false;
    let mut mismatches = [0; 4];
    for (index, (run, values)) in runs.into_iter().enumerate() {
        let started = run["started"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("missing collection start time")?;
        let time = NaiveDateTime::parse_from_str(started, "%Y-%m-%dT%H:%M:%S")
            .context("invalid local collection time")?
            .and_utc()
            .timestamp();
        ensure!(
            !starts[..index].contains(&time),
            "repeated capture, supply four distinct collections"
        );
        starts[index] = time;
        ensure!(
            run["pirgano_executable_sha256"] == runs[index % 2].0["pirgano_executable_sha256"],
            "repetition uses a different executable"
        );
        ensure!(
            traces.insert(run["trace_sha256"].as_str().context("missing trace hash")?),
            "identical saved rows, supply four distinct collections"
        );
        if let Some(history) = run.get("resume_after_rows") {
            let history = history.as_array().context("invalid resume history")?;
            let mut last = 0;
            for entry in history {
                let index = entry.as_u64().context("invalid resume position")?;
                ensure!(
                    index > 0 && index >= last && index < values.len() as u64,
                    "invalid resume position"
                );
                last = index;
            }
            resumed |= !history.is_empty();
        } else {
            unknown_history = true;
        }
        ensure!(
            values.iter().all(|v| v["date"].is_string()),
            "undated query in repeated collection"
        );
        mismatches[index] = compatible(meta, rows, run, values, allow_date_drift)?;
    }
    let paired: Vec<_> = (0..rows.len())
        .map(|i| runs.map(|(_, values)| &values[i]))
        .collect();
    let mut categories = BTreeMap::<&str, Vec<Four<'_>>>::new();
    let mut without_current_events = Vec::new();
    for row in &paired {
        let audit = &row[0]["audit"];
        ensure!(
            row.iter()
                .all(|other| other["audit"]["category"] == audit["category"]
                    && other["audit"]["needs_freshness_review"] == audit["needs_freshness_review"]),
            "incompatible audit classification in repeated collection"
        );
        if let Some(name) = audit["category"].as_str() {
            categories.entry(name).or_default().push(*row);
        }
        if audit["needs_freshness_review"] == false {
            without_current_events.push(*row);
        }
    }
    let mut out = json!({
        "started":runs.map(|(m, _)| &m["started"]),
        "timing":timing(starts,resumed,unknown_history),
        "rows_sha256":runs.map(|(m, _)| &m["trace_sha256"]),
        "ci95_scope":"resampling_intents_with_repeats_kept_together",
        "resume_after_rows":runs.map(|(m,_)| &m["resume_after_rows"]),
        "date_mismatches_vs_first":mismatches,
        "all":summarize(&paired,candidate)
    });
    for lang in rows.iter().map(language).collect::<BTreeSet<_>>() {
        let subset: Vec<_> = paired
            .iter()
            .copied()
            .filter(|r| language(r[0]) == lang)
            .collect();
        out["by_language"][lang] = summarize(&subset, candidate);
    }
    for (name, subset) in categories {
        out["by_category"][name] = summarize(&subset, candidate);
    }
    if !without_current_events.is_empty() {
        out["excluding_fresh_queries"] = summarize(&without_current_events, candidate);
    }
    if meta["fixed_fetches"] == true || meta.get("inline_pages").is_some() {
        out["context_any"] = summarize(&paired, super::any_candidate);
    }
    out["context_on_listed_domain"] = summarize(&paired, |r| {
        candidate(r) && r["audit"]["listed_domain"] == true
    });
    out["context_page_on_listed_domain"] = summarize(&paired, super::listed_page);
    out["empty_results"] = summarize(&paired, |r| {
        r["results"].as_array().is_some_and(Vec::is_empty)
    });
    Ok(out)
}

fn summarize(rows: &[Four<'_>], positive: fn(&V) -> bool) -> V {
    let mut grouped = BTreeMap::<&str, (i64, usize)>::new();
    let mut counts = [0i64; 4];
    let (mut before_flips, mut after_flips) = (Vec::new(), Vec::new());
    let (mut stable_gains, mut stable_losses) = (Vec::new(), Vec::new());
    for row in rows {
        let id = row[0]["qid"].as_str().unwrap();
        let flags = row.map(|r| i64::from(positive(r)));
        for (total, present) in counts.iter_mut().zip(flags) {
            *total += present;
        }
        let [a, b, x, y] = flags;
        if a != x {
            before_flips.push(id);
        }
        if b != y {
            after_flips.push(id);
        }
        match flags {
            [0, 1, 0, 1] => stable_gains.push(id),
            [1, 0, 1, 0] => stable_losses.push(id),
            _ => {}
        }
        let group = grouped.entry(intent(id)).or_default();
        group.0 += b - a + y - x;
        group.1 += 2;
    }
    let [a, b, x, y] = counts;
    let groups = grouped.into_values().collect::<Vec<_>>();
    json!({
        "n":rows.len(), "intents":groups.len(), "before":[a,x], "after":[b,y],
        "delta_by_round":[(b-a) as f64/rows.len() as f64,(y-x) as f64/rows.len() as f64],
        "delta":(b-a+y-x) as f64/(2*rows.len()) as f64, "ci95":bootstrap(&groups),
        "before_flips":before_flips, "after_flips":after_flips,
        "stable_gains":stable_gains, "stable_losses":stable_losses
    })
}

#[test]
fn separates_stable_differences_from_same_build_flips() {
    let values = [
        ("1-es", [false, true, false, true]),
        ("1-en", [true, true, false, true]),
        ("2-en", [true, false, true, false]),
        ("2-es", [true, true, true, false]),
        ("3-en", [false, true, false, true]),
        ("3-es", [false, true, true, false]),
    ]
    .map(|(id, flags)| flags.map(|v| json!({"qid":id,"success":v})));
    let rows = values.each_ref().map(|r| r.each_ref());
    let data = summarize(&rows, |r| r["success"] == true);
    assert_eq!(data["n"], 6);
    assert_eq!(data["intents"], 3);
    assert_eq!(data["before"], json!([3, 3]));
    assert_eq!(data["after"], json!([5, 3]));
    assert_eq!(data["delta"], json!(1.0 / 6.0));
    assert_eq!(data["stable_gains"], json!(["1-es", "3-en"]));
    assert_eq!(data["stable_losses"], json!(["2-en"]));
    assert_eq!(data["before_flips"], json!(["1-en", "3-es"]));
    assert_eq!(data["after_flips"], json!(["2-es", "3-es"]));
    assert_eq!(data["ci95"], json!([-0.75, 0.75]));
}

#[test]
fn repeats_require_matching_executables_and_independent_captures() {
    use crate::hash;
    use std::fs;
    let runs = std::array::from_fn::<_, 4, _>(|_| tempfile::tempdir().unwrap());
    let write = |i: usize, binary: &str, time: usize, trace: usize, resumes: &[usize]| {
        let dir = runs[i].path();
        let meta = json!({
            "started":format!("2026-01-01T10:0{time}:00"),"set_hash":"v1","queries":3,
            "collector_sha256":hash("tool"),"pirgano_executable_sha256":hash(binary),
            "pirgano_keyless":true,"harness_retries":0,"web_engines":false,"engines":["pirgano"],
            "multilingual":false,"top_k":8,"fetches":3,"fetch_tokens":3000,"fixed_fetches":true,
            "timeout_s":15,"pause_s":0.6,"seed":1, "resume_after_rows":resumes
        })
        .to_string();
        let mut rows = String::new();
        let mut cases = Vec::new();
        // One repeatable gain, one repeatable loss and a benefit in round 1 only.
        for (qid, positive) in [
            ("1-es", !trace.is_multiple_of(2)),
            ("2-es", trace.is_multiple_of(2)),
            ("3-es", trace == 1),
        ] {
            let item = json!({"url":"https://example.org/article","title":"Saved text"});
            let position = json!({"url":item["url"],"via":"snippet","source_index":1});
            let mut case = json!({"engine":"pirgano","qid":qid,"category":"tech","recorded_match":positive,"status":"missing","needs_freshness_review":false});
            if positive {
                case["status"] = json!("candidate");
                case.as_object_mut()
                    .unwrap()
                    .extend(position.as_object().unwrap().clone());
            }
            cases.push(case);
            rows.push_str(
                &json!({"engine":"pirgano","qid":qid,"date":"2026-01-01","wall_s":trace,
                "evidence_at":positive.then_some(position),"errors":[],"warnings":[],
                "results":positive.then_some(item).into_iter().collect::<Vec<_>>()})
                .to_string(),
            );
            rows.push('\n');
        }
        let summary = json!({"evidence_audit":{"version":4,"rules_sha256":hash("rules"),
            "scorer_sha256":hash("grader"),"rows_sha256":hash(&rows),"meta_sha256":hash(&meta),
            "cases":cases}});
        fs::write(dir.join("meta.json"), meta).unwrap();
        fs::write(dir.join("rows.jsonl"), rows).unwrap();
        fs::write(dir.join("summary.json"), summary.to_string()).unwrap();
    };
    for (i, binary) in ["a", "b", "a", "b"].into_iter().enumerate() {
        write(i, binary, [1, 0, 2, 3][i], i, &[]);
    }
    let [a, b, x, y] = runs.each_ref().map(|d| d.path());
    let compare = || super::compare(a, b, false, false, Some((x, y)));
    let out = compare().unwrap();
    let test = &out["stability"];
    assert_eq!(test["all"]["before"], json!([1, 1]));
    assert_eq!(test["all"]["after"], json!([2, 1]));
    assert_eq!(test["all"]["stable_gains"], json!(["1-es"]));
    assert_eq!(test["all"]["stable_losses"], json!(["2-es"]));
    assert_eq!(test["all"]["delta"], json!(1.0 / 6.0));
    assert_eq!(test["all"]["delta_by_round"], json!([1.0 / 3.0, 0.0]));
    assert_eq!(test["empty_results"]["after"], json!([1, 2]));
    assert_eq!(test["by_language"]["es"]["n"], 3);
    assert_eq!(test["by_category"]["tech"]["n"], 3);
    assert_eq!(test["excluding_fresh_queries"]["n"], 3);
    assert_eq!(test["date_mismatches_vs_first"], json!([0, 0, 0, 0]));
    assert_eq!(test["timing"]["counterbalanced"], true);
    assert_eq!(
        test["timing"]["repeat_gap_seconds"],
        json!({"before":60,"after":180})
    );
    assert_eq!(
        test["timing"]["warnings"],
        json!(["unequal_repeat_intervals"])
    );
    write(3, "a", 3, 3, &[]);
    assert!(compare().unwrap_err().to_string().contains("executable"));
    write(3, "b", 1, 3, &[]);
    assert!(compare().unwrap_err().to_string().contains("distinct"));
    // Copying rows and replacing only the start time is still a replay.
    write(3, "b", 3, 1, &[]);
    assert!(
        compare()
            .unwrap_err()
            .to_string()
            .contains("identical saved rows")
    );
    write(3, "b", 3, 3, &[1]);
    assert!(
        compare().unwrap()["stability"]["timing"]["warnings"]
            .as_array()
            .unwrap()
            .contains(&json!("resumed_collection"))
    );
    write(3, "b", 3, 3, &[4]);
    assert!(
        compare()
            .unwrap_err()
            .to_string()
            .contains("resume position")
    );
}

#[test]
fn report_exposes_order_and_round_volatility() {
    let repeated = timing([1, 2, 3, 4], false, false);
    assert_eq!(repeated["warnings"], json!(["order_not_counterbalanced"]));
    let raw =
        ["1-es", "2-en"].map(|id| [false, true, true, false].map(|v| json!({"qid":id,"pos":v})));
    let rows = raw.each_ref().map(|r| r.each_ref());
    let stats = summarize(&rows, |r| r["pos"] == true);
    assert_eq!(stats["delta_by_round"], json!([1.0, -1.0]));
    assert_eq!(stats["ci95"], json!([0.0, 0.0]));
}
