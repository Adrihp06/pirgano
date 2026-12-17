use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use tempfile::tempdir;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_bench-search")
}

#[test]
fn places_audit_is_offline_opt_in_and_counts_each_row_once() {
    let dir = tempdir().unwrap();
    let sample = dir.path().join("sample.jsonl");
    let trace = dir.path().join("trace.jsonl");
    fs::write(&sample, r#"{"name":"North Cafe","address":{"locality":"Jenai"},"website":"cafe.example","wikidata_qid":"Q77"}
{"name":"Art"}
"#).unwrap();
    let data = r#"["North Cafe",[{"title":"North Café","snippet":"Visit Jenai","url":"https://cafe.example/menu"},{"title":"North Cafe, Jenai","place":{"wikidata":"Q77"}}],"not-for-report"]
["Art",[{"title":"Cartography"}],"not-for-report"]
"#;
    fs::write(&trace, data).unwrap();
    let report = |flags: &[&str]| {
        Command::new(binary())
            .args(["places-quality", "--sample"])
            .arg(&sample)
            .arg("--out")
            .arg(&trace)
            .args(flags)
            .output()
            .unwrap()
    };
    assert!(!report(&["--audit"]).status.success());
    let old: Value = serde_json::from_slice(&report(&["--report"]).stdout).unwrap();
    assert!(old.get("audit").is_none());
    let output = report(&["--report", "--audit"]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        !["Cartography", "cafe.example", "Jenai", "not-for-report"]
            .iter()
            .any(|token| text.contains(token))
    );
    let mut result: Value = serde_json::from_str(&text).unwrap();
    let audit = result.as_object_mut().unwrap().remove("audit").unwrap();
    assert_eq!(result, old);
    assert_eq!(result["name_at_3"], 2);
    for key in [
        "whole_name_at_3",
        "legacy_name_only",
        "name_and_locality_at_3",
        "with_locality",
        "website_host_at_3",
        "wikidata_id_at_3",
    ] {
        assert_eq!(audit["counts"][key], 1, "{key}");
    }
    assert_eq!(audit["rows_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(audit["rules_sha256"].as_str().unwrap().len(), 64);
    let counts = &audit["counts"];
    assert_eq!(
        counts["whole_name_at_3"].as_u64().unwrap() + counts["legacy_name_only"].as_u64().unwrap(),
        old["name_at_3"].as_u64().unwrap() + counts["whole_name_not_legacy"].as_u64().unwrap()
    );
    assert_eq!(counts["wikidata_id_structured_at_3"], 1);
    assert_eq!(counts["wikidata_id_url_at_3"], 0);
    assert_eq!(counts["website_path_at_3"], 1);
    assert_eq!(fs::read_to_string(&trace).unwrap(), data);
    fs::write(&trace, data.replace("Cartography", "Modified")).unwrap();
    let new: Value = serde_json::from_slice(&report(&["--report", "--audit"]).stdout).unwrap();
    assert_ne!(audit["rows_sha256"], new["audit"]["rows_sha256"]);
    assert_eq!(audit["rules_sha256"], new["audit"]["rules_sha256"]);
    fs::write(&trace, data.replace(r#""Cartography""#, "123")).unwrap();
    assert!(!report(&["--report", "--audit"]).status.success());
}

#[test]
fn offline_report_cli_scores_saved_rows() {
    let dir = tempdir().unwrap();
    let run = dir.path().join("run");
    fs::create_dir_all(&run).unwrap();
    let meta = json!({
        "started": "2026-12-16T00:00:00",
        "set_hash": "e4cb14da4151",
        "multilingual": false,
        "queries": 1,
        "engines": ["pirgano", "other"],
        "baseline": "pirgano",
        "top_k": 8,
        "fetches": 3,
        "fetch_tokens": 3000,
        "timeout_s": 60,
        "pause_s": 2.0,
        "seed": 1,
        "web_engines": false,
        "free_search": "uvx free-search-mcp@1.0.1",
        "context_tokens": {"pirgano": 100, "other": 80}
    });
    fs::write(
        run.join("meta.json"),
        serde_json::to_string_pretty(&meta).unwrap(),
    )
    .unwrap();
    let rows = [
        json!({
            "qid": "017-en", "engine": "pirgano", "date": "2026-12-16",
            "calls": 1, "tokens": 30, "time_s": 1.0,
            "results": [{"title": "Redis", "url": "https://redis.io/x", "snippet": "port 6379 redis", "date": "2026-01-01"}],
            "fetched": [], "errors": [],
            "evidence_at": {"via": "snippet", "url": "https://redis.io/x", "s": 1.0, "calls": 1, "tokens": 30}
        }),
        json!({
            "qid": "017-en", "engine": "other", "date": "2026-12-16",
            "calls": 2, "tokens": 40, "time_s": 2.0,
            "results": [{"title": "Other", "url": "https://example.com", "snippet": "none", "date": null}],
            "fetched": [], "errors": ["search: failed"],
            "warnings": ["degraded providers: mojeek; coverage may be partial, retry later"],
            "evidence_at": null
        }),
    ];
    let body = rows
        .iter()
        .map(|row| serde_json::to_string(row).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(run.join("rows.jsonl"), body).unwrap();

    let output = Command::new(binary())
        .args(["agents", "--report"])
        .arg(&run)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let summary: Value =
        serde_json::from_str(&fs::read_to_string(run.join("summary.json")).unwrap()).unwrap();
    assert_eq!(summary["engines"]["pirgano"]["all"]["solved"], json!(1.0));
    assert_eq!(summary["engines"]["other"]["all"]["solved"], json!(0.0));
    assert_eq!(
        summary["engines"]["pirgano"]["all"]["authority_top3"],
        json!(1.0)
    );
    assert_eq!(summary["paired"]["other"]["only_baseline_solved"], json!(1));
    assert_eq!(summary["paired"]["other"]["solved_diff_ci95"], Value::Null);
    assert_eq!(
        summary["coverage_failures"]["by_engine"]["other"]["causes"]["search_error"],
        json!(1)
    );
    assert_eq!(
        summary["coverage_failures"]["by_engine"]["other"]["with_warnings"],
        json!(1)
    );
    assert_eq!(
        summary["coverage_failures"]["by_engine"]["pirgano"]["unsolved"],
        json!(0)
    );
    let markdown = fs::read_to_string(run.join("summary.md")).unwrap();
    assert!(markdown.contains("| pirgano | 1 | 1.0 | 1.0 |"));
    assert!(markdown.contains("## Coverage failures"));
    assert!(markdown.contains("| other | en | 1 | 0.0 | 1 | 1 | search_error=1 |"));
    assert!(markdown.contains("Query set e4cb14da4151, top_k 8, up to 3 fetches of 3000 tokens."));
    let inspect = |args: &[&str]| {
        Command::new(binary())
            .arg("inspect")
            .arg(&run)
            .args(args)
            .output()
            .unwrap()
    };
    let plain = inspect(&["017-en"]);
    assert!(
        plain.status.success(),
        "{}",
        String::from_utf8_lossy(&plain.stderr)
    );
    let decoded: Value = serde_json::from_slice(&plain.stdout).unwrap();
    let source = &decoded["cases"][0]["source"];
    assert_eq!(source["host"], "redis.io");
    assert_eq!(source["match"]["start_byte"], 0);
    assert_eq!(source["match"]["end_byte"], "Redis\nport 6379".len());
    assert!(!String::from_utf8_lossy(&plain.stdout).contains("6379 redis"));
    assert!(!String::from_utf8_lossy(&plain.stdout).contains("https://"));
    let text = inspect(&["017-en", "--show-text"]);
    let shown: Value = serde_json::from_slice(&text.stdout).unwrap();
    assert_eq!(
        shown["cases"][0]["source"]["excerpt"]["text"],
        "Redis\nport 6379 redis"
    );
    let other = inspect(&["017-en", "--engine", "other"]);
    let result: Value = serde_json::from_slice(&other.stdout).unwrap();
    assert!(result["cases"][0].get("source").is_none());
    assert!(!inspect(&["001-es"]).status.success());
    assert!(!inspect(&["017-en", "017-en"]).status.success());
    let review = |args: &[&str]| {
        Command::new(binary())
            .arg("review")
            .arg(&run)
            .arg(&run)
            .args(args)
            .output()
            .unwrap()
    };
    let public = review(&[]);
    let redacted: Value = serde_json::from_slice(&public.stdout).unwrap();
    assert_eq!(redacted["items"], json!([{"id":1}]));
    let private = review(&["--show-text"]);
    let packet: Value = serde_json::from_slice(&private.stdout).unwrap();
    assert_eq!(packet["packet_sha256"], redacted["packet_sha256"]);
    assert_eq!(packet["items"][0]["excerpt"], "Redis\nport 6379 redis");
    assert!(!review(&["--sample-size", "2"]).status.success());
    assert!(!review(&["--engine", "absent"]).status.success());
    let original = fs::read_to_string(run.join("rows.jsonl")).unwrap();
    fs::write(run.join("rows.jsonl"), original.replace("6379", "36379")).unwrap();
    assert!(!inspect(&["017-en"]).status.success());
    assert!(!review(&["--show-text"]).status.success());
}

#[test]
fn depth_accounts_for_failed_reads_duplicates_and_redirects_offline() {
    let dir = tempdir().unwrap();
    let run = dir.path();
    let meta = json!({"started":"2026-12-16T00:00:00","set_hash":"e4cb14da4151",
        "multilingual":false,"queries":2,"engines":["pirgano"],"baseline":"pirgano",
        "top_k":8,"fetches":3,"fetch_tokens":3000,"fixed_fetches":true,
        "fetch_attribution":"returned_url_v1","context_tokens":{"pirgano":42}});
    let row = json!({"qid":"017-en","engine":"pirgano","date":"2026-12-16","calls":4,
        "tokens":24,"time_s":1.0,"results":[
            {"url":"https://a.org/","title":"Redis","snippet":"port 36379"},
            {"url":"https://a.org/","title":"Redis","snippet":"port"},
            {"url":"https://b.org/","title":"Configuration","snippet":"server"},
            {"url":"https://c.org/","title":"More","snippet":"ports"}
        ],"errors":["fetch: Could not read https://a.org/timeout (HTTP 403): HTTP 403"],"fetched":[
            {"url":"https://redis.io/a","requested_url":"https://b.org/","text":"Redis port 6379"},
            {"url":"https://c.org/","text":"Redis port 6379"}
        ],"evidence_at":{"via":"snippet","url":"https://a.org/","source_index":1,"s":0.1,"calls":1,"tokens":2}});
    let empty = json!({"qid":"017-es","engine":"pirgano","date":"2026-12-16","calls":1,
        "tokens":3,"time_s":0.3,"results":[],"fetched":[],"errors":["search: timeout"],"evidence_at":null});
    let save = |meta: &Value, row: &Value| {
        fs::write(run.join("meta.json"), meta.to_string()).unwrap();
        fs::write(run.join("rows.jsonl"), format!("{row}\n{empty}\n")).unwrap();
        let out = Command::new(binary())
            .args(["agents", "--report"])
            .arg(run)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let depth = || {
        Command::new(binary())
            .arg("depth")
            .arg(run)
            .output()
            .unwrap()
    };
    save(&meta, &row);
    let output = depth();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["queries"], 2);
    assert!(!report.to_string().contains("https://"));
    let saved: Value =
        serde_json::from_slice(&fs::read(run.join("summary.json")).unwrap()).unwrap();
    for key in [
        "rows_sha256",
        "meta_sha256",
        "rules_sha256",
        "scorer_sha256",
    ] {
        assert_eq!(report[key], saved["evidence_audit"][key]);
    }
    assert_eq!(report["depth_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(report["top_k"], 8);
    let steps = report["curve"].as_array().unwrap();
    assert_eq!(steps.len(), 4);
    for (i, s) in steps.iter().enumerate() {
        assert_eq!(s["attempts"], i);
        assert_eq!(s["failed_attempts"], usize::from(i > 0));
        assert_eq!(s["reads"], i.saturating_sub(1));
        if i > 0 {
            assert_eq!(s["failure_labels"], json!({"forbidden":1}));
        }
        assert_eq!(s["any_candidate"], usize::from(i >= 2));
        assert_eq!(s["page_candidate"], usize::from(i >= 2));
        assert_eq!(s["added_candidates"], usize::from(i == 2));
        assert_eq!(s["listed_page_candidate"], usize::from(i >= 2));
    }
    let mut stale = row.clone();
    stale["tokens"] = json!(1000);
    fs::write(run.join("rows.jsonl"), format!("{stale}\n{empty}\n")).unwrap();
    let invalid = depth();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("stale"));
    let mut overlap = row.clone();
    overlap["results"][0]["snippet"] = json!("Redis port 6379");
    save(&meta, &overlap);
    let overlap_report: Value = serde_json::from_slice(&depth().stdout).unwrap();
    assert_eq!(overlap_report["curve"][0]["any_candidate"], 1);
    assert_eq!(overlap_report["curve"][0]["page_candidate"], 0);
    assert_eq!(overlap_report["curve"][2]["page_candidate"], 1);
    assert_eq!(overlap_report["curve"][2]["added_candidates"], 0);
    let mut broken = row.clone();
    broken["calls"] = json!(3);
    save(&meta, &broken);
    assert!(!depth().status.success());
    broken = row.clone();
    broken["fetched"][0]["requested_url"] = json!("https://other.invalid/");
    save(&meta, &broken);
    assert!(!depth().status.success());
    let mut early = meta;
    early["fixed_fetches"] = json!(false);
    save(&early, &row);
    assert!(!depth().status.success());
}

#[cfg(unix)]
fn fake_mcp(dir: &Path, title: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join(format!("fake-{title}.sh"));
    fs::write(
            &script,
            r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id": \([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method": "initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"instructions":"fake","capabilities":{}}}\n' "$id" ;;
    *'"method": "notifications/initialized"'*) ;;
    *'"method": "tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"web_search","description":"search"},{"name":"web_fetch","description":"fetch"}]}}\n' "$id" ;;
    *'"method": "tools/call"'*)
      if printf '%s\n' "$line" | grep -q 'web_fetch'; then
        printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"{\\"url\\":\\"https://other.example.com/b\\",\\"title\\":\\"Fetched\\",\\"content\\":\\"too many requests\\"}"}]}}\n' "$id"
      else
        printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"{\\"results\\":[{\\"title\\":\\"First\\",\\"url\\":\\"https://example.com/a\\",\\"snippet\\":\\"nothing\\",\\"published_at\\":\\"2026-01-02\\"}]}"}]}}\n' "$id"
      fi ;;
  esac
done
"#.replace("First",title),
        )
        .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[cfg(unix)]
#[test]
fn agents_refuse_duplicate_engines_and_an_executable_changed_during_collection() {
    let dir = tempdir().unwrap();
    let script = fake_mcp(dir.path(), "First");
    let run = dir.path().join("run");
    let make = || {
        let mut cmd = Command::new(binary());
        cmd.args([
            "agents",
            "--smoke",
            "--pause",
            "0",
            "--timeout",
            "5",
            "--bin",
        ])
        .arg(&script)
        .arg("--out")
        .arg(&run);
        cmd
    };
    let duplicated = make()
        .args(["--engines", "pirgano,pirgano"])
        .output()
        .unwrap();
    assert!(!duplicated.status.success());
    assert!(String::from_utf8_lossy(&duplicated.stderr).contains("duplicate engine"));
    assert!(!run.join("rows.jsonl").exists());
    // Simulate replacing a wrapper after the initial executable hash.
    let body = fs::read_to_string(&script).unwrap().replace(
        "#!/bin/sh\n",
        "#!/bin/sh\nif [ \"$1\" = mcp ]; then echo '# changed' >> \"$0\"; fi\n",
    );
    fs::write(&script, body).unwrap();
    let changed = make().output().unwrap();
    assert!(!changed.status.success());
    assert!(String::from_utf8_lossy(&changed.stderr).contains("executable changed"));
    assert!(run.join("invalid-meta.json").is_file());
    assert!(run.join("rows.jsonl").is_file());
    assert!(!run.join("summary.json").exists());
    assert!(!make().arg("--resume").output().unwrap().status.success());
    let replay = Command::new(binary())
        .args(["agents", "--report"])
        .arg(&run)
        .output()
        .unwrap();
    assert!(!replay.status.success());
}

#[cfg(unix)]
#[test]
fn places_comparison_checks_full_inputs_and_reports_paired_denominators() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let sample = dir.join("sample.jsonl");
    let input = r#"{"name":"First","latitude":5,"longitude":2,"website":"example.com/a"}
{"name":"Other","latitude":7,"longitude":3}
"#;
    fs::write(&sample, input).unwrap();
    let a = dir.join("a.jsonl");
    let b = dir.join("b.jsonl");
    let run = |path: &Path| {
        let mut cmd = Command::new(binary());
        cmd.args(["places-quality", "--sample"])
            .arg(&sample)
            .arg("--out")
            .arg(path);
        cmd
    };
    for (p, title) in [(&a, "First"), (&b, "Other")] {
        let out = run(p)
            .args(["--interval", "0", "--timeout", "5", "--bin"])
            .arg(fake_mcp(dir, title))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let compare = |old: &Path| {
        run(&b)
            .args(["--report", "--audit", "--compare"])
            .arg(old)
            .output()
            .unwrap()
    };
    let output = compare(&a);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    for private in ["First", "Other", "example.com"] {
        assert!(!text.contains(private));
    }
    let report: Value = serde_json::from_str(&text).unwrap();
    let counts = &report["comparison"]["signals"];
    assert_eq!(
        counts["whole_name_at_3"],
        json!({"n":2,"both":0,"baseline_only":1,"candidate_only":1,"neither":0})
    );
    assert_eq!(
        counts["website_path_at_3"],
        json!({"n":1,"both":1,"baseline_only":0,"candidate_only":0,"neither":0})
    );
    assert_eq!(counts["name_and_locality_at_3"]["n"], 0);
    assert_eq!(report["audit"]["capture"]["protocol"]["keyless"], true);
    assert_ne!(
        report["audit"]["capture"]["executable_sha256"],
        report["comparison"]["baseline"]["executable_sha256"]
    );
    assert!(!compare(&b).status.success());
    fs::write(&sample, input.replace("\"latitude\":5", "\"latitude\":6")).unwrap();
    assert!(!compare(&a).status.success());
    fs::write(&sample, input).unwrap();
    let sidecar = dir.join("a.jsonl.meta.json");
    let original = fs::read(&sidecar).unwrap();
    let mut changed: Value = serde_json::from_slice(&original).unwrap();
    changed["protocol"]["typed"] = json!(true);
    fs::write(&sidecar, changed.to_string()).unwrap();
    assert!(!compare(&a).status.success());
    fs::remove_file(&sidecar).unwrap();
    assert!(!compare(&a).status.success());
    assert!(
        run(&a)
            .args(["--report", "--audit"])
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::write(&sidecar, original).unwrap();
    assert!(compare(&a).status.success());
    let rows = fs::read_to_string(&a)
        .unwrap()
        .replace("nothing", "changed");
    fs::write(&a, rows).unwrap();
    assert!(!compare(&a).status.success());
    assert!(run(&a).arg("--report").output().unwrap().status.success());
}

#[cfg(unix)]
#[test]
fn duckduckgo_keeps_one_html_engine_and_recording_is_explicit() {
    use bench_search::{
        agents::{SelectOptions, select},
        dataset::agents_suite,
    };
    use sha2::{Digest, Sha256};
    let temp = tempdir().unwrap();
    let queries = select(
        &agents_suite().queries,
        &SelectOptions {
            smoke: false,
            multilingual: false,
            lang: Some("en".to_string()),
            limit: Some(1),
            seed: 290,
        },
    );
    fs::write(
        temp.path().join("sample.json"),
        json!({"queries":[queries[0].query]}).to_string(),
    )
    .unwrap();
    let script = fake_mcp(temp.path(), "One");
    let probe = r#"#!/bin/sh
set -eu
if [ "$1" = --version ]; then echo test; exit 0; fi
test "$PIRGANO_KEYLESS" = 1
test -z "${PIRGANO_CONFIG-}"
case "$1" in
  --config)
    test "$3" = mcp
    test -z "${PIRGANO_ENABLE_WEB_ENGINES-}"
    test -f "$2"
    if test -n "${PIRGANO_RECORD_DIR-}"; then
      cp "$2" "$PIRGANO_RECORD_DIR/preset"
      cp "$(dirname "$0")/sample.json" "$PIRGANO_RECORD_DIR/record.json"
    fi ;;
  mcp)
    test "$PIRGANO_ENABLE_WEB_ENGINES" = 0
    test -z "${PIRGANO_RECORD_DIR-}" ;;
  *) exit 2 ;;
esac
"#;
    let original = fs::read_to_string(&script).unwrap();
    fs::write(&script, original.replacen("#!/bin/sh\n", probe, 1)).unwrap();
    let run = |sub: &str, flags: &[&str]| {
        Command::new(binary())
            .env("PIRGANO_CONFIG", "untrusted-user-configuration.toml")
            .env("PIRGANO_ENABLE_WEB_ENGINES", "1")
            .env("PIRGANO_RECORD_DIR", temp.path().join("inherited"))
            .args([
                "agents",
                "--lang",
                "en",
                "--seed",
                "290",
                "--limit",
                "1",
                "--fetches",
                "0",
                "--timeout",
                "4",
                "--bin",
            ])
            .arg(&script)
            .arg("--out")
            .arg(temp.path().join(sub))
            .args(flags)
            .output()
            .unwrap()
    };
    let measure = |sub: &str, flags: &[&str]| {
        let out = run(sub, flags);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let path = temp.path().join(sub);
        let row: Value =
            serde_json::from_slice(&fs::read(path.join("rows.jsonl")).unwrap()).unwrap();
        assert_eq!(row["calls"], 1);
        assert_eq!(row["errors"], json!([]));
        serde_json::from_slice::<Value>(&fs::read(path.join("meta.json")).unwrap()).unwrap()
    };
    let base = measure("base", &[]);
    assert_eq!(base["pause_s"], 2.0);
    assert_eq!(base["web_engines"], false);
    assert_eq!(base["record_providers"], false);
    assert!(!temp.path().join("base/providers").exists());
    let ddg = measure("with records", &["--duckduckgo", "--record-providers"]);
    assert_eq!(ddg["pause_s"], 3.0);
    assert_eq!(ddg["web_engines"], true);
    assert_eq!(ddg["duckduckgo_only"], true);
    assert_eq!(ddg["harness_retries"], 0);
    assert_eq!(ddg["record_providers"], true);
    assert_eq!(ddg["provider_inputs"]["count"], 1);
    let preset = fs::read(temp.path().join("with records/providers/preset")).unwrap();
    assert_eq!(
        preset,
        include_bytes!("../../../examples/duckduckgo-wait.toml")
    );
    assert_eq!(
        ddg["html_preset_sha256"],
        format!("{:x}", Sha256::digest(preset))
    );
    let custom = measure("custom", &["--duckduckgo", "--pause", "0.75"]);
    assert_eq!(custom["pause_s"], 0.75);
    assert!(!temp.path().join("custom/providers").exists());
    assert!(!temp.path().join("inherited").exists());
    for flags in [
        vec!["--duckduckgo", "--web-engines"],
        vec!["--duckduckgo", "--engines", "free-search"],
        vec!["--record-providers", "--engines", "free-search"],
    ] {
        assert!(!run("invalid", &flags).status.success());
    }
    for flags in [
        vec![
            "--resume",
            "--web-engines",
            "--pause",
            "3",
            "--record-providers",
        ],
        vec!["--resume", "--duckduckgo"],
    ] {
        assert!(!run("with records", &flags).status.success());
    }
    assert!(
        run(
            "with records",
            &["--resume", "--duckduckgo", "--record-providers"]
        )
        .status
        .success()
    );
    let recorded = temp.path().join("with records");
    let restart = || {
        run(
            "with records",
            &["--resume", "--duckduckgo", "--record-providers"],
        )
    };
    let pending = recorded.join(".provider-in-flight");
    fs::write(&pending, []).unwrap();
    let failed = restart();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("interrupted provider request"));
    fs::remove_file(pending).unwrap();
    let manifest = recorded.join("meta.json");
    let mut interrupted = ddg.clone();
    interrupted
        .as_object_mut()
        .unwrap()
        .remove("provider_inputs");
    fs::write(&manifest, interrupted.to_string()).unwrap();
    assert!(restart().status.success());
    let recovered: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(recovered["provider_manifest_recovered"], true);
    assert_eq!(recovered["provider_inputs"], ddg["provider_inputs"]);
    let record = recorded.join("providers/record.json");
    let bytes = fs::read(&record).unwrap();
    fs::write(&record, [bytes.as_slice(), b" "].concat()).unwrap();
    assert!(String::from_utf8_lossy(&restart().stderr).contains("fingerprint changed"));
    fs::write(&record, bytes).unwrap();
    let rows = recorded.join("rows.jsonl");
    fs::write(&rows, b"{").unwrap();
    let failed = restart();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("orphan or duplicate"));
    assert_eq!(fs::read(rows).unwrap(), b"{");
}

#[test]
fn agents_cli_runs_fake_mcp_and_resumes() {
    #[cfg(not(unix))]
    return;
    #[cfg(unix)]
    {
        let dir = tempdir().unwrap();
        let script = fake_mcp(dir.path(), "First");
        let run = dir.path().join("run");
        let args = [
            "agents",
            "--smoke",
            "--free-search",
            "/definitely/absent/optional-comparator",
            "--bin",
            script.to_str().unwrap(),
            "--out",
            run.to_str().unwrap(),
            "--pause",
            "0",
            "--fetch-tokens",
            "20",
            "--timeout",
            "5",
        ];
        let output = Command::new(binary()).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let meta: Value =
            serde_json::from_str(&fs::read_to_string(run.join("meta.json")).unwrap()).unwrap();
        assert!(meta["context_tokens"]["pirgano"].as_u64().unwrap() > 0);
        assert_eq!(meta["engines"], json!(["pirgano"]));
        assert_eq!(meta["queries"], json!(2));
        let rows: Vec<Value> = fs::read_to_string(run.join("rows.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["calls"], json!(2));
        assert_eq!(rows[0]["evidence_at"]["via"], json!("fetch"));
        assert_eq!(rows[0]["evidence_at"]["url"], "https://other.example.com/b");
        assert_eq!(rows[0]["fetched"][0]["url"], "https://other.example.com/b");
        assert_eq!(
            rows[0]["fetched"][0]["requested_url"],
            "https://example.com/a"
        );
        assert_eq!(meta["fetch_attribution"], "returned_url_v1");
        assert_eq!(rows[1]["evidence_at"], Value::Null);
        let summary: Value =
            serde_json::from_str(&fs::read_to_string(run.join("summary.json")).unwrap()).unwrap();
        assert_eq!(summary["engines"]["pirgano"]["all"]["n"], json!(2));
        assert_eq!(summary["engines"]["pirgano"]["all"]["solved"], json!(0.5));

        assert_eq!(
            summary["evidence_audit"]["rows_sha256"]
                .as_str()
                .unwrap()
                .len(),
            64
        );
        let meta: Value =
            serde_json::from_slice(&fs::read(run.join("meta.json")).unwrap()).unwrap();
        assert_eq!(meta["pirgano_keyless"], true);
        assert_eq!(meta["harness_retries"], 0);
        assert_eq!(
            meta["pirgano_executable_sha256"].as_str().unwrap().len(),
            64
        );
        assert_eq!(meta["selection_sha256"].as_str().unwrap().len(), 64);
        assert_eq!(meta["collector_sha256"].as_str().unwrap().len(), 64);
        assert_eq!(meta["resume_after_rows"], json!([]));
        // Without --resume an existing run is rejected.
        let rejected = Command::new(binary()).args(args).output().unwrap();
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("already has results"));

        // Resume skips already recorded pairs and keeps the original start time.
        let started = meta["started"].clone();
        let mut resume_args: Vec<&str> = args.to_vec();
        resume_args.push("--resume");
        let writer = fs::File::options()
            .write(true)
            .open(run.join(".collector.lock"))
            .unwrap();
        writer.try_lock().unwrap();
        for opts in [
            &resume_args[..],
            &["agents", "--report", run.to_str().unwrap()],
        ] {
            let busy = Command::new(binary()).args(opts).output().unwrap();
            assert!(!busy.status.success());
            assert!(String::from_utf8_lossy(&busy.stderr).contains("busy"));
        }
        drop(writer);
        let resumed = Command::new(binary()).args(&resume_args).output().unwrap();
        assert!(
            resumed.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&resumed.stderr)
        );
        let new_meta: Value =
            serde_json::from_str(&fs::read_to_string(run.join("meta.json")).unwrap()).unwrap();
        assert_eq!(new_meta["started"], started);
        assert_eq!(new_meta["resume_after_rows"], json!([]));
        assert_eq!(
            fs::read_to_string(run.join("rows.jsonl"))
                .unwrap()
                .lines()
                .count(),
            2
        );
        assert!(!String::from_utf8_lossy(&resumed.stderr).contains("ok via"));

        // A killed process may leave a partial UTF-8 character inside the last JSON string.
        // A report must refuse it and only a compatible resume can repair the tail.
        let path = run.join("rows.jsonl");
        let first = serde_json::to_string(&rows[0]).unwrap() + "\n";
        let mut broken = first.as_bytes().to_vec();
        broken.extend_from_slice(b"{\"qid\":\"\xe6\x97");
        fs::write(&path, &broken).unwrap();
        assert!(
            !Command::new(binary())
                .args(["agents", "--report"])
                .arg(&run)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            !Command::new(binary())
                .args(&resume_args)
                .args(["--seed", "3"])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert_eq!(fs::read(&path).unwrap(), broken);
        let repaired = Command::new(binary()).args(&resume_args).output().unwrap();
        assert!(
            repaired.status.success(),
            "{}",
            String::from_utf8_lossy(&repaired.stderr)
        );
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.starts_with(&first));
        let repaired_meta: Value =
            serde_json::from_slice(&fs::read(run.join("meta.json")).unwrap()).unwrap();
        assert_eq!(repaired_meta["resume_after_rows"], json!([1]));
        assert_eq!(saved.lines().count(), 2);
        assert_eq!(
            serde_json::from_str::<Value>(saved.lines().nth(1).unwrap()).unwrap()["qid"],
            rows[1]["qid"]
        );
        fs::write(&path, format!("{first}{{\n")).unwrap();
        assert!(
            !Command::new(binary())
                .args(&resume_args)
                .output()
                .unwrap()
                .status
                .success()
        );
        fs::write(&path, saved.trim_end()).unwrap();

        // An old meta without interleave_langs resumes with the default (false).
        let mut legacy_meta = new_meta.clone();
        legacy_meta
            .as_object_mut()
            .unwrap()
            .remove("interleave_langs");
        fs::write(
            run.join("meta.json"),
            serde_json::to_string_pretty(&legacy_meta).unwrap(),
        )
        .unwrap();
        let legacy_resumed = Command::new(binary()).args(&resume_args).output().unwrap();
        assert!(
            legacy_resumed.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&legacy_resumed.stderr)
        );

        let interleaved_run = dir.path().join("interleaved");
        let mut interleaved_args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let out_index = interleaved_args
            .iter()
            .position(|arg| arg == "--out")
            .unwrap()
            + 1;
        interleaved_args[out_index] = interleaved_run.to_string_lossy().into_owned();
        interleaved_args.push("--interleave-langs".into());
        let interleaved = Command::new(binary())
            .args(&interleaved_args)
            .output()
            .unwrap();
        assert!(
            interleaved.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&interleaved.stderr)
        );
        let interleaved_meta: Value =
            serde_json::from_str(&fs::read_to_string(interleaved_run.join("meta.json")).unwrap())
                .unwrap();
        assert_eq!(interleaved_meta["interleave_langs"], json!(true));
    }
}

#[test]
fn bad_arguments_and_missing_report_files_fail() {
    let missing_sample = Command::new(binary())
        .args(["places-speed", "--out", "unused.json"])
        .output()
        .unwrap();
    assert!(!missing_sample.status.success());
    assert!(String::from_utf8_lossy(&missing_sample.stderr).contains("--sample"));
    let bad = Command::new(binary())
        .args(["agents", "--top-k", "0"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("invalid result count"));

    let missing = Command::new(binary())
        .args([
            "places-quality",
            "--sample",
            "/definitely/missing/sample.jsonl",
            "--out",
            "/tmp/out.jsonl",
        ])
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("No such file"));

    let dir = tempdir().unwrap();
    let report_missing = Command::new(binary())
        .args(["agents", "--report"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!report_missing.status.success());
    assert!(!Path::new(&dir.path().join("meta.json")).exists());
}

#[test]
fn report_preserves_a_recorded_match_and_flags_an_unrelated_version() {
    let dir = tempdir().unwrap();
    let run = dir.path();
    let meta = json!({"queries":1,"engines":["pirgano"],"set_hash":bench_search::dataset::AGENTS_SET_HASH});
    let row = json!({
        "qid":"099-en", "engine":"pirgano","date":"2026-12-16",
        "results":[{"url":"https://example.org/post","title":"Kubernetes issue",
                    "snippet":"Minishift release 1.34.3, Kubernetes version is 1.11."}],
        "evidence_at":{"via":"snippet","url":"https://example.org/post","s":0.8}
    });
    fs::write(run.join("meta.json"), meta.to_string()).unwrap();
    fs::write(run.join("rows.jsonl"), row.to_string()).unwrap();
    let output = Command::new(binary())
        .args(["agents", "--report"])
        .arg(run)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value =
        serde_json::from_slice(&fs::read(run.join("summary.json")).unwrap()).unwrap();
    assert_eq!(report["engines"]["pirgano"]["all"]["solved"], 1.0);
    assert_eq!(report["evidence_audit"]["version"], 4);
    assert_eq!(
        report["evidence_audit"]["cases"][0]["status"],
        "unconfirmed"
    );
    assert!(
        fs::read_to_string(run.join("summary.md"))
            .unwrap()
            .contains("kubernetes_release | unconfirmed")
    );
    assert_eq!(
        fs::read_to_string(run.join("rows.jsonl")).unwrap(),
        row.to_string()
    );
}

#[cfg(unix)]
#[test]
fn inline_pages_only_call_search_and_replay_both_views_offline() {
    let dir = tempdir().unwrap();
    let script = fake_mcp(dir.path(), "Single");
    let run = dir.path().join("run");
    let args = [
        "agents",
        "--smoke",
        "--bin",
        script.to_str().unwrap(),
        "--out",
        run.to_str().unwrap(),
        "--pause",
        "0",
        "--timeout",
        "5",
        "--inline-pages",
        "2",
    ];
    let command = |extra: &[&str]| {
        Command::new(binary())
            .args(args)
            .args(extra)
            .output()
            .unwrap()
    };
    for extra in [
        vec!["--fixed-fetches"],
        vec!["--fetches", "1"],
        vec!["--fetch-tokens", "100"],
        vec!["--engines", "free-search"],
    ] {
        assert!(!command(&extra).status.success());
    }
    assert!(!run.exists());
    let response = json!({
        "results":[
             {"title":"HTTP 429","snippet":"HTTP 429 Too many requests","url":"https://example.com/a"},
             {"title":"Documentation","snippet":"","url":"https://example.com/b"}],
        "pages":[
             {"url":"https://example.com/miss","focus_matched":false,"content":"Unfocused private fallback"},
             {"url":"https://final.example/c","title":"hidden page title","focus_matched":true,"content":"Luz 299 792 458 metros por segundo."}],
        "warnings":["example warning"]});
    let text = fs::read_to_string(&script).unwrap();
    let start = text.find("      if printf").unwrap();
    let end = text.find("      fi ;;").unwrap();
    let reply = json!({"result":{"content":[{"type":"text","text":response.to_string()}]}});
    let encoded = serde_json::to_string(&reply["result"]).unwrap();
    let shell = format!(
        "{}      printf '%s\\n' \"$line\" >> \"$0.calls\"\n      printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":%s}}\\n' \"$id\" '{}' ;;\n{}",
        &text[..start],
        encoded,
        &text[end + "      fi ;;".len()..]
    );
    fs::write(&script, shell).unwrap();
    let output = command(&[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let calls = || fs::read_to_string(script.with_extension("sh.calls")).unwrap();
    assert_eq!(calls().lines().count(), 2);
    for line in calls().lines() {
        let call: Value = serde_json::from_str(line).unwrap();
        let params = &call["params"];
        assert_eq!(params["name"], "web_search");
        assert_eq!(params["arguments"]["fetch_top"], 2);
        assert_eq!(params["arguments"]["max_tokens"], 4000);
        assert!(params["arguments"].get("lang").is_none());
    }
    let file = |name: &str| fs::read_to_string(run.join(name)).unwrap();
    let meta: Value = serde_json::from_str(&file("meta.json")).unwrap();
    assert_eq!(meta["fetches"], 0);
    assert_eq!(meta["inline_pages"], 2);
    let summary = file("summary.json");
    let parsed: Value = serde_json::from_str(&summary).unwrap();
    let counts = &parsed["inline_pages"]["all"];
    assert_eq!(counts["queries"], 2);
    assert_eq!(counts["preview_candidate"], 1);
    assert_eq!(counts["page_only"], 1);
    assert_eq!(counts["any_candidate"], 2);
    assert_eq!(counts["first_candidate"], 2);
    assert_eq!(counts["pages_returned"], 4);
    assert_eq!(counts["unfocused_pages"], 2);
    assert_eq!(counts["with_warnings"], 2);
    assert_eq!(
        parsed["inline_pages"]["report_sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    assert_eq!(
        parsed["inline_pages"]["collector_sha256"],
        meta["collector_sha256"]
    );
    assert_eq!(
        parsed["inline_pages"]["budget_check"],
        "lite_page_shares_v1"
    );
    let review = |extra: &[&str]| {
        Command::new(binary())
            .arg("inline-review")
            .arg(&run)
            .args(extra)
            .output()
            .unwrap()
    };
    let hidden: Value = serde_json::from_slice(&review(&[]).stdout).unwrap();
    let shown: Value = serde_json::from_slice(&review(&["--show-text"]).stdout).unwrap();
    assert_eq!(hidden["queries"], 2);
    assert_eq!(hidden["intents"], 2);
    assert_eq!(hidden["items"], json!([{"id":1},{"id":2}]));
    assert_eq!(hidden["packet_sha256"], shown["packet_sha256"]);
    assert!(!shown.to_string().contains("example/"));
    assert!(!shown.to_string().contains("example warning"));
    assert!(!shown.to_string().contains("Unfocused private"));
    let paths = ["left.json", "right.json"].map(|p| dir.path().join(p));
    for path in &paths {
        fs::write(
            path,
            json!({"packet_sha256":shown["packet_sha256"],
            "ratings":[{"id":1,"rating":"full"},{"id":2,"rating":"full"}]})
            .to_string(),
        )
        .unwrap();
    }
    let left = paths[0].to_str().unwrap();
    let right = paths[1].to_str().unwrap();
    let both = ["--ratings", left, "--ratings", right];
    assert!(
        !review(&["--ratings", left, "--ratings", left])
            .status
            .success()
    );
    assert!(
        !review(&["--ratings", left, "--seed", "291"])
            .status
            .success()
    );
    let graded: Value = serde_json::from_slice(&review(&both).stdout).unwrap();
    assert_eq!(graded["unanimous_full"]["by_run"], json!([1, 2]));
    assert_eq!(
        graded["support_change"]["by_language"]["es"]["by_run"],
        json!([0, 1])
    );
    assert_eq!(
        graded["support_change"]["by_language"]["en"]["by_run"],
        json!([1, 1])
    );
    assert_eq!(graded["agreement"]["equal"], 2);
    let mut broken = parsed.clone();
    broken["inline_pages"]["all"]["any_candidate"] = json!(1);
    fs::write(run.join("summary.json"), broken.to_string()).unwrap();
    assert!(!review(&both).status.success());
    fs::write(run.join("summary.json"), &summary).unwrap();
    let rows = file("rows.jsonl");
    assert!(!rows.contains("Unfocused private") && !rows.contains("hidden page title"));
    for line in rows.lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        assert_eq!(row["calls"], 1);
        assert_eq!(row["evidence_at"]["calls"], 1);
        assert_eq!(row["fetched"][0]["url"], "https://final.example/c");
        if row["qid"] == "029-es" {
            assert_eq!(row["evidence_at"]["url"], "https://final.example/c");
        }
    }
    let report = || {
        Command::new(binary())
            .args(["agents", "--report", run.to_str().unwrap()])
            .output()
            .unwrap()
    };
    assert!(report().status.success());
    assert_eq!(summary, file("summary.json"));
    assert!(
        !Command::new(binary())
            .arg("depth")
            .arg(&run)
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::write(run.join(".provider-in-flight"), "").unwrap();
    assert!(!command(&["--resume"]).status.success());
    fs::remove_file(run.join(".provider-in-flight")).unwrap();
    assert!(
        !command(&["--resume", "--fetch-tokens", "2000"])
            .status
            .success()
    );
    for key in ["calls", "evidence_at", "inline"] {
        let mut r: Value = serde_json::from_str(rows.lines().next().unwrap()).unwrap();
        r[key] = json!(2);
        fs::write(
            run.join("rows.jsonl"),
            format!("{}\n{}\n", r, rows.lines().nth(1).unwrap()),
        )
        .unwrap();
        assert!(!report().status.success(), "{key}");
    }
    assert_eq!(calls().lines().count(), 2);
}

#[cfg(unix)]
#[test]
fn recorded_failure_survives_resume_without_claiming_replay_or_repeating_a_call() {
    let dir = tempdir().unwrap();
    let script = fake_mcp(dir.path(), "Failure");
    let run = dir.path().join("run");
    let source = fs::read_to_string(&script).unwrap();
    let start = source.find("      if printf").unwrap();
    let end = source.find("      fi ;;").unwrap() + "      fi ;;".len();
    let q = bench_search::dataset::suite(false)
        .queries
        .into_iter()
        .find(|q| q.id == "029-es")
        .unwrap();
    fs::write(
        dir.path().join("one.json"),
        json!({"queries":[q.query]}).to_string(),
    )
    .unwrap();
    let calls = script.with_extension("sh.calls");
    let reply = r#"      echo search >> "$0.calls"
      if test "$(wc -l < "$0.calls")" = 1; then
        printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"search timeout"}}\n' "$id"
      else
        cp "$(dirname "$0")/one.json" "$PIRGANO_RECORD_DIR/second.json"
        printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"{\"results\":[]}"}]}}\n' "$id"
      fi ;;"#;
    fs::write(
        &script,
        format!("{}{}{}", &source[..start], reply, &source[end..]),
    )
    .unwrap();
    let collect = |extra: &[&str]| {
        Command::new(binary())
            .args([
                "agents",
                "--smoke",
                "--record-providers",
                "--inline-pages",
                "2",
                "--pause",
                "0",
                "--timeout",
                "4",
                "--bin",
            ])
            .arg(&script)
            .arg("--out")
            .arg(&run)
            .args(extra)
            .output()
            .unwrap()
    };
    let first = collect(&[]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let path = run.join("rows.jsonl");
    let original = fs::read_to_string(&path).unwrap();
    let metadata = run.join("meta.json");
    let mut m: Value = serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
    assert_eq!(m["provider_inputs"]["count"], 1);
    assert_eq!(m["provider_inputs"]["missing_after_search_error"], 1);
    let summary: Value =
        serde_json::from_slice(&fs::read(run.join("summary.json")).unwrap()).unwrap();
    assert_eq!(summary["inline_pages"]["all"]["queries"], 2);
    assert_eq!(summary["inline_pages"]["all"]["tool_errors"], 1);
    assert_eq!(summary["inline_pages"]["all"]["empty_results"], 1);
    assert!(collect(&["--resume"]).status.success());
    assert_eq!(fs::read_to_string(&calls).unwrap().lines().count(), 2);
    // Reproduce a stop immediately after writing the failed row. Only the
    // outstanding successful query may be sent by this new collection.
    m.as_object_mut().unwrap().remove("provider_inputs");
    fs::write(&metadata, m.to_string()).unwrap();
    fs::remove_file(run.join("providers/second.json")).unwrap();
    fs::write(&path, format!("{}\n", original.lines().next().unwrap())).unwrap();
    let resumed = collect(&["--resume"]);
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert_eq!(fs::read_to_string(&calls).unwrap().lines().count(), 3);
    assert_eq!(
        fs::read_to_string(path).unwrap().lines().next(),
        original.lines().next()
    );
    fs::remove_file(run.join("providers/second.json")).unwrap();
    assert!(!collect(&["--resume"]).status.success());
    assert_eq!(fs::read_to_string(&calls).unwrap().lines().count(), 3);
}
