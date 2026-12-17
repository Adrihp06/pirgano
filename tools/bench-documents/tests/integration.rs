use bench_documents::bench::{
    Launch, WarmRuntime, detect_version, resolve_bin, resolve_project_root, runtime_env,
    write_quality_recipe, write_runtime_config,
};
use bench_documents::fixtures::{default_fixtures_dir, load_fixtures, verify_reference};
use bench_documents::metrics::run_cold;
use bench_documents::scoring::{coverage, quality_value, score_result};
use bench_documents::server::FixtureServer;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

fn project_root() -> PathBuf {
    resolve_project_root(None)
}

fn existing_binary(root: &std::path::Path) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PIRGANO_BIN") {
        let candidate = PathBuf::from(path);
        assert!(
            candidate.is_file(),
            "PIRGANO_BIN is not a file: {}",
            candidate.display()
        );
        return Some(candidate.canonicalize().expect("resolve PIRGANO_BIN"));
    }
    let candidate = resolve_bin(root, None);
    candidate.is_file().then_some(candidate)
}

#[test]
fn all_seven_scenarios_cold_and_warm_quality() {
    let root = project_root();
    let Some(binary) = existing_binary(&root) else {
        return;
    };
    let fixtures = load_fixtures(&default_fixtures_dir(&root), &root, None, true).unwrap();
    verify_reference(&fixtures).unwrap();
    let mut server = FixtureServer::new(&fixtures).unwrap();
    server.start();
    let base = server.base();
    let temp = tempfile::Builder::new()
        .prefix("bench-documents-it-")
        .tempdir()
        .unwrap();
    let home = temp.path().join("home");
    fs::create_dir_all(home.join(".cache")).unwrap();
    fs::create_dir_all(home.join(".config")).unwrap();
    let config = write_runtime_config(temp.path()).unwrap();
    let _quality_recipe = write_quality_recipe(temp.path(), &fixtures.recipe_text).unwrap();
    let env = runtime_env(&home, temp.path());
    for scenario in &fixtures.scenarios {
        let cmd = vec![
            binary.display().to_string(),
            "-c".into(),
            config.display().to_string(),
            "scrape".into(),
            scenario.url(&base),
            "--recipe".into(),
            fixtures.recipe_path.display().to_string(),
        ];
        let cold = run_cold(&cmd, &env, &root, Duration::from_secs(30)).unwrap();
        assert_eq!(cold.returncode, 0, "{}: {}", scenario.name, cold.stderr);
        let result: Value = serde_json::from_str(cold.stdout.trim()).unwrap();
        let score = score_result(&fixtures, scenario, Some(&result)).unwrap();
        assert!(score.complete, "{}: {score:?}", scenario.name);
    }
    let mut runtime = WarmRuntime::start(
        Launch {
            bin: &binary,
            config: &config,
            env: &env,
            project_root: &root,
            timeout: Duration::from_secs(30),
        },
        fixtures.recipe_json(false).unwrap(),
        fixtures.recipe_json(true).unwrap(),
        serde_json::json!({"pirgano": detect_version(&binary, &root)}),
    )
    .unwrap();
    for scenario in &fixtures.scenarios {
        let url = scenario.url(&base);
        let (seconds, _cpu, envelope, _pss) = runtime.call(&url, true).unwrap();
        assert!(seconds > 0.0);
        let result = envelope.get("result").cloned().unwrap();
        let score = score_result(&fixtures, scenario, Some(&result)).unwrap();
        assert!(score.complete, "{}: {score:?}", scenario.name);
        let cov = coverage(Some(&result), &fixtures, scenario).unwrap();
        assert!(cov.coverage_num > 0);
        assert_eq!(cov.texts_found, cov.texts_expected);
        let quality = quality_value(&score, Some(&cov));
        assert_eq!(quality.get("complete").and_then(Value::as_bool), Some(true));
    }
    runtime.close();
    server.stop();
}

#[test]
fn fixture_check_cli_and_recipe_hashes() {
    let root = project_root();
    let fixtures = load_fixtures(&default_fixtures_dir(&root), &root, None, true).unwrap();
    assert_eq!(fixtures.scenarios.len(), 7);
    assert_eq!(fixtures.recipe_sha256.len(), 64);
    for doc in &fixtures.docs {
        assert!(doc.fields.contains_key("expediente"));
        assert!(doc.fields.contains_key("valor_estimado_eur"));
        assert!(doc.fields.contains_key("plazo"));
    }
}
