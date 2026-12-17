use super::*;
use bench_search::{agents::provider_records, dataset};
use pirgano_core::PlaceMetadata;
use pirgano_providers::{RawHit, replay::FusionRecord};
use std::path::Path;
use tempfile::tempdir;

const ENGINE: &str = "web_engines:duckduckgo";
const QUERY_ID: &str = "002-en";

fn query() -> Query {
    dataset::agents_suite()
        .queries
        .into_iter()
        .find(|q| q.id == QUERY_ID)
        .unwrap()
}

fn question_record() -> Value {
    let candidate = RawHit::simple(
        "https://docs.python.org/private".into(),
        "Private marker".into(),
        "asyncio gather(".into(),
        None,
    );
    json!({
        "queries":[query().query], "category":"auto", "freshness":"any", "pre_limit":8,
        "max_results":8, "batches":[["wikipedia",[]], [ENGINE,[candidate]]]
    })
}

fn raw_args(path: &Path) -> Args {
    Args {
        directories: vec![path.to_owned()],
        raw_count: Some(1),
        multilingual: false,
        without: ENGINE.into(),
        seed: 290,
    }
}

fn save(dir: &Path, file: &str, value: &Value) {
    fs::write(dir.join(file), serde_json::to_vec(value).unwrap()).unwrap();
}

fn fixture_hits() -> Vec<SearchHit> {
    let record: FusionRecord = serde_json::from_value(question_record()).unwrap();
    let hits = record.rank(&SearchConfig::default().fusion_for(record.category));
    assert_eq!(hits.len(), 1);
    hits
}

#[test]
fn remove_one_engine_and_keep_every_other_query() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let mut args = raw_args(dir);
    args.raw_count = Some(2);
    let r = question_record();
    save(dir, "a.json", &r);
    let q = dataset::agents_suite()
        .queries
        .into_iter()
        .find(|q| q.id == "002-es")
        .unwrap();
    save(
        dir,
        "b.json",
        &json!({"queries":[q.query],"category":"auto","pre_limit":8,
          "max_results":8,"batches":[["web_engines",[]],["wikipedia",[]]]}),
    );
    let value = run(&args).unwrap();
    assert_eq!(value["queries"], 2);
    assert_eq!(value["intents"], 1);
    assert_eq!(value["source"]["mode"], "raw");
    assert_eq!(value["source"]["capture_settings_verified"], false);
    assert!(value["reproduced_previews"].is_null());
    assert_eq!(value["queries_with_provider_hits"], 1);
    assert_eq!(value["availability"]["statuses"]["unknown"], 2);
    assert_eq!(value["availability"]["pooled_observations"], true);
    for m in [
        "any_context_top8",
        "any_context_top3",
        "any_listed_top8",
        "historical_pattern",
        "first_selected",
    ] {
        assert_eq!(value[m]["gained"], 1, "{m}");
        assert_eq!(value[m]["neither"], 1);
        assert_eq!(value[m]["delta"], 0.5);
        assert!(value[m]["ci95_by_intent"].is_null());
    }
    let text = value.to_string();
    for token in ["Private marker", "python.org", "asyncio", QUERY_ID] {
        assert!(!text.contains(token));
    }
}

#[test]
fn contextual_rank_can_precede_a_historical_pattern() {
    let mut hits = fixture_hits();
    let mut earlier = hits[0].clone();
    earlier.snippet = "asyncio gather (".into();
    let q = query();
    let qs = HashMap::from([(q.id.clone(), q.clone())]);
    let first = score(vec![earlier.clone()], &q, &qs, None).unwrap();
    assert_eq!(first.contextual_rank, Some(1));
    assert!(!first.pattern && !first.first);
    hits.insert(0, earlier);
    let both = score(hits, &q, &qs, None).unwrap();
    assert_eq!(both.contextual_rank, Some(1));
    assert!(both.pattern && both.first);
    let mut hits = fixture_hits();
    let mut question = hits[0].clone();
    question.snippet = "Question · asyncio gather(".into();
    hits.insert(0, question);
    let later = score(hits, &q, &qs, None).unwrap();
    assert_eq!(later.contextual_rank, Some(2));
    assert!(later.pattern && !later.first);
}

#[test]
fn visible_place_facts_follow_the_agent_formatter() {
    let mut hits = fixture_hits();
    let h = &mut hits[0];
    h.entity_match = 0.37;
    h.snippet = format!("  {} Python", "é".repeat(352));
    h.place = Some(PlaceMetadata {
        wikidata: Some("Q999".into()),
        ..Default::default()
    });
    let text = project(&hits, "Python").unwrap().remove(0).snippet;
    assert!(!text.contains("Q999"));
    assert_eq!(text, format!("{}…", "é".repeat(300)));
    let p = hits[0].place.as_mut().unwrap();
    p.website = Some("https://example.org".into());
    p.address = Some("Calle Norte".into());
    p.distance_km = Some(1.25);
    let text = project(&hits, "Python").unwrap().remove(0).snippet;
    assert!(
        text.ends_with("0.37 1.25 https://example.org Calle Norte"),
        "{text}"
    );
    assert!(!text.contains("Q999"));
}

#[test]
fn missing_name_is_an_error_and_an_empty_batch_is_uninformative() {
    let temp = tempdir().unwrap();
    let mut args = raw_args(temp.path());
    let mut r = question_record();
    r["batches"] = json!([[ENGINE, []]]);
    save(temp.path(), "empty.json", &r);
    let value = run(&args).unwrap();
    assert_eq!(value["queries_with_provider_hits"], 0);
    assert_eq!(value["informative"], false);
    assert_eq!(value["availability"]["queries_with_exact_batch"], 1);
    assert_eq!(value["any_context_top8"]["neither"], 1);
    for typo in [
        "duckduckgo",
        "web_engines:bing",
        "web_engines:duckdukgo",
        "https://invalid",
    ] {
        args.without = typo.into();
        assert!(run(&args).is_err());
    }
}

#[test]
fn missing_scheduled_batches_need_a_proven_single_engine_preset() {
    let mut r = question_record();
    r["batches"] = json!([["web_engines", []]]);
    let mut health = availability::Availability::default();
    for (status, failure) in [
        ("ok", None),
        ("timeout", Some("timeout")),
        ("paced", Some("blocked")),
        ("error", Some("rate_limited")),
        ("internal detail", Some("PRIVATE_ERROR")),
    ] {
        r["observations"] = json!([{"provider":"web_engines","status":status,"hits":0,"latency_ms":1,"failure":failure}]);
        assert!(!health.observe(&serde_json::from_value(r.clone()).unwrap(), ENGINE));
    }
    assert!(health.summary(ENGINE, &json!({}), 0).is_err());
    let value = health
        .summary(ENGINE, &json!({"duckduckgo_only":true}), 0)
        .unwrap();
    assert_eq!(value["pooled_observations"], false);
    assert_eq!(value["statuses"]["ok_empty"], 1);
    assert_eq!(value["statuses"]["other"], 1);
    assert_eq!(value["failure_categories"]["blocked"], 1);
    assert_eq!(value["failure_categories"]["rate_limited"], 1);
    assert!(!value.to_string().contains("PRIVATE"));
    assert!(!value.to_string().contains("internal detail"));
}

#[test]
fn record_selection_rejects_mismatched_protocol_duplicates_and_missing_queries() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let mut args = raw_args(dir);
    let r = question_record();
    for (field, invalid) in [
        ("max_results", json!(6)),
        ("category", json!("places")),
        ("freshness", json!("day")),
        ("queries", json!(["unknown"])),
        ("allow_domains", json!(["example.org"])),
        ("pre_limit", json!(40)),
        ("require_dated", json!(true)),
        ("max_per_domain", json!(1)),
    ] {
        let mut bad = r.clone();
        bad[field] = invalid;
        save(dir, "a.json", &bad);
        assert!(input::load(&args).is_err(), "{field}");
    }
    save(dir, "a.json", &r);
    save(dir, "b.json", &r);
    assert!(input::load(&args).is_err());
    fs::remove_file(dir.join("b.json")).unwrap();
    args.raw_count = Some(2);
    assert!(input::load(&args).is_err());
    args.raw_count = Some(1);
    args.multilingual = true;
    assert!(input::load(&args).is_err());
    let mut multilingual = r;
    multilingual["queries"] = json!([dataset::multilingual_suite().queries[0].query]);
    save(dir, "a.json", &multilingual);
    assert!(input::load(&args).is_ok());
}

#[cfg(unix)]
#[test]
fn provider_symlinks_are_rejected() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let args = raw_args(dir);
    save(dir, "payload", &question_record());
    std::os::unix::fs::symlink(dir.join("payload"), dir.join("a.json")).unwrap();
    assert!(input::load(&args).is_err());
}

// The report is allowed to outlive the collecting binary. The actual
// visible hits are a stronger check than assuming two builds are alike.
fn bound(dir: &Path) -> Args {
    let providers = dir.join("providers");
    fs::create_dir(&providers).unwrap();
    save(&providers, "a.json", &question_record());
    let manifest = provider_records(&providers, |_| Ok(())).unwrap();
    let row = json!({"engine":"pirgano","qid":QUERY_ID,
        "results":[{"title":"Private marker","url":"https://docs.python.org/private",
                    "snippet":"asyncio gather(", "date":null}],"errors":[]});
    save(dir, "rows.jsonl", &row);
    let meta = json!({
        "record_providers":true,"top_k":8, "harness_retries":0,"pirgano_keyless":true,
        "engines":["pirgano"],"queries":1,"set_hash":dataset::AGENTS_SET_HASH,
        "provider_inputs":manifest, "web_engines":true, "duckduckgo_only":false
    });
    save(dir, "meta.json", &meta);
    bind_report(dir);
    Args {
        raw_count: None,
        ..raw_args(dir)
    }
}

fn bind_report(dir: &Path) {
    let hash = |file: &str| format!("{:x}", Sha256::digest(fs::read(dir.join(file)).unwrap()));
    save(
        dir,
        "summary.json",
        &json!({"evidence_audit":{"meta_sha256":hash("meta.json"),"rows_sha256":hash("rows.jsonl")}}),
    );
}

#[test]
fn recorded_run_requires_identical_visible_hits_even_if_rescored() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let args = bound(dir);
    let v = run(&args).unwrap();
    assert_eq!(v["reproduced_previews"], 1);
    let row: Value = serde_json::from_slice(&fs::read(dir.join("rows.jsonl")).unwrap()).unwrap();
    for field in ["title", "url", "snippet", "date"] {
        let mut changed = row.clone();
        changed["results"][0][field] = json!("DO_NOT_PRINT");
        save(dir, "rows.jsonl", &changed);
        assert!(run(&args).is_err());
        bind_report(dir);
        let error = run(&args).unwrap_err().to_string();
        assert!(error.contains("did not reproduce"));
        assert!(!error.contains("DO_NOT_PRINT"));
    }
}

#[test]
fn provider_fingerprint_binds_the_input_bytes_but_not_file_names() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let args = bound(dir);
    let path = dir.join("providers/moved.json");
    fs::rename(dir.join("providers/a.json"), &path).unwrap();
    assert!(run(&args).is_ok());
    fs::write(&path, format!("{}\n", question_record())).unwrap();
    assert!(run(&args).unwrap_err().to_string().contains("fingerprint"));
}

#[test]
fn incomplete_recording_is_useful_for_scoring_but_never_for_replay() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let args = bound(dir);
    let mut meta: Value =
        serde_json::from_slice(&fs::read(dir.join("meta.json")).unwrap()).unwrap();
    meta["provider_inputs"]["missing_after_search_error"] = json!(1);
    save(dir, "meta.json", &meta);
    bind_report(dir);
    assert!(
        run(&args)
            .unwrap_err()
            .to_string()
            .contains("failed without provider records")
    );
}

#[test]
fn anonymous_engine_errors_do_not_validate_an_unverified_preset() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let args = bound(dir);
    let mut meta: Value =
        serde_json::from_slice(&fs::read(dir.join("meta.json")).unwrap()).unwrap();
    meta["duckduckgo_only"] = json!(true);
    meta["html_preset_sha256"] = json!("0".repeat(64));
    save(dir, "meta.json", &meta);
    bind_report(dir);
    assert!(run(&args).unwrap_err().to_string().contains("preset"));
}
