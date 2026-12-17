#![cfg(feature = "scrape")]

mod common;

use common::*;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

fn scrape_command(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(BIN);
    isolated_env(&mut cmd, root);
    cmd.env("PIRGANO_KEYLESS", "1");
    cmd.args(args);
    cmd
}

fn run_scrape(root: &Path, args: &[&str], expected_code: i32) -> String {
    let output = scrape_command(root, args).output().expect("run scrape CLI");
    assert_eq!(
        output.status.code(),
        Some(expected_code),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf-8 stdout")
}

fn parse_csv(input: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut chars = input.chars().peekable();
    let mut quoted = false;
    while let Some(ch) = chars.next() {
        if quoted {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' => quoted = true,
                ',' => row.push(std::mem::take(&mut field)),
                '\r' => {}
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                _ => field.push(ch),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

#[test]
fn scrape_pipeline_json_csv_partial_and_pdf() {
    let tmp = TempDir::new("scrape-pipeline");
    let root = tmp.path();
    let urls = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = urls.clone();
    let server = TestServer::start(move |request| {
        recorded.lock().unwrap().push(request.path.clone());
        match request.path.as_str() {
            "/robots.txt" => HttpResponse::new(200, b"User-agent: *\nDisallow: /hidden".to_vec()),
            "/" => HttpResponse::new(
                200,
                br#"<li><b>A, "B"</b><a href="/file">PDF</a></li><a rel="next" href="/2">2</a>"#
                    .to_vec(),
            ),
            "/2" => HttpResponse::new(
                200,
                br#"<li><b>C</b><a href="/file">PDF</a></li><a rel="next" href="/">1</a>"#.to_vec(),
            ),
            "/bad" => HttpResponse::new(
                200,
                br#"<li><b>C</b><a href="/hidden">PDF</a></li>"#.to_vec(),
            ),
            "/file" => HttpResponse::new(200, sample_pdf("12345")),
            _ => HttpResponse::new(404, Vec::new()),
        }
    });
    let config = root.join("config.toml");
    fs::write(
        &config,
        "[fetch]\nallow_private_ips=true\nper_domain_rps=100\n",
    )
    .unwrap();
    let recipe = root.join("test.toml");
    fs::write(
        &recipe,
        "item=\"li\"\nnext=\"a[rel=next]\"\npdf=\"doc\"\n[fields]\nname=\"b\"\ndoc=\"a@href\"\n[captures]\namount=\"Total: ([0-9]+)\"\n",
    )
    .unwrap();
    let config_text = config.to_str().unwrap();
    let recipe_text = recipe.to_str().unwrap();

    let run = |path: &str, format: &str, code: i32| -> String {
        let url = server.url(path);
        run_scrape(
            root,
            &[
                "-c",
                config_text,
                "scrape",
                &url,
                "--recipe",
                recipe_text,
                "--format",
                format,
                "--pages",
                "4",
            ],
            code,
        )
    };

    let result: Value = serde_json::from_str(&run("/", "json", 0)).unwrap();
    assert_eq!(result["pages"], 2);
    assert_eq!(result["warnings"], json!(["pagination loop"]));
    let amounts = result["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["amount"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(amounts, ["12345", "12345"]);
    assert_eq!(
        urls.lock()
            .unwrap()
            .iter()
            .filter(|p| *p == "/file")
            .count(),
        1
    );

    let csv = run("/", "csv", 0);
    let rows = parse_csv(&csv);
    assert!(rows.len() >= 2, "unexpected csv: {csv:?}");
    let name_index = rows[0]
        .iter()
        .position(|header| header == "name")
        .expect("name column");
    assert_eq!(rows[1][name_index], "A, \"B\"");

    let bad = run("/bad", "jsonl", 1);
    let row: Value = serde_json::from_str(bad.trim()).unwrap();
    let error = row["_error"].as_str().unwrap_or_default();
    assert!(error.contains("robots"), "unexpected error row: {row}");
    assert!(!urls.lock().unwrap().iter().any(|path| path == "/hidden"));

    let direct = run("/file", "jsonl", 0);
    let document: Value = serde_json::from_str(direct.trim()).unwrap();
    assert_eq!(document["amount"], "12345");
}

#[test]
fn scrape_rejects_invalid_inputs_without_network() {
    let tmp = TempDir::new("scrape-errors");
    let root = tmp.path();
    let config = root.join("config.toml");
    fs::write(&config, "[fetch]\nallow_private_ips=true\n").unwrap();
    let config_text = config.to_str().unwrap();
    let recipe = root.join("recipe.toml");
    let recipe_text = recipe.to_str().unwrap();

    fs::write(&recipe, "item=\"li[\"\n[fields]\nname=\"b\"\n").unwrap();
    let output = scrape_command(
        root,
        &[
            "-c",
            config_text,
            "scrape",
            "http://127.0.0.1:9/",
            "--recipe",
            recipe_text,
        ],
    )
    .output()
    .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid CSS"), "{stderr}");

    fs::write(&recipe, "item=\"li\"\n[fields]\nname=\"b\"\n").unwrap();
    let output = scrape_command(
        root,
        &[
            "-c",
            config_text,
            "scrape",
            "http://127.0.0.1:9/",
            "--recipe",
            recipe_text,
            "--pages",
            "0",
        ],
    )
    .output()
    .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("pages must be 1..=20"), "{stderr}");

    let output = scrape_command(
        root,
        &[
            "-c",
            config_text,
            "scrape",
            "http://127.0.0.1:9/",
            "--auto",
            "--format",
            "csv",
        ],
    )
    .output()
    .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("JSON output only"), "{stderr}");

    let output = scrape_command(
        root,
        &[
            "-c",
            config_text,
            "scrape",
            "http://127.0.0.1:9/",
            "--recipe",
            root.join("missing.toml").to_str().unwrap(),
        ],
    )
    .output()
    .unwrap();
    assert!(!output.status.success());
}
