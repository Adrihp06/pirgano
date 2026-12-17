//! Exercise the packaged CLI with no interpreter, models, or external utilities.
use serde_json::{Value, json};
use std::io::Write;
use std::process::Command;

fn feed(bytes: &[u8], opts: &[&str], code: i32) -> Value {
    let dir = std::env::temp_dir().join(format!(
        "pirgano-feed-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("input");
    std::fs::write(&path, bytes).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_pirgano-documents"))
        .env_clear()
        .env("PATH", "/nonexistent")
        .arg("feed")
        .arg(&path)
        .args(opts)
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
    assert_eq!(
        out.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(out.stderr.is_empty());
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["ok"], code == 0);
    assert_eq!(body["schema"], 1);
    body
}

#[test]
fn rss_counts_before_truncation_and_decodes_entities() {
    let data = "<rss><channel><item><title>東京 &amp; Ávila</title></item><item><title>Dos</title></item></channel></rss>";
    let doc = feed(data.as_bytes(), &["--max-items", "1"], 0);
    assert_eq!(doc["data"]["total_items"], 2);
    assert_eq!(doc["truncated"], true);
    assert_eq!(doc["data"]["items"], json!([{"title":"東京 & Ávila"}]));
}

#[test]
fn compressed_atom_keeps_attribution() {
    let mut gzip = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
    gzip.write_all(br#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><author><name>Test</name></author><link href="https://example.org/post"/></entry></feed>"#).unwrap();
    let doc = feed(&gzip.finish().unwrap(), &[], 0);
    assert_eq!(
        doc["data"]["items"][0],
        json!({"author":"Test","link":"https://example.org/post"})
    );
}

#[test]
fn unsafe_xml_and_size_limit_are_explicit_errors() {
    let xml = br#"<!DOCTYPE rss [<!ENTITY x "x">]><rss><channel/></rss>"#;
    assert_eq!(feed(xml, &[], 1)["error"]["code"], "unsafe_xml");
    assert_eq!(
        feed(xml, &["--max-input-bytes", "8"], 4)["error"]["code"],
        "limit_exceeded"
    );
}
