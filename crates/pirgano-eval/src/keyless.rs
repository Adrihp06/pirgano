//! Pair two completed bench-search runs. Only report IDs and aggregate counts.
//! Independent runs can have different network conditions, even with equal settings.
mod stability;

use super::{V, read};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

fn fingerprint(value: &V) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn source<'a>(row: &'a V, position: &V) -> Result<&'a V> {
    let field = match position["via"].as_str() {
        Some("fetch") => "fetched",
        Some("snippet") => "results",
        _ => anyhow::bail!("unknown source type"),
    };
    let index = position["source_index"]
        .as_u64()
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| usize::try_from(i).ok())
        .context("invalid source index")?;
    let value = &row[field][index];
    ensure!(
        value["url"].as_str().is_some_and(|s| !s.is_empty()),
        "missing source URL"
    );
    Ok(value)
}

fn string_list(value: &V) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().all(V::is_string))
}

fn load(dir: &Path, allow_legacy: bool) -> Result<(V, Vec<V>)> {
    let metadata = fs::read(dir.join("meta.json"))?;
    let mut meta: V = serde_json::from_slice(&metadata)?;
    ensure!(
        meta["engines"] == json!(["pirgano"])
            && meta["web_engines"] == false
            && meta.get("duckduckgo_only").is_none_or(|v| v == false)
            && meta.get("html_preset_sha256").is_none(),
        "expected a single pirgano run with HTML engines disabled"
    );
    ensure!(
        meta.get("pirgano_keyless")
            .is_none_or(|keyless| keyless == true)
            && meta
                .get("harness_retries")
                .is_none_or(|retries| retries == 0),
        "expected keyless, single-attempt harness"
    );
    if meta["pirgano_keyless"] == true && meta["harness_retries"] == 0 {
        ensure!(
            fingerprint(&meta["pirgano_executable_sha256"]),
            "missing executable fingerprint"
        );
    } else {
        ensure!(
            allow_legacy,
            "keyless or retry setting not recorded, use --allow-legacy only for independently verified captures"
        );
    }
    if let Some(collector) = meta.get("collector_sha256") {
        ensure!(fingerprint(collector), "invalid collector fingerprint");
    }
    let raw = fs::read_to_string(dir.join("rows.jsonl"))?;
    let mut rows = raw
        .lines()
        .map(serde_json::from_str::<V>)
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(
        !rows.is_empty() && meta["queries"] == rows.len(),
        "incomplete run in {}",
        dir.display()
    );
    let mut ids = BTreeSet::new();
    for row in &rows {
        let id = row["qid"].as_str().context("missing query ID")?;
        ensure!(
            !id.is_empty() && ids.insert(id) && row["engine"] == "pirgano",
            "duplicate or invalid row {id}"
        );
        ensure!(
            row["results"].is_array()
                && string_list(&row["errors"])
                && row.get("warnings").is_none_or(string_list)
                && row.get("evidence_at").is_some_and(
                    |e| e.is_null() || matches!(e["via"].as_str(), Some("snippet" | "fetch"))
                ),
            "missing diagnostics or invalid evidence for {id}"
        );
        let recorded = &row["evidence_at"];
        if recorded.is_object() {
            let url = &recorded["url"];
            let field = if recorded["via"] == "snippet" {
                "results"
            } else {
                "fetched"
            };
            ensure!(
                url.as_str().is_some_and(|s| !s.is_empty())
                    && if recorded.get("source_index").is_some()
                        || meta.get("collector_sha256").is_some()
                    {
                        source(row, recorded)?["url"] == *url
                    } else {
                        row[field]
                            .as_array()
                            .is_some_and(|values| values.iter().any(|v| v["url"] == *url))
                    },
                "mismatched evidence position for {id}"
            );
        }
    }
    if let Some(expected) = meta.get("selection_sha256") {
        let order = rows.iter().map(|row| &row["qid"]).collect::<Vec<_>>();
        ensure!(
            expected == &super::hash(serde_json::to_vec(&order)?),
            "query selection or order changed"
        );
    }
    let file = dir.join("summary.json");
    meta.as_object_mut().unwrap().remove("audit");
    // Keep the verified trace identity separate from the scoring settings:
    // these must differ across live repeats, even if the labels agree.
    meta["trace_sha256"] = json!(super::hash(&raw));
    if file.try_exists()? {
        let summary = read(&file)?;
        let audit = &summary["evidence_audit"];
        if !audit.is_null() {
            ensure!(
                matches!(audit["version"].as_u64(), Some(2..=4))
                    && audit["rules_sha256"].is_string()
                    && fingerprint(&audit["scorer_sha256"])
                    && audit["rows_sha256"] == meta["trace_sha256"]
                    && audit["meta_sha256"] == super::hash(&metadata),
                "stale or incompatible audit, rerun bench-search agents --report on a copy of this run"
            );
            let mut cases = BTreeMap::new();
            for c in audit["cases"].as_array().context("missing audit cases")? {
                let id = c["qid"].as_str().context("missing audited ID")?;
                ensure!(
                    c["engine"] == "pirgano"
                        && cases.insert(id, c).is_none()
                        && matches!(
                            c["status"].as_str(),
                            Some("missing" | "unconfirmed" | "partial" | "candidate")
                        ),
                    "invalid audit case {id}"
                );
            }
            ensure!(cases.len() == rows.len(), "incomplete audit");
            for row in &mut rows {
                let id = row["qid"].as_str().unwrap();
                let c = cases.get(id).context("missing audit ID")?;
                if let Some(alternate) = c.get("alternative") {
                    source(row, alternate)?;
                    ensure!(
                        c["status"] != "candidate"
                            && c["recorded_match"] == true
                            && (alternate["via"] != c["via"]
                                || alternate["source_index"] != c["source_index"]),
                        "invalid alternative source for {id}"
                    );
                }
                if c["status"] == "candidate" {
                    ensure!(
                        source(row, c)?["url"] == c["url"]
                            && (row["evidence_at"]["source_index"].is_null()
                                || row["evidence_at"]["source_index"] == c["source_index"]),
                        "audited source index differs for {id}"
                    );
                }
                ensure!(
                    c["recorded_match"] == !row["evidence_at"].is_null()
                        && c["needs_freshness_review"].is_boolean()
                        && (c["status"] != "candidate"
                            || !row["evidence_at"].is_object()
                            || (c["via"] == row["evidence_at"]["via"]
                                && c["url"] == row["evidence_at"]["url"])),
                    "audited source differs for {id}"
                );
                row["audit"] = (*c).clone();
            }
            meta["audit"] = json!({"version":audit["version"],"rules_sha256":audit["rules_sha256"],"scorer_sha256":audit["scorer_sha256"]});
            if meta.get("inline_pages").is_some() {
                let inline = &summary["inline_pages"];
                ensure!(
                    fingerprint(&inline["report_sha256"])
                        && fingerprint(&inline["collector_sha256"])
                        && inline["collector_sha256"] == meta["collector_sha256"]
                        && inline["scope"] == "one_web_search_same_response"
                        && matches!(meta["inline_pages"].as_u64(), Some(1..=3))
                        && meta["fetches"] == 0
                        && meta["fixed_fetches"] == false
                        && meta["fetch_attribution"] == "inline_final_url_v1"
                        && rows.iter().all(|r| r["calls"] == 1)
                        && inline["all"]["queries"] == rows.len()
                        && inline["all"]["any_candidate"]
                            == rows.iter().filter(|r| any_candidate(r)).count()
                        && inline["fetch_top"] == meta["inline_pages"]
                        && inline["max_tokens"] == meta["fetch_tokens"],
                    "missing or stale inline report, rerun bench-search agents --report on a copy"
                );
                meta["audit"]["inline_report_sha256"] = inline["report_sha256"].clone();
            }
        }
    }
    ensure!(
        meta.get("inline_pages").is_none() || fingerprint(&meta["audit"]["inline_report_sha256"]),
        "inline comparisons require an audited report"
    );
    Ok((meta, rows))
}

// Question text can contain every expected word even when it asks for
// confirmation. Keep historical scores comparable and expose this subset.
fn question_match(row: &V) -> bool {
    let evidence = &row["evidence_at"];
    evidence["via"] == "snippet"
        && row["results"].as_array().is_some_and(|hits| {
            hits.iter().any(|hit| {
                hit["url"] == evidence["url"]
                    && hit["snippet"]
                        .as_str()
                        .is_some_and(|s| s.trim_start().starts_with("Question · "))
            })
        })
}

fn candidate(row: &V) -> bool {
    !row["evidence_at"].is_null() && row["audit"]["status"] == "candidate"
}

// A source retained for later inspection may satisfy the rubric even if the
// agent never selected it. Always split these cases from recorded successes.
fn any_candidate(row: &V) -> bool {
    row["audit"]["status"] == "candidate" || row["audit"]["alternative"].is_object()
}

fn measured_times(rows: &[&V]) -> V {
    let mut times = rows
        .iter()
        .filter_map(|row| row["time_s"].as_f64())
        .collect::<Vec<_>>();
    if times.len() != rows.len() || times.is_empty() || times.iter().any(|t| *t < 0.) {
        return V::Null;
    }
    times.sort_by(f64::total_cmp);
    let at = |pct: usize| times[(times.len() * pct).div_ceil(100) - 1];
    json!({"p50":at(50),"p95":at(95),"p99":at(99)})
}

fn stats(rows: &[&V]) -> V {
    let count = |pred: fn(&V) -> bool| rows.iter().filter(|r| pred(r)).count();
    let mut result = json!({
        "wall_seconds":measured_times(rows),
        "evidence":count(|r| !r["evidence_at"].is_null()),
        "question_snippet":count(question_match),
        "snippet":count(|r| r["evidence_at"]["via"]=="snippet"),
        "empty":count(|r| r["results"]==json!([])),
        "diagnostics_unavailable":count(|r| r.get("warnings").is_none()),
        "degraded":count(|r| r["warnings"].as_array().is_some_and(|warnings| warnings.iter().any(|w| w.as_str().is_some_and(|s| s.starts_with("degraded providers:"))))),
        "search_errors":count(|r| r["errors"].as_array().unwrap().iter().any(|w| w.as_str().is_some_and(|s| s.starts_with("search:")))),
        "fetch_errors":count(|r| r["errors"].as_array().unwrap().iter().any(|w| w.as_str().is_some_and(|s| s.starts_with("fetch:")))),
    });
    if rows.first().is_some_and(|r| r["audit"].is_object()) {
        result["candidates"] = json!(count(candidate));
        result["any_candidate"] = json!(count(any_candidate));
        result["recorded_with_alternative"] =
            json!(count(|r| r["audit"]["alternative"].is_object()));
        result["potential_misses"] = json!(count(
            |r| r["evidence_at"].is_null() && r["audit"]["status"] == "candidate"
        ));
        result["on_listed_domain"] = json!(count(
            |r| candidate(r) && r["audit"]["listed_domain"] == true
        ));
        result["needs_freshness_review"] = json!(count(
            |r| candidate(r) && r["audit"]["needs_freshness_review"] == true
        ));
        result["page_on_listed_domain"] = json!(count(listed_page));
        result["candidate_fetch"] =
            json!(count(|r| candidate(r) && r["evidence_at"]["via"] == "fetch"));
        result["candidate_snippet"] = json!(count(
            |r| candidate(r) && r["evidence_at"]["via"] == "snippet"
        ));
    }
    result
}

fn intent(id: &str) -> &str {
    id.rsplit_once('-').map_or(id, |(prefix, _)| prefix)
}

fn language(r: &V) -> &str {
    r["qid"]
        .as_str()
        .unwrap()
        .rsplit_once('-')
        .map(|(_, l)| l)
        .unwrap_or("unknown")
}

// Paired resampling keeps all translations of one intent together. The
// uncertainty covers the sample of questions, not provider or network drift.
fn paired(rows: &[(&V, &V)], success: fn(&V) -> bool) -> V {
    let mut groups = BTreeMap::<&str, (i64, usize)>::new();
    let (mut gained, mut lost) = (Vec::new(), Vec::new());
    for &(a, b) in rows {
        let id = a["qid"].as_str().unwrap();
        let intent = intent(id);
        let d = i64::from(success(b)) - i64::from(success(a));
        match d {
            1 => gained.push(id),
            -1 => lost.push(id),
            _ => {}
        }
        let entry = groups.entry(intent).or_default();
        entry.0 += d;
        entry.1 += 1;
    }
    let groups = groups.into_values().collect::<Vec<_>>();
    let delta =
        (!rows.is_empty()).then(|| (gained.len() as f64 - lost.len() as f64) / rows.len() as f64);
    json!({"n":rows.len(),"intents":groups.len(),"gained":gained,"lost":lost,"delta":delta,"ci95":bootstrap(&groups)})
}

fn bootstrap(groups: &[(i64, usize)]) -> V {
    if groups.len() < 2 {
        return V::Null;
    }
    let mut state = 0x9e3779b97f4a7c15u64;
    let mut samples = Vec::with_capacity(10000);
    for _ in 0..10000 {
        let (mut total, mut n) = (0, 0);
        for _ in 0..groups.len() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let (d, size) = groups[(state % groups.len() as u64) as usize];
            total += d;
            n += size;
        }
        samples.push(total as f64 / n as f64);
    }
    samples.sort_by(f64::total_cmp);
    json!([samples[249], samples[9749]])
}

fn listed_page(row: &V) -> bool {
    candidate(row) && row["evidence_at"]["via"] == "fetch" && row["audit"]["listed_domain"] == true
}

fn comparison(left: &[&V], right: &[&V], audited: bool, fixed: bool) -> V {
    let pairs = left
        .iter()
        .copied()
        .zip(right.iter().copied())
        .collect::<Vec<_>>();
    let mut data = paired(&pairs, |r| !r["evidence_at"].is_null());
    data["before"] = stats(left);
    data["after"] = stats(right);
    if audited {
        let clean: Vec<_> = pairs
            .iter()
            .copied()
            .filter(|(x, y)| x["errors"] == json!([]) && y["errors"] == json!([]))
            .collect();
        data["context"] = paired(&pairs, candidate);
        // Separate fixed reads and a single reply with included pages both
        // avoid stopping early when a preview matches the historical rule.
        if fixed {
            data["context_any"] = paired(&pairs, any_candidate);
        }
        data["context_no_tool_errors"] = paired(&clean, candidate);
        data["context_no_tool_errors"]["excluded_pairs"] = json!(pairs.len() - clean.len());
        data["context_page_on_listed_domain"] = paired(&pairs, listed_page);
        data["context_on_listed_domain"] = paired(&pairs, |r| {
            candidate(r) && r["audit"]["listed_domain"] == true
        });
    }
    data
}

fn compatible(
    meta: &V,
    first: &[V],
    other: &V,
    second: &[V],
    allow_date_drift: bool,
) -> Result<usize> {
    for key in [
        "set_hash",
        "queries",
        "multilingual",
        "top_k",
        "fetches",
        "fetch_tokens",
        "timeout_s",
        "pause_s",
        "seed",
    ] {
        ensure!(
            !meta[key].is_null() && meta[key] == other[key],
            "incompatible benchmark setting {key}"
        );
    }
    ensure!(
        first
            .iter()
            .zip(second.iter())
            .all(|(x, y)| x["qid"] == y["qid"]),
        "query IDs or order differ"
    );
    for key in [
        "interleave_langs",
        "fixed_fetches",
        "record_providers",
        "inline_pages",
        "inline_budget",
        "fetch_attribution",
        "collector_sha256",
        "pirgano_keyless",
        "harness_retries",
        "audit",
        "selection_sha256",
    ] {
        let value = |m: &V| {
            if matches!(
                key,
                "interleave_langs" | "fixed_fetches" | "record_providers"
            ) && m.get(key).is_none()
            {
                json!(false)
            } else {
                m[key].clone()
            }
        };
        ensure!(
            value(meta) == value(other),
            "incompatible benchmark setting {key}"
        );
    }
    let date_drift = first
        .iter()
        .zip(second.iter())
        .filter(|(x, y)| x["date"] != y["date"])
        .count();
    ensure!(
        date_drift == 0 || allow_date_drift,
        "different collection dates for {date_drift} pairs, --allow-date-drift retains them explicitly"
    );
    Ok(date_drift)
}

pub fn compare(
    a: &Path,
    b: &Path,
    allow_date_drift: bool,
    allow_legacy: bool,
    repeats: Option<(&Path, &Path)>,
) -> Result<V> {
    let (meta, first) = load(a, allow_legacy)?;
    let (other, second) = load(b, allow_legacy)?;
    let date_drift = compatible(&meta, &first, &other, &second, allow_date_drift)?;
    let mut report = json!({"set_hash":meta["set_hash"],"audit":meta["audit"],"fixed_fetches":meta["fixed_fetches"]==true,
        "fetch_attribution":meta["fetch_attribution"].as_str().unwrap_or("requested_url"),
        "date_mismatches":date_drift, "keyless_recorded":meta["pirgano_keyless"]==true,
        "single_attempt_recorded":meta["harness_retries"]==0,
        "collector_sha256":meta["collector_sha256"],
        "resume_after_rows":[meta["resume_after_rows"],other["resume_after_rows"]],
        "primary_metric": if meta["audit"].is_object() { "context" } else { "legacy_pattern" },
        "executable_sha256":[meta["pirgano_executable_sha256"],other["pirgano_executable_sha256"]]});
    let audited = meta["audit"].is_object();
    let fixed = meta["fixed_fetches"] == true || meta.get("inline_pages").is_some();
    if let Some(n) = meta.get("inline_pages") {
        report["inline_pages"] = n.clone();
        report["primary_metric"] = json!("context_any");
    }
    if let Some(paths) = repeats {
        report["stability"] =
            stability::report((&meta, &first), (&other, &second), paths, allow_date_drift)?;
    }
    let languages: BTreeSet<_> = first.iter().map(language).collect();
    for group in std::iter::once("all").chain(languages) {
        let select = |r: &&V| group == "all" || language(r) == group;
        let left: Vec<_> = first.iter().filter(select).collect();
        let right: Vec<_> = second.iter().filter(select).collect();
        report[group] = comparison(&left, &right, audited, fixed);
    }
    if audited {
        let mut categories = BTreeMap::<&str, (Vec<&V>, Vec<&V>)>::new();
        for (x, y) in first.iter().zip(second.iter()) {
            ensure!(
                x["audit"]["category"] == y["audit"]["category"],
                "audit category mismatch"
            );
            if let Some(category) = x["audit"]["category"].as_str() {
                let (left, right) = categories.entry(category).or_default();
                left.push(x);
                right.push(y);
            }
        }
        for (category, (left, right)) in categories {
            report["by_category"][category] = comparison(&left, &right, true, fixed);
        }
    }
    Ok(report)
}

#[test]
fn question_is_not_a_verified_answer() {
    let mut row = json!({"results":[{"url":"q","snippet":"Question · Is 6379 correct?"}],"evidence_at":{"url":"q","via":"snippet"}});
    assert!(question_match(&row));
    row["evidence_at"]["via"] = json!("fetch");
    assert!(!question_match(&row));
}

#[test]
fn rejects_partial_duplicate_and_mismatched_runs() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let row = json!({"engine":"pirgano","qid":"1-es","evidence_at":null,"errors":[],"warnings":[],"results":[]});
    let meta = json!({"engines":["pirgano"],"web_engines":false,"set_hash":"v1","queries":2,"multilingual":false,"top_k":8,"fetches":3,"fetch_tokens":3000,"timeout_s":15,"pause_s":0.6,"seed":1});
    for dir in [a.path(), b.path()] {
        fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
        fs::write(dir.join("rows.jsonl"), row.to_string()).unwrap();
    }
    let file = b.path().join("rows.jsonl");
    let mut en = row.clone();
    en["qid"] = json!("1-en");
    fs::write(a.path().join("rows.jsonl"), format!("{row}\n{en}")).unwrap();
    for invalid in [
        row.to_string(),
        format!("{row}\n{row}"),
        format!("{en}\n{row}"),
    ] {
        fs::write(&file, invalid).unwrap();
        assert!(compare(a.path(), b.path(), false, true, None).is_err());
    }
    en["fetched"] = json!([{"url":"u"}]);
    en["evidence_at"] = json!({"via":"fetch","url":"u"});
    fs::write(&file, format!("{row}\n{en}")).unwrap();
    let report = compare(a.path(), b.path(), false, true, None).unwrap();
    assert_eq!(report["all"]["gained"], json!(["1-en"]));
    assert_eq!(report["es"]["after"]["evidence"], 0);
    for (flag, message) in [
        ("duckduckgo_only", "HTML engines disabled"),
        ("html_preset_sha256", "HTML engines disabled"),
        ("record_providers", "record_providers"),
    ] {
        let mut modified = meta.clone();
        modified[flag] = json!(true);
        fs::write(b.path().join("meta.json"), modified.to_string()).unwrap();
        let reason = compare(a.path(), b.path(), false, true, None).unwrap_err();
        assert!(reason.to_string().contains(message), "{reason}");
    }
    let mut bad = meta;
    bad["fixed_fetches"] = json!(true);
    fs::write(b.path().join("meta.json"), bad.to_string()).unwrap();
    assert!(
        compare(a.path(), b.path(), false, true, None)
            .unwrap_err()
            .to_string()
            .contains("fixed_fetches")
    );
    bad["fixed_fetches"] = json!(false);
    bad["web_engines"] = json!(true);
    fs::write(b.path().join("meta.json"), bad.to_string()).unwrap();
    assert!(compare(a.path(), b.path(), false, true, None).is_err());
}

#[test]
fn inline_requires_the_same_report_logic_and_one_call_per_query() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let collector = super::hash("collector");
    let meta = json!({"engines":["pirgano"],"web_engines":false,"set_hash":"v1","queries":1,
        "multilingual":false,"top_k":8,"fetches":0,"fixed_fetches":false,
        "inline_pages":2,"fetch_tokens":4000,"timeout_s":15,"pause_s":3,"seed":290,
        "fetch_attribution":"inline_final_url_v1","collector_sha256":collector,
        "pirgano_keyless":true,"harness_retries":0,"pirgano_executable_sha256":super::hash("cli")
    })
    .to_string();
    let save = |dir: &Path, code: &str, calls: u64| {
        let row = json!({"engine":"pirgano","qid":"001-es","date":"2026-10-01","time_s":1,
            "calls":calls,"evidence_at":null,"errors":[],"warnings":[],"results":[]})
        .to_string();
        let summary = json!({"inline_pages":{"fetch_top":2,"max_tokens":4000,"report_sha256":super::hash(code),
            "scope":"one_web_search_same_response","all":{"queries":1,"any_candidate":0},
            "collector_sha256":collector},"evidence_audit":{"version":4,"cases":[{"engine":"pirgano",
                "qid":"001-es","status":"missing","recorded_match":false,"needs_freshness_review":false}],
            "rules_sha256":super::hash("rules"),"scorer_sha256":super::hash("scorer"),
            "rows_sha256":super::hash(&row),"meta_sha256":super::hash(&meta)}});
        for (file, value) in [
            ("rows.jsonl", row),
            ("meta.json", meta.clone()),
            ("summary.json", summary.to_string()),
        ] {
            fs::write(dir.join(file), value).unwrap();
        }
    };
    let pair = || compare(a.path(), b.path(), false, false, None);
    save(a.path(), "report", 1);
    save(b.path(), "report", 1);
    let out = pair().unwrap();
    assert_eq!(out["primary_metric"], "context_any");
    assert_eq!(out["all"]["context_any"]["n"], 1);
    save(b.path(), "changed", 1);
    assert!(pair().is_err());
    save(b.path(), "report", 2);
    assert!(pair().is_err());
    fs::remove_file(b.path().join("summary.json")).unwrap();
    assert!(pair().is_err());
}

#[test]
fn shared_intents_and_mismatched_clocks() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let meta = json!({"engines":["pirgano"],"web_engines":false,"set_hash":"v1","queries":4,"multilingual":false,"top_k":8,"fetches":3,"fetch_tokens":3000,"timeout_s":15,"pause_s":0.6,"seed":1}).to_string();
    for (n, dir) in [a.path(), b.path()].into_iter().enumerate() {
        let mut rows = String::new();
        let mut cases = vec![];
        for id in ["001-en", "001-es", "002-es", "002-en"] {
            let time = if id == "002-es" { 10.0 } else { 0.25 };
            let errors = if id == "001-es" {
                vec!["fetch: unavailable"]
            } else {
                vec![]
            };
            let row = json!({"engine":"pirgano","qid":id,"date":format!("2026-10-0{}",n+1),"time_s":time,"evidence_at":{"url":"a","via":"snippet"},"errors":errors,"warnings":[],"results":[{"url":"a"}]});
            rows.push_str(&format!("{row}\n"));
            let status = if n == 0 { "partial" } else { "candidate" };
            cases.push(json!({"qid":id,"engine":"pirgano","recorded_match":true, "url":"a","via":"snippet","source_index":1,"needs_freshness_review":false,"status":status,"listed_domain":true}));
        }
        let summary = json!({"evidence_audit":{"version":2,"cases":cases,"rules_sha256":"test","scorer_sha256":super::hash("scorer"),"rows_sha256":super::hash(&rows),"meta_sha256":super::hash(&meta)}});
        fs::write(dir.join("meta.json"), &meta).unwrap();
        fs::write(dir.join("rows.jsonl"), rows).unwrap();
        fs::write(dir.join("summary.json"), summary.to_string()).unwrap();
    }
    assert!(compare(a.path(), b.path(), false, true, None).is_err());
    let report = compare(a.path(), b.path(), true, true, None).unwrap();
    assert_eq!(report["all"]["before"]["wall_seconds"]["p95"], 10.);
    assert_eq!(report["all"]["context"]["ci95"], json!([1., 1.]));
    assert_eq!(report["all"]["context"]["intents"], 2);
    assert_eq!(report["all"]["context_no_tool_errors"]["n"], 3);
    assert_eq!(report["all"]["context_no_tool_errors"]["excluded_pairs"], 1);
    assert!(report["all"].get("context_any").is_none());
    assert_eq!(report["primary_metric"], "context");
    assert_eq!(report["all"]["after"]["on_listed_domain"], 4);
    assert_eq!(report["all"]["after"]["candidate_snippet"], 4);
    assert_eq!(report["all"]["gained"], json!([]));
    let summary = b.path().join("summary.json");
    let saved = fs::read(&summary).unwrap();
    let mut stale: V = serde_json::from_slice(&saved).unwrap();
    stale["evidence_audit"]["scorer_sha256"] = json!(super::hash("different scorer"));
    fs::write(&summary, stale.to_string()).unwrap();
    assert!(compare(a.path(), b.path(), true, true, None).is_err());
    fs::write(&summary, &saved).unwrap();
    let raw = b.path().join("rows.jsonl");
    // Content changed even though row count and ID pairs still match.
    fs::write(
        &raw,
        fs::read_to_string(&raw)
            .unwrap()
            .replace("unavailable", "timeout"),
    )
    .unwrap();
    assert!(compare(a.path(), b.path(), true, true, None).is_err());
}

#[test]
fn search_timeouts_and_old_metadata_do_not_hide_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let meta_file = path.join("meta.json");
    let rows = path.join("rows.jsonl");
    let mut meta = json!({"engines":["pirgano"],"web_engines":false,"set_hash":"v1","queries":1,"multilingual":false,"top_k":8,"fetches":3,"fetch_tokens":3000,"timeout_s":15,"pause_s":0.6,"seed":1});
    let row = json!({"engine":"pirgano","qid":"1-es","evidence_at":null,"errors":["search: timeout"],"results":[]});
    fs::write(&rows, row.to_string()).unwrap();
    fs::write(&meta_file, meta.to_string()).unwrap();
    assert!(
        compare(path, path, false, false, None)
            .unwrap_err()
            .to_string()
            .contains("--allow-legacy")
    );
    let old = compare(path, path, false, true, None).unwrap();
    assert_eq!(old["keyless_recorded"], false);
    assert_eq!(old["single_attempt_recorded"], false);
    meta["harness_retries"] = json!(1);
    fs::write(&meta_file, meta.to_string()).unwrap();
    assert!(load(path, true).is_err());
    meta["harness_retries"] = json!(0);
    meta["pirgano_keyless"] = json!(false);
    fs::write(&meta_file, meta.to_string()).unwrap();
    assert!(load(path, true).is_err());
    meta["pirgano_keyless"] = json!(true);
    meta["pirgano_executable_sha256"] = json!(super::hash("app"));
    meta["selection_sha256"] = json!(super::hash("[]"));
    fs::write(&meta_file, meta.to_string()).unwrap();
    assert!(
        load(path, false)
            .unwrap_err()
            .to_string()
            .contains("selection")
    );
    meta["selection_sha256"] = json!(super::hash(r#"["1-es"]"#));
    fs::write(&meta_file, meta.to_string()).unwrap();
    let report = compare(path, path, false, false, None).unwrap();
    for field in ["search_errors", "diagnostics_unavailable", "empty"] {
        assert_eq!(report["all"]["before"][field], 1);
    }
    assert_eq!(report["all"]["before"]["degraded"], 0);
    for invalid in [json!(false), json!([123]), json!(null)] {
        let mut malformed = row.clone();
        malformed["warnings"] = invalid;
        fs::write(&rows, malformed.to_string()).unwrap();
        assert!(load(path, false).is_err());
    }
}

#[test]
fn count_only_selected_pages_from_a_listed_domain() {
    let mut row = json!({"qid":"1-en","evidence_at":{"via":"fetch"},
        "audit":{"status":"candidate","listed_domain":true},"results":[],"errors":[]});
    let mut snippet = row.clone();
    snippet["evidence_at"]["via"] = json!("snippet");
    let diff = comparison(&[&snippet], &[&row], true, false);
    assert_eq!(diff["context"]["delta"], 0.);
    assert_eq!(
        diff["context_page_on_listed_domain"]["gained"],
        json!(["1-en"])
    );
    assert_eq!(diff["after"]["page_on_listed_domain"], 1);
    assert!(diff.get("context_any").is_none());
    row["audit"]["listed_domain"] = json!(false);
    assert!(!listed_page(&row));
}

#[test]
fn fixed_budget_separates_selected_sources_alternatives_and_misses() {
    let recorded = json!({"evidence_at":{"via":"snippet"},"audit":{"status":"candidate"},"results":[],"errors":[]});
    let alternative = json!({"evidence_at":{"via":"snippet"},"audit":{"status":"partial","alternative":{"via":"fetch","source_index":1}},"results":[],"errors":[]});
    let missed =
        json!({"evidence_at":null,"audit":{"status":"candidate"},"results":[],"errors":[]});
    let s = stats(&[&recorded, &alternative, &missed]);
    assert_eq!(s["candidates"], 1);
    assert_eq!(s["recorded_with_alternative"], 1);
    assert_eq!(s["potential_misses"], 1);
    assert_eq!(s["any_candidate"], 3);
}
