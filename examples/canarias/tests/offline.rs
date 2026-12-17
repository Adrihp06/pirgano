use bench_documents::fixtures::{Fixtures, default_fixtures_dir, load_fixtures};
use bench_documents::util::collapse;
use canarias_boe::bot::{BotArgs, Recipe, RobotRules, listing_from_html, run_bot};
use canarias_boe::compare::reference_cases;
use canarias_boe::quality::body_text_from_html;
use canarias_boe::support::{
    default_recipe, is_boe_url, join_url, mapped_fetch_url, project_root, resolve_recipe,
};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

fn repo_fixtures() -> Fixtures {
    let root = project_root();
    let dir = default_fixtures_dir(&root);
    load_fixtures(&dir, &root, None, true).expect("fixtures load")
}

fn fixtures_dir() -> PathBuf {
    fs::canonicalize(default_fixtures_dir(&project_root())).expect("fixtures directory")
}

#[test]
fn recipe_matches_boe_toml() {
    let path = resolve_recipe(None).expect("boe.toml");
    let recipe = Recipe::load(&path).expect("recipe loads");
    assert_eq!(recipe.item, "li.dispo");
    assert!(recipe.filter.as_deref().unwrap().contains("Canarias"));
    let keys: Vec<&str> = recipe
        .fields
        .iter()
        .map(|field| field.key.as_str())
        .collect();
    assert_eq!(keys, ["titulo", "pdf", "html"]);
    assert_eq!(recipe.fields[1].selector, ".puntoPDF a");
    assert_eq!(recipe.fields[1].attribute.as_deref(), Some("href"));
    let captures: Vec<&str> = recipe
        .captures
        .iter()
        .map(|capture| capture.key.as_str())
        .collect();
    assert_eq!(captures, ["expediente", "valor_estimado_eur", "plazo"]);
    assert_eq!(default_recipe().file_name().unwrap(), "boe.toml");
}

#[test]
fn listing_extraction_matches_frozen_reference() {
    let fixtures = repo_fixtures();
    let recipe = Recipe::load(&default_recipe()).expect("recipe");
    for listing in &fixtures.listings {
        let path = fixtures.root.join(&listing.file);
        let html = fs::read_to_string(&path).expect("listing html");
        let logical = format!("https://www.boe.es{}", listing.url);
        let rows = listing_from_html(&html, &logical, &recipe).expect("listing");
        assert_eq!(rows.len(), listing.documents.len(), "{}", listing.name);
        for (row, doc_id) in rows.iter().zip(listing.documents.iter()) {
            let doc = fixtures.doc(doc_id).expect("doc");
            assert_eq!(
                row.get("_source").and_then(Value::as_str),
                Some(logical.as_str())
            );
            let title = row.get("titulo").and_then(Value::as_str).expect("title");
            assert_eq!(collapse(title), collapse(&doc.title));
            let expected_pdf = format!("https://www.boe.es{}pdfs/{}", listing.url, doc.pdf);
            assert_eq!(
                row.get("pdf").and_then(Value::as_str),
                Some(expected_pdf.as_str())
            );
            let stem = doc.pdf.strip_suffix(".pdf").unwrap();
            let expected_html = format!("https://www.boe.es/diario_boe/txt.php?id={stem}");
            assert_eq!(
                row.get("html").and_then(Value::as_str),
                Some(expected_html.as_str())
            );
        }
    }
}

#[test]
fn bot_offline_matches_fixture_reference() {
    let fixtures = repo_fixtures();
    let cases: [(&str, &[&str]); 4] = [
        ("/boe/dias/2026/09/29/", &["31534", "31537"]),
        ("/boe/dias/2026/10/21/", &["34244"]),
        ("/boe/dias/2026/10/19/pdfs/BOE-B-2026-33965.pdf", &["33965"]),
        ("/boe/dias/2026/10/30/pdfs/BOE-B-2026-35459.pdf", &["35459"]),
    ];
    for (path, doc_ids) in cases {
        let url = format!("https://www.boe.es{path}");
        let result = run_bot(&BotArgs {
            url: url.clone(),
            plain: true,
            recipe: None,
            fixtures: Some(PathBuf::from("")),
            base_url: None,
        })
        .expect("offline bot run");
        let rows = result.get("rows").and_then(Value::as_array).expect("rows");
        assert_eq!(rows.len(), doc_ids.len(), "{path}");
        let direct = path.ends_with(".pdf");
        for (row, doc_id) in rows.iter().zip(doc_ids.iter()) {
            let doc = fixtures.doc(doc_id).expect("doc");
            assert_eq!(
                row.get("_source").and_then(Value::as_str),
                Some(url.as_str())
            );
            let expected_pdf = if direct {
                url.clone()
            } else {
                format!("https://www.boe.es{path}pdfs/{}", doc.pdf)
            };
            assert_eq!(
                row.get("pdf").and_then(Value::as_str),
                Some(expected_pdf.as_str()),
                "{doc_id}"
            );
            for (field, expected) in &doc.fields {
                assert_eq!(
                    row.get(field).and_then(Value::as_str),
                    Some(expected.as_str()),
                    "{doc_id} {field}"
                );
            }
            let chars: u64 = row
                .get("_pdf_chars")
                .and_then(Value::as_str)
                .and_then(|value| value.parse().ok())
                .expect("_pdf_chars");
            assert!(chars > 1000, "{doc_id} chars={chars}");
            if !direct {
                let title = row.get("titulo").and_then(Value::as_str).expect("title");
                assert_eq!(collapse(title), collapse(&doc.title));
            }
        }
    }
}

#[test]
fn robot_rules_and_url_guards() {
    let allow = RobotRules::parse("User-agent: *\nAllow: /\n");
    assert!(allow.can_fetch("/boe/dias/2026/10/21/"));
    let disallow = RobotRules::parse("User-agent: *\nDisallow: /hidden\n");
    assert!(!disallow.can_fetch("/hidden/page"));
    assert!(disallow.can_fetch("/visible"));
    let specific =
        RobotRules::parse("User-agent: other\nDisallow: /\nUser-agent: pirgano\nAllow: /\n");
    assert!(specific.can_fetch("/anything"));
    assert!(is_boe_url("https://www.boe.es/boe/dias/2026/10/30/"));
    assert!(!is_boe_url("http://www.boe.es/boe/dias/2026/10/30/"));
    assert!(!is_boe_url("https://www.boe.es:443/boe/"));
    assert!(!is_boe_url("https://boe.es/boe/"));
    assert!(!is_boe_url("https://www.boe.es@example.test/"));
    assert_eq!(
        mapped_fetch_url(
            "https://www.boe.es/boe/dias/2026/10/21/?x=1",
            Some("http://127.0.0.1:1234")
        )
        .unwrap(),
        "http://127.0.0.1:1234/boe/dias/2026/10/21/?x=1"
    );
    assert!(mapped_fetch_url("https://example.test/", Some("http://127.0.0.1:1")).is_err());
    assert_eq!(
        join_url(
            "https://www.boe.es/boe/dias/2026/10/21/",
            "pdfs/BOE-B-2026-34244.pdf"
        )
        .unwrap(),
        "https://www.boe.es/boe/dias/2026/10/21/pdfs/BOE-B-2026-34244.pdf"
    );
}

#[test]
fn compare_reference_matches_frozen_fixtures() {
    let fixtures = repo_fixtures();
    let cases = reference_cases();
    assert_eq!(cases.len(), 3);
    for case in cases {
        let doc = fixtures.doc(&case.doc_id).expect("doc");
        let scenario = fixtures.scenario(&case.scenario_name).expect("scenario");
        assert!(scenario.documents.contains(&case.doc_id));
        for (field, expected) in ["expediente", "valor_estimado_eur", "plazo"]
            .iter()
            .zip(case.expected.iter())
        {
            assert_eq!(doc.fields.get(*field), Some(expected));
        }
    }
}

#[test]
fn html_body_text_extraction() {
    let html =
        r#"<html><body><div id="textoxslt"><p>Hola <b>mundo</b></p><p>dos</p></div></body></html>"#;
    let text = body_text_from_html(html).expect("body text");
    assert_eq!(text, "Hola mundo dos");
    assert_eq!(
        body_text_from_html("<html><body></body></html>").unwrap(),
        ""
    );
}

const FAKE_PIRGANO: &str = r#"#!/bin/sh
url=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "scrape" ]; then
    url="$arg"
    break
  fi
  prev="$arg"
done
case "$url" in
  *BOE-B-2026-33965.pdf)
    printf '{"rows":[{"_source":"%s","pdf":"%s","expediente":"02012026AM01","valor_estimado_eur":"640.248,00","plazo":"15:00 horas del 30 de octubre de 2026","_pdf_chars":"0","_pdf_text":""}]}\n' "$url" "$url"
    ;;
  *BOE-B-2026-35459.pdf)
    printf '{"rows":[{"_source":"%s","pdf":"%s","expediente":"LIC-26-008","valor_estimado_eur":"68.536,65","plazo":"23:59 horas del 30 de octubre de 2026","_pdf_chars":"0","_pdf_text":""}]}\n' "$url" "$url"
    ;;
  */2026/10/21/)
    printf '{"rows":[{"_source":"%s","pdf":"%spdfs/BOE-B-2026-34244.pdf","expediente":"202635000004","valor_estimado_eur":"4.106.665,20","plazo":"23:59 horas del 13 de noviembre de 2026","_pdf_chars":"0","_pdf_text":""}]}\n' "$url" "$url"
    ;;
  *)
    printf '{"rows":[]}\n'
    ;;
esac
"#;

fn fake_pirgano(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("fake-pirgano");
    fs::write(&path, FAKE_PIRGANO).expect("write fake pirgano");
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).unwrap();
    path
}

#[test]
fn quality_cli_offline_contract() {
    let temp = TempDir::new().unwrap();
    let fake = fake_pirgano(temp.path());
    let fixtures = fixtures_dir();
    let output = Command::new(env!("CARGO_BIN_EXE_quality"))
        .args([
            "--bin",
            fake.to_str().unwrap(),
            "--fixtures",
            fixtures.to_str().unwrap(),
        ])
        .output()
        .expect("run quality");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("quality json"))
        .collect();
    assert_eq!(lines.len(), 3);
    let expected = [("19", 856u64), ("21", 1089u64), ("30", 589u64)];
    for (line, (day, reference)) in lines.iter().zip(expected) {
        let object = line.as_object().expect("object");
        let keys: Vec<&str> = object.keys().map(String::as_str).collect();
        assert_eq!(keys, ["day", "reference", "pirgano", "pypdf"]);
        assert_eq!(object.get("day").and_then(Value::as_str), Some(day));
        assert_eq!(
            object.get("reference").and_then(Value::as_u64),
            Some(reference)
        );
        assert_eq!(object.get("pirgano").and_then(Value::as_u64), Some(0));
        assert!(object.get("pypdf").is_some_and(Value::is_null));
    }
}

#[test]
fn compare_cli_offline_contract() {
    let temp = TempDir::new().unwrap();
    let fake = fake_pirgano(temp.path());
    let fixtures = fixtures_dir();
    let out = temp.path().join("results.jsonl");
    let output = Command::new(env!("CARGO_BIN_EXE_compare"))
        .args([
            "--bin",
            fake.to_str().unwrap(),
            "--bot-bin",
            env!("CARGO_BIN_EXE_bot"),
            "--fixtures",
            fixtures.to_str().unwrap(),
            "--rounds",
            "1",
            "--delay-ms",
            "0",
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .expect("run compare");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = fs::read_to_string(&out).expect("results jsonl");
    let rows: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("result json"))
        .collect();
    assert_eq!(rows.len(), 6);
    let engines: Vec<&str> = rows
        .iter()
        .map(|row| row.get("engine").and_then(Value::as_str).unwrap())
        .collect();
    assert_eq!(
        engines,
        ["pirgano", "bot", "bot", "pirgano", "pirgano", "bot"]
    );
    for row in &rows {
        let object = row.as_object().expect("object");
        let keys: Vec<&str> = object.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            ["engine", "day", "seconds", "correct", "ok", "rows", "error"]
        );
        assert_eq!(object.get("correct").and_then(Value::as_u64), Some(3));
        assert_eq!(object.get("ok").and_then(Value::as_bool), Some(true));
        assert_eq!(
            object.get("rows").and_then(Value::as_array).map(Vec::len),
            Some(1)
        );
        assert_eq!(object.get("error").and_then(Value::as_str), Some(""));
    }
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("pirgano 3 "), "{stdout}");
    assert!(stdout.contains("bot 3 "), "{stdout}");
    assert!(!stdout.contains("Incomplete"));
    let duplicate = Command::new(env!("CARGO_BIN_EXE_compare"))
        .args([
            "--bin",
            fake.to_str().unwrap(),
            "--bot-bin",
            env!("CARGO_BIN_EXE_bot"),
            "--fixtures",
            fixtures.to_str().unwrap(),
            "--delay-ms",
            "0",
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .expect("run compare duplicate out");
    assert!(!duplicate.status.success());
}

#[test]
fn bot_cli_offline_contract() {
    let fixtures = fixtures_dir();
    let output = Command::new(env!("CARGO_BIN_EXE_bot"))
        .args([
            "https://www.boe.es/boe/dias/2026/10/21/",
            "--fixtures",
            fixtures.to_str().unwrap(),
        ])
        .output()
        .expect("run bot");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).expect("bot json");
    let rows = result.get("rows").and_then(Value::as_array).unwrap();
    assert_eq!(rows.len(), 1);
    let row = rows[0].as_object().unwrap();
    assert_eq!(
        row.get("expediente").and_then(Value::as_str),
        Some("202635000004")
    );
    assert_eq!(
        row.get("valor_estimado_eur").and_then(Value::as_str),
        Some("4.106.665,20")
    );
    assert_eq!(
        row.get("plazo").and_then(Value::as_str),
        Some("23:59 horas del 13 de noviembre de 2026")
    );
    let bad = Command::new(env!("CARGO_BIN_EXE_bot"))
        .args([
            "http://www.boe.es/boe/dias/2026/10/21/",
            "--fixtures",
            fixtures.to_str().unwrap(),
        ])
        .output()
        .expect("run bad bot URL");
    assert!(!bad.status.success());
}

#[test]
fn optional_real_pirgano_offline_parity() {
    let root = project_root();
    let explicit = std::env::var_os("PIRGANO_BIN").map(PathBuf::from);
    let binary = match explicit {
        Some(path) => {
            assert!(
                path.is_file(),
                "PIRGANO_BIN is not a file: {}",
                path.display()
            );
            path.canonicalize().expect("resolve PIRGANO_BIN")
        }
        None => root.join("target").join("release").join("pirgano"),
    };
    if !binary.is_file() {
        eprintln!("skipping end-to-end guard: {} is absent", binary.display());
        return;
    }
    let fixtures = fixtures_dir();
    let temp = TempDir::new().unwrap();
    let quality = Command::new(env!("CARGO_BIN_EXE_quality"))
        .args([
            "--bin",
            binary.to_str().unwrap(),
            "--fixtures",
            fixtures.to_str().unwrap(),
        ])
        .output()
        .expect("run real quality");
    assert!(
        quality.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&quality.stderr)
    );
    let stdout = String::from_utf8(quality.stdout).unwrap();
    let lines: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    for (line, (day, reference)) in
        lines
            .iter()
            .zip([("19", 856u64), ("21", 1089u64), ("30", 589u64)])
    {
        assert_eq!(line.get("day").and_then(Value::as_str), Some(day));
        assert_eq!(
            line.get("reference").and_then(Value::as_u64),
            Some(reference)
        );
        let pirgano = line.get("pirgano").and_then(Value::as_u64).unwrap_or(0);
        assert!(pirgano > 0 && pirgano <= reference, "day {day}: {pirgano}");
        assert!(line.get("pypdf").is_some_and(Value::is_null));
    }
    let out = temp.path().join("real-results.jsonl");
    let compare = Command::new(env!("CARGO_BIN_EXE_compare"))
        .args([
            "--bin",
            binary.to_str().unwrap(),
            "--bot-bin",
            env!("CARGO_BIN_EXE_bot"),
            "--fixtures",
            fixtures.to_str().unwrap(),
            "--rounds",
            "1",
            "--delay-ms",
            "0",
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .expect("run real compare");
    assert!(
        compare.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&compare.stdout),
        String::from_utf8_lossy(&compare.stderr)
    );
    let results = fs::read_to_string(&out).unwrap();
    let rows: Vec<Value> = results
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 6);
    assert!(
        rows.iter()
            .all(|row| row.get("ok").and_then(Value::as_bool) == Some(true))
    );
}
