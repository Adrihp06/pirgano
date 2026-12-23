//! A page or PDF that breaks its parser is one failed read, never the end of the process.
//!
//! CI runs this file against an executable built with the release profile, because `panic` is
//! a profile setting: with `abort` these reads pass in a debug build and end a release one.

mod common;

use common::*;
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

const PAGE: &str = "<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>/XObject<</X 5 0 R>>>>>>";
const TEXT: &str = "BT /F1 12 Tf 50 700 Td (some words) Tj ET";

fn stream(entries: &str, data: &str) -> String {
    format!(
        "<<{entries}/Length {}>>stream\n{data}\nendstream",
        data.len()
    )
}

fn hostile() -> Vec<(&'static str, &'static str, Vec<u8>)> {
    let pdf = |page: &str, contents: &str, rest: &[String]| {
        let mut objects = vec![
            "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
            page.to_owned(),
            stream("", contents),
        ];
        objects.extend_from_slice(rest);
        pdf_from(&objects)
    };
    let font = |entries: &str| format!("<</Type/Font{entries}>>");
    let nested = "[".repeat(100_000);
    let words = "<p>some ordinary words</p>".repeat(20);
    vec![
        // Panics.
        (
            "no-media-box",
            "application/pdf",
            pdf("<</Type/Page/Parent 2 0 R/Contents 4 0 R>>", "", &[]),
        ),
        (
            "composite-font",
            "application/pdf",
            pdf(PAGE, TEXT, &[font("/Subtype/Type0/BaseFont/X")]),
        ),
        (
            "font-widths",
            "application/pdf",
            pdf(
                PAGE,
                TEXT,
                &[font(
                    "/Subtype/Type1/BaseFont/X/FirstChar 1/LastChar 9/Widths[1 2]",
                )],
            ),
        ),
        // Unbounded recursion.
        (
            "form-in-itself",
            "application/pdf",
            pdf(
                PAGE,
                "/X Do",
                &[stream(
                    "/Type/XObject/Subtype/Form/Resources<</XObject<</X 5 0 R>>>>",
                    "/X Do",
                )],
            ),
        ),
        (
            "nested-character-map",
            "application/pdf",
            pdf(
                PAGE,
                TEXT,
                &[
                    font("/Subtype/Type1/BaseFont/Helvetica/ToUnicode 6 0 R"),
                    stream("", &nested),
                ],
            ),
        ),
        (
            "nested-inline",
            "text/html",
            format!("<main>{words}{}{words}", "<b><i>".repeat(20_000)).into_bytes(),
        ),
    ]
}

fn site() -> TestServer {
    let files = hostile();
    TestServer::start(move |request| {
        let name = request.path.trim_start_matches('/');
        if let Some((_, kind, body)) = files.iter().find(|(file, ..)| *file == name) {
            return HttpResponse::new(200, body.clone()).header("Content-Type", *kind);
        }
        match name {
            "good" => HttpResponse::new(200, sample_pdf("12345 and enough words to be a page"))
                .header("Content-Type", "application/pdf"),
            _ => HttpResponse::new(404, Vec::new()),
        }
    })
}

fn pirgano(root: &Path) -> Command {
    let config = root.join("config.toml");
    std::fs::write(
        &config,
        "[fetch]\nallow_private_ips=true\nper_domain_rps=1000\nmax_concurrency=1\n",
    )
    .unwrap();
    // The release workflow points this at the packaged executable.
    let bin = std::env::var("PIRGANO_TEST_BIN").unwrap_or_else(|_| BIN.to_owned());
    let mut cmd = Command::new(bin);
    isolated_env(&mut cmd, root);
    cmd.env("PIRGANO_KEYLESS", "1")
        .env("PIRGANO_CACHE_DIR", root.join("cache"))
        .arg("-c")
        .arg(config);
    cmd
}

/// Broken files are reported as such. Nested pages are cut to a readable depth.
fn check(name: &str, kind: &str, page: &Value) {
    let content = page["content"].as_str().unwrap_or_default();
    if kind == "application/pdf" {
        assert_eq!(page["status"], "error", "{name}: {page}");
    } else {
        assert_eq!(page["status"], "ok", "{name}: {:?}", page["error"]);
        assert!(content.contains("ordinary words"), "{name}");
    }
}

#[test]
fn one_shot_reads_report_the_page() {
    let (site, tmp) = (site(), TempDir::new("hostile-fetch"));
    let mut cmd = pirgano(tmp.path());
    cmd.args(["fetch", "--json"]);
    let files = hostile();
    for (name, ..) in &files {
        cmd.arg(site.url(&format!("/{name}")));
    }
    let output = cmd.arg(site.url("/good")).output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}: {stderr}", output.status);
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    let pages = answer["pages"].as_array().unwrap();
    assert_eq!(pages.len(), files.len() + 1);
    for ((name, kind, _), page) in files.iter().zip(pages) {
        check(name, kind, page);
    }
    let last = pages.last().unwrap();
    assert_eq!(last["status"], "ok", "{last}");
    assert!(last["content"].as_str().unwrap().contains("12345"));
    // The failures leave a trace.
    assert!(stderr.contains("the PDF reader failed"), "{stderr}");
}

#[test]
fn the_http_server_keeps_answering() {
    let (site, tmp) = (site(), TempDir::new("hostile-serve"));
    let addr = format!("127.0.0.1:{}", free_port());
    let mut cmd = pirgano(tmp.path());
    cmd.args(["serve", "--bind", &addr])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut server = ChildGuard::new(cmd.spawn().unwrap());
    for _ in 0..200 {
        if http_request(&addr, "GET", "/health", &[], &[]).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let read = |name: &str| -> Value {
        let body = json!({"urls": [site.url(&format!("/{name}"))]}).to_string();
        let headers = [("Content-Type", "application/json")];
        let (status, body) =
            http_response(&addr, "POST", "/v1/fetch", &headers, body.as_bytes()).expect(name);
        assert_eq!(status, 200, "{name}");
        serde_json::from_str::<Value>(&body).unwrap()["pages"][0].clone()
    };
    for (name, kind, _) in hostile() {
        check(name, kind, &read(name));
    }
    // With a single permit, this also proves that every failed read returned it.
    assert_eq!(read("good")["status"], "ok");
    assert!(server.child_mut().try_wait().unwrap().is_none());
}

#[test]
fn the_mcp_server_keeps_answering() {
    let (site, tmp) = (site(), TempDir::new("hostile-mcp"));
    let mut cmd = pirgano(tmp.path());
    cmd.arg("mcp");
    let mut client = McpClient::start(&mut cmd, Duration::from_secs(20)).unwrap();
    for (name, kind, _) in hostile() {
        let answer = client.call_tool("web_fetch", json!({"url": site.url(&format!("/{name}"))}));
        match answer {
            Ok(text) => assert!(
                kind == "text/html" && text.contains("ordinary words"),
                "{name}"
            ),
            Err(ToolCallError::Tool(_)) => assert_eq!(kind, "application/pdf", "{name}"),
            Err(error) => panic!("{name}: {error}"),
        }
    }
    let good = client.call_tool("web_fetch", json!({"url": site.url("/good")}));
    assert!(good.unwrap().contains("12345"));
}

#[cfg(feature = "scrape")]
#[test]
fn scraping_reports_the_document() {
    let (site, tmp) = (site(), TempDir::new("hostile-scrape"));
    let recipe = tmp.path().join("recipe.toml");
    std::fs::write(
        &recipe,
        "item='li'\npdf='doc'\nfast_pdf=true\n[fields]\ndoc='a@href'\n[captures]\ntotal='Total: ([0-9]+)'\n",
    )
    .unwrap();
    let run = |name: &str, args: &[&str]| {
        let mut cmd = pirgano(tmp.path());
        cmd.args(["scrape", &site.url(&format!("/{name}"))])
            .args(args);
        let output = cmd.output().unwrap();
        let text = [output.stdout, output.stderr].concat();
        let text = String::from_utf8_lossy(&text).into_owned();
        (output.status.code(), text)
    };
    let recipe = ["--recipe", recipe.to_str().unwrap()];
    for (name, kind, _) in hostile() {
        let (code, text) = run(name, &["--auto"]);
        assert_eq!(code, Some(0), "{name}: {text}");
        if kind == "application/pdf" {
            assert!(text.contains("no readable PDF text"), "{name}: {text}");
            let (code, text) = run(name, &recipe);
            assert_eq!(code, Some(1), "{name}: {text}");
            assert!(text.contains("no readable PDF text"), "{name}: {text}");
        }
    }
    let (code, text) = run("good", &recipe);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("\"total\":\"12345\""), "{text}");
}
