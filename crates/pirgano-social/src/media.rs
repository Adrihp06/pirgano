//! Optional media analysis. All network bytes must come from the guarded Rust
//! transport. FFmpeg only receives local files or a bounded byte pipe.
mod frames;
mod local;
mod process;
mod stream;
use crate::{Args, adapters, browser_capture, resources};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const SCALE: &str = "scale=w='min(iw,1280)':h='min(ih,1280)':force_original_aspect_ratio=decrease";
fn after(s: u64) -> Instant {
    Instant::now() + Duration::from_secs(s)
}
fn warn(doc: &mut Value, message: &str) {
    if let Some(rows) = doc["warnings"].as_array_mut() {
        rows.push(json!(message))
    }
}
fn mark(doc: &mut Value, audio: bool, visual: bool, state: &str) {
    for (field, applies) in [("transcript", audio), ("frames", visual), ("ocr", visual)] {
        if applies && doc["branches"][field] == "pending" {
            doc["branches"][field] = json!(state);
        }
    }
}
fn complete(doc: &mut Value, keys: &[&str]) {
    for &k in keys {
        if doc["branches"][k] == "pending" {
            doc["branches"][k] = json!(if doc[k].as_array().is_some_and(|r| !r.is_empty()) {
                "ok"
            } else {
                "empty"
            });
        }
    }
}
fn transcribe(doc: &mut Value, path: &Path, args: &Args) -> Result<()> {
    let lang = args.speech_language.as_deref().unwrap_or("auto");
    let engine = adapters::voice_engine(args.speech_engine.as_deref());
    let mut cues = adapters::transcribe(path, lang, &engine)?;
    for row in &mut cues {
        for field in ["start_ms", "end_ms"] {
            row[field] =
                json!(row[field].as_u64().context("missing timestamp")? + args.start as u64 * 1000);
        }
    }
    if !cues.is_empty() || doc["branches"].is_object() {
        doc["transcript_source"] = json!({"engine":engine,"requested_language":lang});
    }
    doc["transcript"] = Value::Array(cues);
    Ok(())
}
fn thumbnail(doc: &mut Value, entry: &Value, args: &Args) -> Result<()> {
    use sha2::{Digest, Sha256};
    doc["branches"]["thumbnails"] = json!("unavailable");
    let row = resources::choose(entry, "thumbnail", &args.quality)
        .context("No supported thumbnail advertised.")?;
    let ffmpeg = adapters::tool("ffmpeg")?;
    let request = json!({"url":doc["source"],"thumbnail":row["url"]});
    let mut src = stream::source(args, &request, after(105))?;
    let mut data = vec![];
    src.output
        .take()
        .unwrap()
        .take(6 * 1024 * 1024 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= 6 * 1024 * 1024, "thumbnail too large");
    let (ok, err) = src.finish()?;
    ensure!(ok, "{}", adapters::source_error(&err));
    let format = match data.as_slice() {
        [137, 80, 78, 71, 13, 10, 26, 10, ..] => "png_pipe",
        [255, 216, 255, ..] => "jpeg_pipe",
        b if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") => "webp_pipe",
        _ => anyhow::bail!("invalid thumbnail signature"),
    };
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("thumbnail.png");
    process::run(
        Command::new(ffmpeg)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-protocol_whitelist",
                "pipe",
                "-f",
                format,
                "-max_pixels",
                "9437184",
                "-threads",
                "1",
                "-i",
                "pipe:0",
                "-frames:v",
                "1",
                "-threads",
                "1",
            ])
            .arg(&path),
        0,
        after(15),
        &data,
    )?;
    let bytes = fs::read(&path)?;
    let digest = hex::encode(Sha256::digest(&bytes));
    doc["media_source"] = doc["source"].clone();
    doc["media_mode"] = json!("thumbnail");
    doc["thumbnail"] = json!({"sha256":digest});
    doc["branches"]["thumbnails"] = json!("ok");
    if let Some(dir) = &args.frames {
        match frames::export(
            dir,
            &format!("thumbnail-{}-{}.png", args.item, &digest[..16]),
            &bytes,
        ) {
            Ok(path) => {
                doc["thumbnail"]["path"] = json!(path);
                doc["branches"]["frames"] = json!("ok");
            }
            Err(_) => {
                doc["branches"]["frames"] = json!("failed");
                warn(doc, "Thumbnail export failed.");
            }
        }
    }
    if doc["branches"]["ocr"] == "pending" {
        match adapters::ocr(&path) {
            Ok(rows) => doc["ocr"] = Value::Array(rows),
            Err(_) => {
                doc["branches"]["ocr"] = json!("failed");
                warn(
                    doc,
                    "Thumbnail OCR failed. Check the local model and runtime.",
                );
            }
        }
    }
    Ok(())
}

pub fn analyse(doc: &mut Value, media: &Value, args: &Args, prefix: &[u8]) -> Result<()> {
    let speech = args.transcribe && doc["subtitles"].as_array().is_none_or(Vec::is_empty);
    // Keep the single-operation file contract, including its nonzero exit
    // status. Multiple consumers can return useful work independently.
    let operations =
        u8::from(args.transcribe) + u8::from(args.ocr) + u8::from(args.frames.is_some());
    if let Some(path) = &args.media
        && operations < 2
    {
        return local::analyse(doc, args, path, speech);
    }
    let mode = media["mode"].as_str().unwrap_or("direct");
    let entry = &media["items"][args.item - 1];
    doc["branches"] = json!({});
    if args.transcribe {
        doc["branches"]["transcript"] = if speech {
            json!("pending")
        } else {
            json!("subtitles")
        };
    }
    if args.frames.is_some() {
        doc["branches"]["frames"] = json!("pending");
    }
    if args.ocr {
        doc["branches"]["ocr"] = json!("pending");
    }
    if !speech && !args.ocr && args.frames.is_none() && !args.thumbnails {
        return Ok(());
    }
    if args.audio_only && resources::choose(entry, "audio", &args.quality).is_none() {
        warn(
            doc,
            "No standalone audio resource advertised. Video transfer skipped.",
        );
        mark(doc, true, false, "unavailable");
        return Ok(());
    }
    if speech
        && let Err(e) = adapters::check_voice(
            args.speech_language.as_deref().unwrap_or("auto"),
            &adapters::voice_engine(args.speech_engine.as_deref()),
        )
    {
        warn(doc, &e.to_string());
        mark(doc, true, false, "unavailable");
    }
    if args.ocr && adapters::check_ocr().is_err() {
        warn(doc, "Configure local OCR models before analysis.");
        doc["branches"]["ocr"] = json!("unavailable");
    }
    if let Some(path) = &args.media {
        local::analyse(doc, args, path, speech)?;
        complete(doc, &["transcript", "frames", "ocr"]);
        return Ok(());
    }
    let audio = doc["branches"]["transcript"] == "pending";
    let visual = args.frames.is_some() || doc["branches"]["ocr"] == "pending";
    if args.thumbnails || (visual && entry["image"] == true) {
        mark(doc, true, false, "empty");
        if let Err(e) = thumbnail(doc, entry, args) {
            mark(doc, false, true, "unavailable");
            warn(doc, &e.to_string());
        }
    } else if audio || visual {
        doc["media_mode"] = json!(if mode == "file" { "direct" } else { mode });
        let mut jobs: Vec<(Option<String>, bool, bool)> = vec![];
        let multi =
            mode == "direct" && matches!(doc["platform"].as_str(), Some("instagram" | "youtube"));
        let mut duration = media["duration"].as_u64().map(|n| n as usize);
        if multi {
            duration = entry["duration"].as_u64().map(|n| n as usize);
            let both = resources::choose(entry, "combined", &args.quality);
            let mut selected = vec![];
            for (kind, needed) in [("audio", audio), ("video", visual)] {
                if !needed {
                    continue;
                }
                let row = if audio && visual && both.is_some() {
                    both.clone()
                } else {
                    resources::choose(entry, kind, &args.quality).or_else(|| both.clone())
                };
                let Some(mut row) = row else {
                    mark(doc, kind == "audio", kind == "video", "unavailable");
                    warn(
                        doc,
                        &format!("No supported direct {kind} resource was advertised."),
                    );
                    continue;
                };
                let link = row
                    .as_object_mut()
                    .context("invalid variant")?
                    .remove("url")
                    .and_then(|v| v.as_str().map(String::from))
                    .context("missing resource")?;
                if let Some(job) = jobs.iter_mut().find(|j| j.0.as_ref() == Some(&link)) {
                    job.2 = true;
                } else {
                    jobs.push((Some(link), kind == "audio", kind == "video"));
                    selected.push(row);
                }
            }
            doc["selected_formats"] = Value::Array(selected);
        } else if mode == "direct"
            && (!media["url"].as_str().is_some_and(resources::media_link)
                || !matches!(duration, Some(1..=604800)))
        {
            warn(doc, "No supported public TikTok MP4 with a known duration.");
            mark(doc, true, true, "unavailable");
        } else {
            jobs.push((media["url"].as_str().map(String::from), audio, visual));
        }
        for (link, a, v) in jobs {
            if let Some(stop) = duration {
                ensure!(args.start < stop, "Interval starts outside the media");
            }
            let job = stream::Job {
                mode,
                url: link.as_deref(),
                duration,
                audio: a,
                visual: v,
                prefix,
            };
            if let Err(err) = job.run(doc, args) {
                mark(doc, a, v, "unavailable");
                warn(doc, &err.to_string());
            }
        }
        if args.allow_browser
            && mode == "direct"
            && ["transcript", "frames", "ocr"]
                .iter()
                .all(|&k| !matches!(doc["branches"][k].as_str(), Some("pending" | "ok")))
        {
            for (k, want) in [
                ("frames", args.frames.is_some()),
                ("ocr", args.ocr && adapters::check_ocr().is_ok()),
                ("transcript", audio),
            ] {
                if want {
                    doc["branches"][k] = json!("pending");
                }
            }
            doc["media_mode"] = json!("browser");
            let job = stream::Job {
                mode: "browser",
                url: None,
                duration: None,
                audio,
                visual,
                prefix: &[],
            };
            if let Err(e) = job.run(doc, args) {
                warn(doc, &e.to_string());
                mark(doc, true, true, "unavailable");
            }
        }
    }
    complete(doc, &["transcript", "frames", "ocr"]);
    Ok(())
}
