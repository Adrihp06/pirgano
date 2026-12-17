//! Independent verification of passages, source ownership and labelled name mentions.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use unicode_normalization::UnicodeNormalization;

pub fn evidence(doc: &V) -> Result<()> {
    let mut offsets = BTreeMap::<String, usize>::new();
    if doc["description"].is_string() {
        offsets.insert("/description".into(), 0);
    }
    for field in ["stickers", "comments", "subtitles", "transcript", "ocr"] {
        for (i, row) in doc[field].as_array().into_iter().flatten().enumerate() {
            let suffix = if row.is_string() { "" } else { "/text" };
            offsets.insert(format!("/{field}/{i}{suffix}"), 0);
        }
    }
    for r in doc["evidence"].as_array().context("missing evidence")? {
        let key = r["pointer"].as_str().context("missing pointer")?;
        let cursor = offsets
            .get_mut(key)
            .context("unrecognised evidence field")?;
        let text = doc
            .pointer(key)
            .and_then(V::as_str)
            .context("bad pointer")?;
        let a = r["start"].as_u64().context("missing start")? as usize;
        let b = r["end"].as_u64().context("missing end")? as usize;
        ensure!(
            *cursor <= a && a < b && b <= text.chars().count(),
            "bad offsets"
        );
        ensure!(
            text.chars()
                .skip(*cursor)
                .take(a - *cursor)
                .all(char::is_whitespace),
            "missing passage"
        );
        ensure!(
            r["sha256"] == hash(text.chars().skip(a).take(b - a).collect::<String>()),
            "invalid digest"
        );
        *cursor = b;
        let row = doc
            .pointer(key.trim_end_matches("/text"))
            .context("missing evidence row")?;
        if key.starts_with("/comments/") {
            ensure!(
                row["author"] == r["author"]
                    && row["id"] == r["id"]
                    && row["parent_id"] == r["parent_id"],
                "wrong comment association"
            );
        } else {
            ensure!(doc["author"] == r["author"], "wrong author");
        }
        if key.starts_with("/subtitles/") {
            ensure!(
                row["start_ms"] == r["start_ms"]
                    && row["end_ms"] == r["end_ms"]
                    && r["start_ms"].as_u64().context("missing cue start")?
                        < r["end_ms"].as_u64().context("missing cue end")?,
                "wrong timing"
            );
        }
        let speech = key.starts_with("/transcript/");
        if speech || key.starts_with("/ocr/") {
            ensure!(
                r["method"] == if speech { "local_asr" } else { "local_ocr" }
                    && r["source"].as_str().is_some_and(|s| !s.is_empty())
                    && r["source"] == doc["media_source"]
                    && r["item"] == doc["media_item"],
                "wrong recognition source"
            );
            for field in ["start_ms", "end_ms", "box", "confidence"] {
                ensure!(r.get(field) == row.get(field), "wrong recognition metadata");
            }
            if speech {
                ensure!(
                    r["engine"].is_string() && r["engine"] == doc["transcript_source"]["engine"],
                    "wrong speech engine"
                );
            }
            if speech || row.get("start_ms").is_some() || row.get("end_ms").is_some() {
                let start = row["start_ms"].as_u64().context("missing sample start")?;
                let end = row["end_ms"].as_u64().context("missing sample end")?;
                ensure!(
                    start < end || (!speech && start == end),
                    "invalid sample timing"
                );
            }
        }
    }
    for (k, end) in offsets {
        ensure!(
            doc.pointer(&k)
                .and_then(V::as_str)
                .context("missing text")?
                .chars()
                .skip(end)
                .all(char::is_whitespace),
            "truncated evidence"
        );
    }
    Ok(())
}
pub fn validate(runner: &Runner, item: &V, doc: &V) -> Result<()> {
    let author = item["author"]["uniqueId"]
        .as_str()
        .context("missing author")?;
    ensure!(
        doc["post_id"] == item["id"]
            && doc["platform"] == "tiktok"
            && doc["origin"] == "local_html"
            && doc["author"] == format!("@{author}"),
        "identity drift"
    );
    ensure!(
        doc["description"] == item["desc"].as_str().unwrap_or_default(),
        "description drift"
    );
    ensure!(
        doc["metrics"]
            .as_object()
            .context("no metrics")?
            .values()
            .all(V::is_u64),
        "invalid metric"
    );
    let tracks = doc["tracks"].as_array().context("missing tracks")?;
    ensure!(
        tracks.iter().all(|t| t.get("url").is_none())
            && tracks.len()
                == item["video"]["subtitleInfos"]
                    .as_array()
                    .map_or(0, Vec::len),
        "invalid tracks"
    );
    let stickers: Vec<_> = item["stickersOnItem"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|group| group["stickerText"].as_array().into_iter().flatten())
        .filter_map(V::as_str)
        .filter(|s| !s.trim().is_empty())
        .collect();
    ensure!(doc["stickers"] == json!(stickers), "sticker drift");
    if !item["createTime"].is_null() {
        let ts = item["createTime"]
            .as_i64()
            .or_else(|| item["createTime"].as_str()?.parse().ok())
            .context("bad timestamp")?;
        ensure!(
            chrono::DateTime::parse_from_rfc3339(
                doc["published_at"]
                    .as_str()
                    .context("missing publication date")?
            )?
            .timestamp()
                == ts,
            "timestamp drift"
        );
    }
    let word_re = regex::Regex::new(r"[\p{L}\p{N}]+")?;
    for r in doc["evidence"]
        .as_array()
        .context("no evidence")?
        .iter()
        .rev()
        .filter(|r| r["pointer"] == "/description")
    {
        let start = r["start"].as_u64().unwrap() as usize;
        let text = doc["description"]
            .as_str()
            .unwrap()
            .chars()
            .skip(start)
            .take(r["end"].as_u64().unwrap() as usize - start)
            .collect::<String>();
        let mut words: Vec<_> = word_re.find_iter(&text).map(|m| m.as_str()).collect();
        if words.is_empty() {
            continue;
        }
        words.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
        let query = words[..words.len().min(3)]
            .join(" ")
            .chars()
            .take(512)
            .collect::<String>();
        let res = runner.call(
            &[
                "extract", "--index", "archive", "--search", &query, "--limit", "32",
            ],
            false,
        )?;
        ensure!(
            res["results"]
                .as_array()
                .context("no results")?
                .iter()
                .any(|h| h["source"] == doc["source"] && h["text"] == text && h["evidence"] == *r),
            "missing last passage"
        );
        break;
    }
    Ok(())
}
fn norm(s: &str) -> String {
    s.nfkc()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .replace('ß', "ss")
        .replace('ς', "σ")
}

const CHANNELS: [&str; 5] = [
    "preview",
    "full",
    "with_stickers",
    "name_top5",
    "name_or_alias_top5",
];
type PlaceResult = [bool; CHANNELS.len()];

// Keep both denominators. A list of ten stops counts ten times in the
// entry totals, but once in each video-level statistic. Empty lists provide
// no positive targets and must not score a vacuous "all".
fn coverage(videos: &[Vec<PlaceResult>]) -> V {
    let positives: Vec<_> = videos.iter().filter(|v| !v.is_empty()).collect();
    let n = positives.len();
    let mut report = json!({
        "videos": videos.len(),
        "places": positives.iter().map(|v| v.len()).sum::<usize>(),
        "by_video": {"with_targets":n, "without_targets":videos.len() - n},
        "outcomes_sha256": hash(serde_json::to_vec(videos).expect("boolean arrays serialize"))
    });
    for (column, field) in CHANNELS.iter().enumerate() {
        let (mut total, mut any, mut all, mut weighted) = (0, 0, 0, 0.0);
        for rows in &positives {
            let hits = rows.iter().filter(|row| row[column]).count();
            total += hits;
            any += usize::from(hits != 0);
            all += usize::from(hits == rows.len());
            weighted += hits as f64 / rows.len() as f64;
        }
        report[*field] = json!(total);
        report["by_video"][*field] = json!({
            "any":any, "all":all,
            "mean_fraction": (n > 0).then(|| (weighted / n as f64 * 1e6).round() / 1e6)
        });
    }
    report
}

pub fn mentions(runner: &Runner, cases: &[V], labels: &V) -> Result<V> {
    let mut by_id = BTreeMap::new();
    for row in labels["videos"].as_array().context("expected labels")? {
        ensure!(
            by_id
                .insert(row["id"].as_str().context("invalid label id")?, row)
                .is_none(),
            "duplicate label"
        );
    }
    let mut videos = Vec::new();
    let controls: BTreeSet<_> = cases
        .iter()
        .filter_map(|c| {
            let id = c["item"]["id"].as_str()?;
            (by_id.get(id)?["kind"] == "not_place").then_some(c["url"].as_str()?)
        })
        .collect();
    let mut retrieved_controls = BTreeSet::new();
    let mut searches_with_control = 0;
    let mut seen = BTreeSet::new();
    for c in cases.iter().filter(|c| c.get("item").is_some()) {
        let id = c["item"]["id"].as_str().context("missing item id")?;
        ensure!(seen.insert(id), "duplicate video");
        let label = by_id.remove(id).context("no matching labels")?;
        let url = c["url"].as_str().context("missing URL")?;
        let doc = runner.call(&["extract", "--index", "archive", "--get", url], false)?;
        let text = doc["description"].as_str().context("missing description")?;
        let mut fields = vec![
            norm(&text.chars().take(160).collect::<String>()),
            norm(text),
        ];
        fields.extend(
            doc["stickers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(V::as_str)
                .map(norm),
        );
        let targets = label["places"].as_array().context("missing places")?;
        ensure!(
            label["kind"] != "not_place" || targets.is_empty(),
            "negative video has targets"
        );
        let mut outcomes = Vec::new();
        for place in targets {
            let name = place["name"].as_str().context("missing place name")?;
            ensure!(!norm(name).is_empty(), "empty place name");
            let terms: Vec<_> = std::iter::once(name)
                .chain(
                    place["aliases"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(V::as_str),
                )
                .filter(|s| !norm(s).is_empty())
                .collect();
            let pos = fields
                .iter()
                .position(|s| terms.iter().any(|t| s.contains(&norm(t))));
            let mut outcome = [
                pos == Some(0),
                matches!(pos, Some(0 | 1)),
                pos.is_some(),
                false,
                false,
            ];
            for (term_index, term) in terms.into_iter().enumerate() {
                let hits = runner.call(
                    &[
                        "extract", "--index", "archive", "--search", term, "--limit", "5",
                    ],
                    false,
                )?;
                let results = hits["results"].as_array().context("invalid hits")?;
                ensure!(results.len() <= 5, "archive search ignored top-five limit");
                let mut control_hit = false;
                for hit in results {
                    let source = hit["source"].as_str().context("missing hit source")?;
                    let text = hit["text"].as_str().context("missing hit text")?;
                    ensure!(
                        hit["evidence"]["sha256"] == hash(text),
                        "search passage hash drift"
                    );
                    if term_index == 0
                        && let Some(control) = controls.get(source)
                    {
                        retrieved_controls.insert(*control);
                        control_hit = true;
                    }
                }
                searches_with_control += usize::from(control_hit);
                if results.iter().any(|h| h["source"] == url) {
                    outcome[3] = term_index == 0;
                    outcome[4] = true;
                    break;
                }
            }
            outcomes.push(outcome);
        }
        videos.push(outcomes);
    }
    ensure!(by_id.is_empty() && !seen.is_empty(), "unpaired labels");
    let mut report = coverage(&videos);
    report["not_place_controls"] = json!({
        "videos": controls.len(), "retrieved_videos": retrieved_controls.len(),
        "name_queries_with_control_top5": searches_with_control
    });
    Ok(report)
}

#[test]
fn lists_have_one_vote_and_negative_videos_are_not_perfect_matches() {
    let yes = [true; 5];
    let no = [false; 5];
    let result = coverage(&[vec![yes], vec![yes, no, no], vec![]]);
    assert_eq!(result["places"], 4);
    assert_eq!(result["full"], 2);
    assert_eq!(result["by_video"]["with_targets"], 2);
    assert_eq!(result["by_video"]["without_targets"], 1);
    assert_eq!(
        result["by_video"]["full"],
        json!({"any":2,"all":1,"mean_fraction":0.666667})
    );
    let switched = coverage(&[vec![yes], vec![no, yes, no], vec![]]);
    assert_eq!(switched["by_video"], result["by_video"]);
    assert_ne!(switched["outcomes_sha256"], result["outcomes_sha256"]);
    let empty = coverage(&[vec![]]);
    assert_eq!(
        empty["by_video"]["full"],
        json!({"any":0,"all":0,"mean_fraction":null})
    );
}
#[test]
fn rejects_partial_and_misattributed_evidence() {
    let mut doc = json!({"description":"旅🌏","author":"me","evidence":[{"pointer":"/description","author":"me","start":0,"end":1,"sha256":hash("旅")}]});
    assert!(evidence(&doc).is_err());
    doc["evidence"][0]["end"] = json!(2);
    doc["evidence"][0]["sha256"] = json!(hash("旅🌏"));
    evidence(&doc).unwrap();
    doc["author"] = json!("other");
    assert!(evidence(&doc).is_err());
}
