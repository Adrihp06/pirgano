#![cfg(feature = "scrape")]

mod common;

use common::*;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

fn watch_command(root: &Path, cache: &Path, cfg: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(BIN);
    isolated_env(&mut cmd, root);
    cmd.env("PIRGANO_CACHE_DIR", cache)
        .env("PIRGANO_KEYLESS", "1")
        .arg("-c")
        .arg(cfg)
        .args(args);
    cmd.output().expect("run watch CLI")
}

#[derive(Default)]
struct SiteState {
    items: Vec<String>,
    bodies: usize,
    version: String,
    partial: bool,
}

#[test]
fn watch_detects_changes_and_keeps_complete_snapshots() {
    let tmp = TempDir::new("watch-main");
    let root = tmp.path();
    let state = Arc::new(Mutex::new(SiteState {
        items: vec!["a".into(), "b".into()],
        bodies: 0,
        version: "12345".into(),
        partial: false,
    }));
    let handler_state = state.clone();
    let server = TestServer::start(move |request| match request.path.as_str() {
        "/robots.txt" => HttpResponse::new(200, b"User-agent: *\nAllow: /".to_vec()),
        "/" => {
            let state = handler_state.lock().unwrap();
            let mut body =
                String::from("<ul><li hidden><b>secret</b><a href=\"/evil\">PDF</a></li>");
            for item in &state.items {
                body.push_str(&format!(
                    "<li><b>{item}</b><a href=\"/{item}.pdf\">PDF</a></li>"
                ));
            }
            body.push_str("</ul><table><tr><th>id</th></tr><tr><td>12</td></tr></table>");
            if state.partial {
                body.push_str("<a rel=\"next\" href=\"/missing\">Next</a>");
            }
            HttpResponse::new(200, body).header("Content-Type", "text/html")
        }
        path if path.ends_with(".pdf") => {
            let mut state = handler_state.lock().unwrap();
            let tag = format!("\"{}\"", state.version);
            let mut response = if request.header("if-none-match") == Some(tag.as_str()) {
                HttpResponse::new(304, Vec::new())
            } else {
                state.bodies += 1;
                HttpResponse::new(200, sample_pdf(&state.version))
            };
            response = response
                .header("Content-Type", "application/pdf")
                .header("ETag", tag);
            response
        }
        _ => HttpResponse::new(404, Vec::new()).header("Content-Type", "text/html"),
    });
    let url = server.url("/");
    let cfg = root.join("local");
    let recipe = root.join("recipe");
    fs::write(
        &cfg,
        "[fetch]\nallow_private_ips=true\nper_domain_rps=100\n",
    )
    .unwrap();
    fs::write(
        &recipe,
        "item=\"li\"\npdf=\"pdf\"\nfast_pdf=true\nprovenance=true\nnext=\"a[rel=next]\"\n[fields]\nid=\"b\"\npdf=\"a@href\"\n[captures]\namount=\"Total: ([0-9]+)\"\n[types]\namount=\"amount\"\n",
    )
    .unwrap();
    let recipe_text = recipe.to_str().unwrap();

    let call = |command: &str, args: &[&str], fail: bool| -> Option<Value> {
        let mut full = vec![command, url.as_str()];
        full.extend_from_slice(args);
        let output = watch_command(root, root, &cfg, &full);
        if fail {
            assert!(!output.status.success(), "expected watch failure");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains("incomplete scan"),
                "unexpected failure: {stderr}"
            );
            return None;
        }
        assert!(
            output.status.success(),
            "watch failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Some(
            serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
                panic!(
                    "invalid JSON: {error}; stdout: {}",
                    String::from_utf8_lossy(&output.stdout)
                )
            }),
        )
    };
    let poll = |fail: bool| {
        call(
            "watch",
            &[
                "--recipe",
                recipe_text,
                "--changes-only",
                "--pages",
                "2",
                "--key",
                "id",
            ],
            fail,
        )
    };

    let auto = call("scrape", &["--auto"], false).unwrap();
    assert!(
        auto["tables"]
            .as_array()
            .is_some_and(|tables| !tables.is_empty()),
        "auto did not find tables: {auto}"
    );
    assert_eq!(auto["documents"].as_array().map(Vec::len), Some(2));
    assert_eq!(state.lock().unwrap().bodies, 0);

    let first = poll(false).unwrap();
    assert!(first.get("rows").is_none(), "changes-only leaked rows");
    let changes = first["changes"].as_array().unwrap();
    let ids = changes
        .iter()
        .map(|change| change["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["a", "b"]);
    let row = &changes[0]["row"];
    let provenance: Value =
        serde_json::from_str(row["_provenance"].as_str().expect("_provenance string")).unwrap();
    assert_eq!(provenance["amount"]["page"], 1);

    assert_eq!(poll(false).unwrap()["changes"], json!([]));
    assert_eq!(state.lock().unwrap().bodies, 2);
    let listing: Value = serde_json::from_str(
        row["_listing_provenance"]
            .as_str()
            .expect("_listing_provenance string"),
    )
    .unwrap();
    assert_eq!(listing["id"]["selector"], "b");

    {
        let mut state = state.lock().unwrap();
        state.items = vec!["a".into()];
        state.partial = true;
    }
    assert!(poll(true).is_none());
    {
        let mut state = state.lock().unwrap();
        state.partial = false;
        state.version = "67890".into();
    }
    let delta = poll(false).unwrap();
    let changes = delta["changes"].as_array().unwrap();
    let kinds = changes
        .iter()
        .map(|change| change["kind"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(kinds, ["updated", "removed"]);
    assert_eq!(changes[0]["row"]["amount"], "67890");
    assert_eq!(changes[0]["previous"]["amount"], "12345");
    assert_eq!(state.lock().unwrap().bodies, 3);
}

#[test]
fn watch_rejects_unknown_key_before_creating_cache() {
    let tmp = TempDir::new("watch-key-error");
    let root = tmp.path();
    let cache = root.join("watch-cache");
    let cfg = root.join("local");
    let recipe = root.join("recipe");
    fs::write(&cfg, "[fetch]\nallow_private_ips=true\n").unwrap();
    fs::write(&recipe, "item=\"li\"\n[fields]\nid=\"b\"\n").unwrap();
    let output = watch_command(
        root,
        &cache,
        &cfg,
        &[
            "watch",
            "http://127.0.0.1:9/",
            "--recipe",
            recipe.to_str().unwrap(),
            "--key",
            "missing",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("unknown identity field missing"),
        "unexpected error: {stderr}"
    );
    assert!(
        !cache.exists(),
        "unknown key should fail before creating the cache"
    );
}

#[test]
fn duplicate_identity_does_not_persist_snapshot() {
    let tmp = TempDir::new("watch-duplicate");
    let root = tmp.path();
    let items = Arc::new(Mutex::new(vec!["a".to_string(), "a".to_string()]));
    let handler_items = items.clone();
    let server = TestServer::start(move |request| match request.path.as_str() {
        "/robots.txt" => HttpResponse::new(200, b"User-agent: *\nAllow: /".to_vec()),
        "/" => {
            let items = handler_items.lock().unwrap();
            let mut body = String::from("<ul>");
            for item in items.iter() {
                body.push_str(&format!("<li><b>{item}</b></li>"));
            }
            body.push_str("</ul>");
            HttpResponse::new(200, body).header("Content-Type", "text/html")
        }
        _ => HttpResponse::new(404, Vec::new()),
    });
    let url = server.url("/");
    let cfg = root.join("local");
    let recipe = root.join("recipe");
    fs::write(
        &cfg,
        "[fetch]\nallow_private_ips=true\nper_domain_rps=100\n",
    )
    .unwrap();
    fs::write(&recipe, "item=\"li\"\n[fields]\nid=\"b\"\n").unwrap();
    let recipe_text = recipe.to_str().unwrap();
    let args = [
        "watch",
        url.as_str(),
        "--recipe",
        recipe_text,
        "--key",
        "id",
        "--changes-only",
    ];
    let failed = watch_command(root, root, &cfg, &args);
    assert!(!failed.status.success());
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        stderr.contains("duplicate identity"),
        "unexpected error: {stderr}"
    );

    *items.lock().unwrap() = vec!["a".into()];
    let output = watch_command(root, root, &cfg, &args);
    assert!(
        output.status.success(),
        "watch failed after fixing duplicates: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["initial"], json!(true));
    assert_eq!(report["changes"].as_array().map(Vec::len), Some(1));
    assert_eq!(report["changes"][0]["id"], "a");
}

#[test]
fn watch_listing_only_provenance_tracks_fields_without_presentation_noise() {
    let tmp = TempDir::new("watch-listing-provenance");
    let root = tmp.path();
    struct SiteState {
        items: Vec<(String, String)>,
        updated: String,
        presentation: usize,
        broken: bool,
    }
    let state = Arc::new(Mutex::new(SiteState {
        items: vec![("a".into(), "10".into()), ("b".into(), "20".into())],
        updated: "2026-12-16".into(),
        presentation: 0,
        broken: false,
    }));
    let long_note = format!("private-{}", "x".repeat(320));
    let server_note = long_note.clone();
    let handler_state = state.clone();
    let server = TestServer::start(move |request| match request.path.as_str() {
        "/robots.txt" => HttpResponse::new(200, b"User-agent: *\nAllow: /".to_vec()),
        "/" => {
            let state = handler_state.lock().unwrap();
            let mut body = format!("<div class=\"updated\">{}</div><ul>", state.updated);
            for (index, (id, amount)) in state.items.iter().enumerate() {
                if state.presentation == 0 {
                    body.push_str(&format!(
                        "<li class=\"item\"><span class=\"id\">{id}</span><span class=\"amount\">{amount}</span><span class=\"note\">{server_note}</span></li>"
                    ));
                } else {
                    body.push_str(&format!(
                        "<li style=\"margin:{}px\" class=\"row v{}\"><!-- unrelated --><span class=\"unrelated\">PRIVATE-OTHER</span><span class=\"amount\"> {amount} </span>\n<span class=\"note\">{server_note}</span><span class=\"id\">\n {id} \t</span></li>",
                        index, state.presentation
                    ));
                }
            }
            body.push_str("</ul><div class=\"foreign\">changed foreign html</div>");
            if state.broken {
                body.push_str("<a rel=\"next\" href=\"/missing\">Next</a>");
            }
            HttpResponse::new(200, body).header("Content-Type", "text/html")
        }
        _ => HttpResponse::new(404, Vec::new()).header("Content-Type", "text/html"),
    });
    let url = server.url("/");
    let cache = root.join("cache");
    let cfg = root.join("local");
    let recipe = root.join("recipe");
    let plain = root.join("plain");
    fs::write(
        &cfg,
        "[fetch]\nallow_private_ips=true\nper_domain_rps=100\n",
    )
    .unwrap();
    fs::write(
        &recipe,
        "item=\"li\"\nnext=\"a[rel=next]\"\nprovenance=true\n[fields]\nid=\".id\"\namount=\".amount\"\nnote=\".note\"\n[types]\namount=\"amount\"\n",
    )
    .unwrap();
    fs::write(&plain, "item=\"li\"\n[fields]\nid=\".id\"\n").unwrap();
    let recipe_text = recipe.to_str().unwrap();
    let plain_text = plain.to_str().unwrap();

    let plain_output = watch_command(
        root,
        &cache,
        &cfg,
        &[
            "scrape",
            url.as_str(),
            "--recipe",
            plain_text,
            "--format",
            "json",
        ],
    );
    assert!(
        plain_output.status.success(),
        "scrape without provenance failed: {}",
        String::from_utf8_lossy(&plain_output.stderr)
    );
    let plain_result: Value = serde_json::from_slice(&plain_output.stdout).unwrap();
    for row in plain_result["rows"].as_array().unwrap() {
        assert!(row.get("_listing_provenance").is_none());
        assert!(row.get("_listing_sha256").is_none());
    }

    let poll = |fail: bool| -> Option<Value> {
        let output = watch_command(
            root,
            &cache,
            &cfg,
            &[
                "watch",
                url.as_str(),
                "--recipe",
                recipe_text,
                "--key",
                "id",
                "--pages",
                "2",
                "--changes-only",
            ],
        );
        if fail {
            assert!(!output.status.success(), "expected watch failure");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains("incomplete scan"),
                "unexpected failure: {stderr}"
            );
            return None;
        }
        assert!(
            output.status.success(),
            "watch failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Some(
            serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
                panic!(
                    "invalid JSON: {error}; stdout: {}",
                    String::from_utf8_lossy(&output.stdout)
                )
            }),
        )
    };

    let first = poll(false).unwrap();
    assert_eq!(first["initial"], json!(true));
    assert!(first.get("rows").is_none());
    let changes = first["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0]["kind"], "added");
    let row = &changes[0]["row"];
    assert_eq!(row["id"], "a");
    assert_eq!(row["amount"], "10");
    assert_eq!(row["note"], long_note);
    let initial_hash = row["_listing_sha256"]
        .as_str()
        .expect("listing sha256")
        .to_string();
    assert_eq!(initial_hash.len(), 64);
    assert!(initial_hash.bytes().all(|b| b.is_ascii_hexdigit()));
    let listing: Value = serde_json::from_str(
        row["_listing_provenance"]
            .as_str()
            .expect("listing provenance"),
    )
    .unwrap();
    assert_eq!(listing["id"]["url"], url.as_str());
    assert_eq!(listing["id"]["selector"], ".id");
    assert_eq!(listing["id"]["snippet"], "a");
    let id_hash = listing["id"]["sha256"].as_str().expect("field sha256");
    assert_eq!(
        id_hash,
        "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb"
    );
    let note_snippet = listing["note"]["snippet"].as_str().expect("note snippet");
    assert!(long_note.starts_with(note_snippet));
    assert_eq!(note_snippet.chars().count(), 240);
    assert_ne!(note_snippet, long_note);
    assert!(!listing.to_string().contains(&long_note));

    let second = poll(false).unwrap();
    assert_eq!(second["initial"], json!(false));
    assert_eq!(second["changes"], json!([]));

    {
        let mut state = state.lock().unwrap();
        state.updated = "2027-01-01".into();
        state.presentation = 1;
    }
    let quiet = poll(false).unwrap();
    assert_eq!(quiet["initial"], json!(false));
    assert_eq!(quiet["changes"], json!([]));

    {
        let mut state = state.lock().unwrap();
        state.items[0].1 = "12".into();
        state.broken = true;
    }
    assert!(poll(true).is_none());
    {
        let mut state = state.lock().unwrap();
        state.broken = false;
    }
    let updated = poll(false).unwrap();
    assert_eq!(updated["initial"], json!(false));
    let changes = updated["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["kind"], "updated");
    assert_eq!(changes[0]["id"], "a");
    assert_eq!(changes[0]["previous"]["amount"], "10");
    assert_eq!(changes[0]["previous"]["_listing_sha256"], initial_hash);
    assert_eq!(changes[0]["row"]["amount"], "12");
    assert_eq!(changes[0]["previous"]["note"], long_note);
    let new_hash = changes[0]["row"]["_listing_sha256"]
        .as_str()
        .expect("new listing sha256");
    assert_ne!(new_hash, initial_hash);
    let new_listing: Value = serde_json::from_str(
        changes[0]["row"]["_listing_provenance"]
            .as_str()
            .expect("new listing provenance"),
    )
    .unwrap();
    assert_eq!(new_listing["id"]["sha256"], listing["id"]["sha256"]);
    assert_ne!(new_listing["amount"]["sha256"], listing["amount"]["sha256"]);
    assert_eq!(new_listing["amount"]["snippet"], "12");

    {
        let mut state = state.lock().unwrap();
        state.items = vec![("a".into(), "12".into()), ("c".into(), "30".into())];
    }
    let delta = poll(false).unwrap();
    let changes = delta["changes"].as_array().unwrap();
    let kinds = changes
        .iter()
        .map(|change| change["kind"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(kinds, ["added", "removed"]);
    assert_eq!(changes[0]["id"], "c");
    assert_eq!(changes[1]["id"], "b");
}
