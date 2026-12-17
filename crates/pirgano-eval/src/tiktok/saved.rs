//! Audit existing public TikTok exports against a read-only index. Never
//! resolve a new page or include saved text, URLs, or handles in the report.
use super::{WORD_RE, extract, verify_document};
use crate::Runner;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::path::Path;

fn verify_saved(doc: &Value, id: &str) -> Result<bool> {
    ensure!(
        (1..=24).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_digit()),
        "invalid export name"
    );
    if let Some(error) = doc.get("error") {
        ensure!(
            error.as_str().is_some_and(|s| !s.trim().is_empty())
                && doc.as_object().is_some_and(|o| o.len() == 1),
            "invalid error response"
        );
        return Ok(false);
    }
    let author = doc["author"].as_str().context("missing author")?;
    ensure!(
        author.strip_prefix('@').is_some_and(|a| !a.is_empty()
            && a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_'))),
        "invalid archive handle"
    );
    let source = doc["source"].as_str().context("missing source")?;
    let canonical = format!("https://www.tiktok.com/{author}/video/{id}");
    ensure!(
        doc["schema"] == 1 && source.eq_ignore_ascii_case(&canonical),
        "archive identity mismatch"
    );
    verify_document(doc, source)?;
    Ok(true)
}

// Choose a substantial passage of each kind with a distinctive search string.
fn probe(runner: &Runner, index: &Path, doc: &Value, kind: &str) -> Result<bool> {
    let mut best = None;
    for reference in doc["evidence"].as_array().context("missing references")? {
        let pointer = reference["pointer"].as_str().context("missing pointer")?;
        if pointer.split('/').nth(1) != Some(kind) {
            continue;
        }
        // verify_document has already checked each pointer, span and digest.
        let start = reference["start"].as_u64().context("missing start")? as usize;
        let end = reference["end"].as_u64().context("missing end")? as usize;
        let text: String = doc
            .pointer(pointer)
            .and_then(Value::as_str)
            .context("missing passage")?
            .chars()
            .skip(start)
            .take(end - start)
            .collect();
        let mut words: Vec<_> = WORD_RE.find_iter(&text).map(|m| m.as_str()).collect();
        words.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
        let query: String = words[..words.len().min(4)]
            .join(" ")
            .chars()
            .take(512)
            .collect();
        if !query.is_empty()
            && best
                .as_ref()
                .is_none_or(|(q, _, _): &(String, _, _)| q.len() < query.len())
        {
            best = Some((query, text, reference));
        }
    }
    let Some((query, text, reference)) = best else {
        return Ok(false);
    };
    let res = extract(
        runner,
        &[
            "--index".as_ref(),
            index.as_os_str(),
            "--search".as_ref(),
            query.as_ref(),
            "--limit".as_ref(),
            "32".as_ref(),
        ],
        false,
        None,
    )?;
    let hits = res["results"].as_array().context("missing results")?;
    ensure!(
        hits.len() <= 32
            && hits.iter().any(|r| r["source"] == doc["source"]
                && r["text"] == text
                && r["evidence"] == *reference
                && r["captured_at"] == doc["captured_at"]),
        "missing {kind} search result or wrong attribution"
    );
    Ok(true)
}

pub(super) fn check(
    runner: &Runner,
    dir: &Path,
    archive: &Path,
    expected: usize,
    expected_errors: usize,
) -> Result<Value> {
    ensure!(
        expected > expected_errors,
        "at least one successful export is required"
    );
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension() != Some(OsStr::new("json")) {
            continue;
        }
        ensure!(
            entry.file_type()?.is_file() && entry.metadata()?.len() <= 16 * 1024 * 1024,
            "expected a regular JSON file of at most 16 MiB"
        );
        files.push(path);
    }
    ensure!(
        files.len() == expected,
        "expected {expected} exports, found {}",
        files.len()
    );
    files.sort();
    ensure!(
        fs::symlink_metadata(archive)?.is_file(),
        "expected a regular archive"
    );
    let index = archive.canonicalize()?;
    let mut archived = 0;
    let mut cues = 0;
    let mut with_cues = 0;
    let mut evidence = 0;
    let mut descriptions_probed = 0;
    let mut subtitles_probed = 0;
    let mut comments = 0;
    for (i, path) in files.iter().enumerate() {
        let doc: Value = serde_json::from_slice(&fs::read(path)?)?;
        let id = path
            .file_stem()
            .and_then(OsStr::to_str)
            .context("invalid export name")?;
        if !verify_saved(&doc, id).with_context(|| format!("export {} failed validation", i + 1))? {
            continue;
        }
        let key = doc["source"].as_str().context("missing source")?;
        let stored = extract(
            runner,
            &[
                "--index".as_ref(),
                index.as_os_str(),
                "--get".as_ref(),
                key.as_ref(),
            ],
            false,
            None,
        )?;
        ensure!(stored == doc, "archive mismatch for export {}", i + 1);
        archived += 1;
        let count = doc["subtitles"].as_array().map_or(0, Vec::len);
        cues += count;
        with_cues += usize::from(count > 0);
        comments += doc["comments"].as_array().map_or(0, Vec::len);
        evidence += doc["evidence"]
            .as_array()
            .context("missing references")?
            .len();
        descriptions_probed += usize::from(probe(runner, &index, &doc, "description")?);
        subtitles_probed += usize::from(probe(runner, &index, &doc, "subtitles")?);
    }
    let errors = expected - archived;
    ensure!(
        errors == expected_errors,
        "expected {expected_errors} errors, found {errors}"
    );
    Ok(
        json!({"exports":expected,"errors":errors,"archived":archived,"with_subtitles":with_cues,
        "cues":cues,"comments":comments,"evidence":evidence,"descriptions_probed":descriptions_probed,
        "subtitles_probed":subtitles_probed}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_standalone_error_is_a_recorded_failure() {
        assert!(!verify_saved(&json!({"error":"blocked"}), "123").unwrap());
        for v in [
            json!({"error":null}),
            json!({"error":"  "}),
            json!({"error":"failure","description":"wrong"}),
        ] {
            assert!(verify_saved(&v, "123").is_err());
        }
        assert!(verify_saved(&json!({"error":"blocked"}), "abc").is_err());
    }
    #[test]
    fn saved_identity_is_bound_to_the_file_and_public_account() {
        let mut doc = json!({"schema":1,"platform":"tiktok","source":"https://www.tiktok.com/@demo/video/12",
            "author":"@demo","post_id":"12","metrics":{},"description":"", "evidence":[],"stickers":[],"tracks":[]});
        assert!(verify_saved(&doc, "12").unwrap());
        assert!(verify_saved(&doc, "123").is_err());
        doc["source"] = json!("https://www.tiktok.com/@demo/video/12?token=redacted");
        assert!(verify_saved(&doc, "12").is_err());
    }
}
