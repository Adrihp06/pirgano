mod saved;
use super::{Runner, corpus};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};

#[derive(clap::Args)]
pub struct Args {
    #[arg(long, help = "Social-enabled pirgano executable")]
    pub bin: PathBuf,
    #[arg(long, help = "Local JSON containing a videos array")]
    pub corpus: Option<PathBuf>,
    /// Directory of <post_id>.json exports to verify against an existing read-only archive.
    #[arg(long, requires_all = ["archive", "expected"], conflicts_with = "corpus")]
    pub saved: Option<PathBuf>,
    /// SQLite archive originally written by extract --index.
    #[arg(long, requires = "saved")]
    pub archive: Option<PathBuf>,
    /// Expected total number of exports including failures.
    #[arg(long, requires = "saved")]
    pub expected: Option<usize>,
    /// Expected number of saved error responses, zero by default.
    #[arg(long, requires = "saved")]
    pub expected_errors: Option<usize>,
}

fn page_html(id: &str, payload: &Value) -> Result<String> {
    let raw = serde_json::to_string(payload)?.replace('<', "\\u003c");
    Ok(format!(r#"<script id="{id}">{raw}</script>"#))
}

fn extract(runner: &Runner, args: &[&OsStr], fail: bool, stdin: Option<&Value>) -> Result<Value> {
    let doc = runner.expect_json(runner.command().arg("extract").args(args), fail, stdin)?;
    ensure!(doc.is_object(), "expected JSON object");
    Ok(doc)
}

fn verify_document(doc: &Value, url: &str) -> Result<()> {
    let (prefix, post_id) = url.rsplit_once("/video/").context("invalid TikTok URL")?;
    let author = prefix.rsplit('/').next().context("missing author in URL")?;
    ensure!(
        doc["platform"] == "tiktok" && doc["source"] == url,
        "wrong platform or source"
    );
    ensure!(
        doc["post_id"].as_str() == Some(post_id)
            && doc["author"]
                .as_str()
                .is_some_and(|value| value.to_lowercase() == author.to_lowercase()),
        "wrong item"
    );
    ensure!(
        doc["metrics"]
            .as_object()
            .is_some_and(|metrics| metrics.values().all(Value::is_u64)),
        "invalid count"
    );
    ensure!(
        doc["tracks"]
            .as_array()
            .is_some_and(|tracks| tracks.iter().all(|track| track.get("url").is_none())),
        "signed track URL returned"
    );
    ensure!(doc["description"].is_string(), "missing description");
    ensure!(doc["stickers"].is_array(), "missing stickers");
    for field in ["comments", "subtitles"] {
        if doc.get(field).is_some() {
            ensure!(doc[field].is_array(), "invalid {}", field);
        }
    }
    corpus::evidence(doc)
}

static WORD_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"[\p{L}\p{N}]+").expect("valid word pattern"));

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(rows) => !rows.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

fn probes_description(doc: &Value) -> Result<bool> {
    for reference in doc["evidence"]
        .as_array()
        .context("no evidence")?
        .iter()
        .rev()
        .filter(|reference| reference["pointer"] == "/description")
    {
        let start = reference["start"].as_u64().context("missing start")? as usize;
        let end = reference["end"].as_u64().context("missing end")? as usize;
        let excerpt: String = doc["description"]
            .as_str()
            .context("missing description")?
            .chars()
            .skip(start)
            .take(end.saturating_sub(start))
            .collect();
        if WORD_RE.find(&excerpt).is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn smoke(runner: &Runner, folder: &Path) -> Result<Value> {
    let url = "https://www.tiktok.com/@demo/video/1234";
    let description = format!("{} 八昌", "旅".repeat(203));
    let item = json!({
        "id": "1234",
        "author": {"uniqueId": "demo"},
        "desc": description,
        "statsV2": {"playCount": "0", "commentCount": "23"},
        "stats": {"playCount": 55, "collectCount": 12},
        "comments": [
            {"aweme_id": "5678", "cid": "bad", "text": "Other post"},
            {
                "cid": "1",
                "text": "Question",
                "user": {"uniqueId": "user"},
                "reply_comment": [{"cid": "2", "text": "Reply"}]
            },
        ]
    });
    let html = folder.join("fixture.html");
    let captions = folder.join("captions.vtt");
    fs::write(&captions, "WEBVTT\n\n00:01.100 --> 00:02.500\nLocal cue")?;
    let snapshot = folder.join("saved");
    let index = folder.join("saved.sqlite3");
    fs::create_dir(&snapshot)?;
    let payloads = [
        (
            "__NEXT_DATA__",
            json!({"props": {"pageProps": {"itemInfo": {"itemStruct": item.clone()}}}}),
        ),
        ("SIGI_STATE", json!({"ItemModule": {"1234": item.clone()}})),
    ];
    for (name, payload) in payloads {
        fs::write(&html, page_html(name, &payload)?)?;
        let doc = extract(
            runner,
            &[
                OsStr::new(url),
                OsStr::new("--html"),
                html.as_os_str(),
                OsStr::new("--comments"),
                OsStr::new("--captions"),
                captions.as_os_str(),
                OsStr::new("--index"),
                index.as_os_str(),
            ],
            false,
            None,
        )?;
        verify_document(&doc, url)?;
        fs::write(snapshot.join("1234.json"), serde_json::to_vec(&doc)?)?;
        let checked = saved::check(runner, &snapshot, &index, 1, 0)?;
        ensure!(
            checked["descriptions_probed"] == 1
                && checked["subtitles_probed"] == 1
                && checked["cues"] == 1
                && checked["comments"] == 2,
            "incomplete saved archive replay"
        );
        let search = json!({"results": [{}, {"url": url}]});
        let selected = extract(
            runner,
            &[
                OsStr::new("-"),
                OsStr::new("--pick"),
                OsStr::new("2"),
                OsStr::new("--html"),
                html.as_os_str(),
            ],
            false,
            Some(&search),
        )?;
        ensure!(
            selected["source"] == url,
            "search JSON pipeline selected the wrong URL"
        );
        let msg = json!({
            "kind": "pirgano.media.v1",
            "source": url,
            "post": doc.clone(),
            "media_url": null,
            "duration": null,
        });
        let result = extract(
            runner,
            &[
                OsStr::new("-"),
                OsStr::new("--transcribe"),
                OsStr::new("--ocr"),
            ],
            false,
            Some(&msg),
        )?;
        verify_document(&result, url)?;
        ensure!(
            result["branches"] == json!({"transcript": "subtitles", "ocr": "unavailable"}),
            "incorrect pipeline branches"
        );
        ensure!(
            result["origin"] == "pipeline" && result.get("media_url").is_none(),
            "invalid handoff"
        );
        ensure!(
            doc["metrics"] == json!({"views": 0, "comments": 23, "saves": 12}),
            "wrong counts"
        );
        let ids: Vec<_> = doc["comments"]
            .as_array()
            .context("missing comments")?
            .iter()
            .map(|row| row["id"].as_str())
            .collect();
        ensure!(ids == [Some("1"), Some("2")], "foreign comment");
        ensure!(doc["comments"][1]["parent_id"] == "1", "lost reply");
        ensure!(doc["subtitles"][0]["text"] == "Local cue", "lost captions");
        let other = url.replace("@demo", "@other");
        extract(
            runner,
            &[OsStr::new(&other), OsStr::new("--html"), html.as_os_str()],
            true,
            None,
        )?;
    }
    fs::write(&html, "<html>Login</html>")?;
    extract(
        runner,
        &[OsStr::new(url), OsStr::new("--html"), html.as_os_str()],
        true,
        None,
    )?;
    Ok(item)
}

fn replay(runner: &Runner, items: &[Value], folder: &Path) -> Result<Value> {
    let archive = folder.join("archive");
    let html = folder.join("offline.html");
    let mut sources = HashSet::new();
    let (mut posts, mut long_descriptions, mut evidence, mut archived, mut searchable) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    for item in items {
        let key = item["id"].as_str().context("missing item id")?;
        ensure!(sources.insert(key.to_owned()), "duplicate item");
        let author = item["author"]["uniqueId"]
            .as_str()
            .context("missing item author")?;
        let url = format!("https://www.tiktok.com/@{author}/video/{key}");
        let payload = json!({
            "__DEFAULT_SCOPE__": {
                "webapp.video-detail": {"itemInfo": {"itemStruct": item}}
            }
        });
        fs::write(
            &html,
            page_html("__UNIVERSAL_DATA_FOR_REHYDRATION__", &payload)?,
        )?;
        let doc = extract(
            runner,
            &[
                OsStr::new(&url),
                OsStr::new("--html"),
                html.as_os_str(),
                OsStr::new("--comments"),
                OsStr::new("--index"),
                archive.as_os_str(),
            ],
            false,
            None,
        )?;
        verify_document(&doc, &url)?;
        ensure!(doc["origin"] == "local_html", "wrong origin");
        let stored = extract(
            runner,
            &[
                OsStr::new("--index"),
                archive.as_os_str(),
                OsStr::new("--get"),
                OsStr::new(&url),
            ],
            false,
            None,
        )?;
        ensure!(stored == doc, "archive mismatch");
        let validation_item = if item
            .get("createTime")
            .is_some_and(|value| !value.is_null() && !truthy(value))
        {
            let mut copy = item.clone();
            copy["createTime"] = Value::Null;
            std::borrow::Cow::Owned(copy)
        } else {
            std::borrow::Cow::Borrowed(item)
        };
        corpus::validate(runner, validation_item.as_ref(), &doc)?;
        posts += 1;
        long_descriptions += u64::from(
            doc["description"]
                .as_str()
                .context("missing description")?
                .chars()
                .count()
                > 160,
        );
        evidence += doc["evidence"].as_array().context("no evidence")?.len() as u64;
        archived += 1;
        if probes_description(&doc)? {
            searchable += 1;
        }
    }
    ensure!(posts > 0, "empty corpus");
    Ok(json!({
        "posts": posts,
        "long_descriptions": long_descriptions,
        "evidence": evidence,
        "archived": archived,
        "searchable": searchable,
    }))
}

pub fn run(args: Args) -> anyhow::Result<serde_json::Value> {
    let runner = Runner {
        bin: args
            .bin
            .canonicalize()
            .with_context(|| format!("resolve binary {}", args.bin.display()))?,
        home: tempfile::tempdir().context("create temporary home")?,
    };
    let folder = runner
        .home
        .path()
        .canonicalize()
        .context("resolve temporary home")?;
    if let Some(dir) = args.saved {
        return saved::check(
            &runner,
            &dir,
            &args.archive.context("missing archive")?,
            args.expected
                .context("supply the expected number of exports")?,
            args.expected_errors.unwrap_or(0),
        );
    }
    let sample = smoke(&runner, &folder)?;
    let items = if let Some(path) = args.corpus {
        let raw = fs::read(&path).with_context(|| format!("read corpus {}", path.display()))?;
        let data: Value = serde_json::from_slice(&raw).context("parse corpus JSON")?;
        data["videos"]
            .as_array()
            .context("expected videos array")?
            .clone()
    } else {
        vec![sample]
    };
    replay(&runner, &items, &folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash;

    fn valid_document() -> Value {
        json!({
            "platform": "tiktok",
            "source": "https://www.tiktok.com/@demo/video/1234",
            "post_id": "1234",
            "author": "@demo",
            "description": "旅🌏",
            "metrics": {"views": 0},
            "tracks": [],
            "stickers": [],
            "comments": [],
            "subtitles": [],
            "evidence": [
                {
                    "pointer": "/description",
                    "start": 0,
                    "end": 2,
                    "author": "@demo",
                    "sha256": hash("旅🌏")
                }
            ]
        })
    }

    #[test]
    fn document_checks_identity_types_and_evidence() {
        let good = valid_document();
        let url = good["source"].as_str().unwrap();
        verify_document(&good, url).unwrap();

        let mut bad = good.clone();
        bad["source"] = json!("https://www.tiktok.com/@other/video/1234");
        assert!(verify_document(&bad, url).is_err());

        let mut bad = good.clone();
        bad["author"] = json!("@other");
        assert!(verify_document(&bad, url).is_err());

        let mut bad = good.clone();
        bad["metrics"]["views"] = json!(-1);
        assert!(verify_document(&bad, url).is_err());

        let mut bad = good.clone();
        bad["tracks"] = json!([{"language": "en", "url": null}]);
        assert!(verify_document(&bad, url).is_err());

        let mut bad = good.clone();
        bad["evidence"][0]["end"] = json!(1);
        assert!(verify_document(&bad, url).is_err());
    }

    #[test]
    fn description_probe_skips_unsearchable_excerpts() {
        let mut doc = json!({
            "description": "!!! 八昌",
            "evidence": [
                {"pointer": "/subtitles/0/text", "start": 0, "end": 1},
                {"pointer": "/description", "start": 0, "end": 3},
                {"pointer": "/description", "start": 4, "end": 6}
            ]
        });
        assert!(probes_description(&doc).unwrap());
        doc["description"] = json!("!!! ");
        doc["evidence"] = json!([{"pointer": "/description", "start": 0, "end": 4}]);
        assert!(!probes_description(&doc).unwrap());
    }

    #[test]
    fn embedded_payloads_cannot_close_the_script() {
        let html = page_html("SIGI_STATE", &json!({"text": "</script><b>"})).unwrap();
        assert!(html.starts_with(r#"<script id="SIGI_STATE">{"#));
        assert!(html.ends_with("</script>"));
        assert!(!html.contains("</script><"));
        assert!(html.contains(r"\u003c/script>"));
    }

    #[test]
    fn falsey_timestamps_match_python_skips() {
        assert!(!truthy(&json!(null)));
        assert!(!truthy(&json!(false)));
        assert!(!truthy(&json!(0)));
        assert!(!truthy(&json!("")));
        assert!(!truthy(&json!([])));
        assert!(!truthy(&json!({})));
        assert!(truthy(&json!(1)));
        assert!(truthy(&json!("1700000000")));
        assert!(truthy(&json!([0])));
    }

    #[test]
    fn empty_corpus_is_rejected() {
        let runner = Runner {
            bin: PathBuf::new(),
            home: tempfile::tempdir().unwrap(),
        };
        let folder = runner.home.path().to_owned();
        assert!(replay(&runner, &[], &folder).is_err());
    }
}
