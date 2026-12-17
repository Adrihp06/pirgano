use crate::{Args, adapters, captions, evidence, media, pages, resources};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
};
use url::Url;

const LIMIT: u64 = 6 * 1024 * 1024;
pub fn local_text(path: &Path) -> Result<String> {
    ensure!(path.is_file(), "expected regular input file");
    let mut text = String::new();
    File::open(path)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)?;
    ensure!(text.len() <= LIMIT as usize, "input exceeds 6 MiB");
    Ok(text.trim_start_matches('\u{feff}').to_owned())
}

// The same transport is used for public pages, subtitles and media.
// Never put a temporary URL on a command line or in an error.
fn fetch(url: &str, track: Option<&str>, config: Option<&Path>) -> Result<(String, String)> {
    let mut cmd = Command::new(std::env::current_exe()?);
    if let Some(path) = config {
        cmd.arg("--config").arg(path);
    }
    let mut child = cmd
        .arg("social-source")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let payload = serde_json::to_vec(&json!({"url":url,"track":track}))?;
    let sent = child
        .stdin
        .take()
        .context("missing request pipe")?
        .write_all(&payload);
    let response = child.wait_with_output()?;
    ensure!(
        response.status.success(),
        "{}",
        adapters::source_error(&response.stderr)
    );
    sent?;
    let mut result: Value = serde_json::from_slice(&response.stdout)?;
    let mut take = |key: &str| match result[key].take() {
        Value::String(s) => Ok(s),
        _ => bail!("invalid transport response"),
    };
    Ok((take("url")?, take("body")?))
}

fn read_post(args: &Args, raw: &str, media: &mut Value) -> Result<Value> {
    let (url, html) = if let Some(path) = &args.html {
        let u = Url::parse(raw)?;
        ensure!(
            u.fragment().is_none()
                && (u.query().is_none()
                    || (u.host_str() == Some("www.youtube.com") && u.query_pairs().count() == 1)),
            "remove tracking parameters from the source URL"
        );
        pages::identity(raw)?;
        (raw.to_owned(), local_text(path)?)
    } else {
        fetch(raw, None, args.config.as_deref())?
    };
    let mut doc = pages::parse_page(&url, &html, args.comments, args.max_comments, media)?;
    doc["source"] = json!(url);
    doc["origin"] = if args.html.is_some() {
        json!("local_html")
    } else {
        json!("public_page")
    };
    let mut tracks = doc["tracks"].take();
    let rows = tracks.as_array_mut().context("invalid tracks")?;
    if args.subtitles {
        let inline = rows.iter().find(|t| {
            t["cues"].as_array().is_some_and(|c| !c.is_empty()) && args.language.is_none()
        });
        let selected = inline.or_else(|| {
            if args.html.is_none() {
                captions::select(rows, args.language.as_deref())
            } else {
                None
            }
        });
        if let Some(track) = selected {
            let result = if inline.is_some() {
                Ok(track["cues"].clone())
            } else {
                fetch(&url, track["url"].as_str(), args.config.as_deref())
                    .and_then(|(_, body)| captions::parse(&body).map(Value::Array))
            };
            match result {
                Ok(cues) => {
                    doc["subtitles"] = cues;
                    doc["subtitle_source"] = json!({"language":track["language"],"kind":track["kind"],"format":track["format"]});
                }
                Err(err) => {
                    let msg = err.to_string();
                    let reason = if msg.starts_with("public source failed (") {
                        &msg
                    } else {
                        "unavailable or invalid timed text"
                    };
                    warn(
                        &mut doc,
                        &format!("Selected public subtitle track failed ({reason})."),
                    );
                }
            }
        } else {
            warn(
                &mut doc,
                "No downloadable subtitle track for this selection.",
            );
        }
    }
    for track in rows {
        if let Some(map) = track.as_object_mut() {
            map.retain(|k, _| matches!(k.as_str(), "language" | "kind" | "format"));
        }
    }
    doc["tracks"] = tracks;
    if let Some(path) = &args.comments_file {
        let data: Value = serde_json::from_str(&local_text(path)?)?;
        ensure!(
            data["source"] == url && data["comments"].is_array(),
            "comment file must identify the same source and contain a comments array"
        );
        doc["comments"] = pages::embedded_comments(
            &data["comments"],
            doc["post_id"].as_str().context("no post id")?,
            args.max_comments,
        );
        doc["comment_source"] = json!("local_file");
        warn(
            &mut doc,
            "User-supplied comments. Authorship and association are unverified.",
        );
    } else if args.comments {
        doc["comment_source"] = json!("embedded");
        let empty = doc["comments"].as_array().is_none_or(Vec::is_empty)
            && doc["metrics"]["comments"].as_u64().unwrap_or(0) > 0;
        warn(
            &mut doc,
            if empty {
                "The post reports comments but no embedded comments were readable."
            } else {
                "Only embedded public comments are included. Threads may be partial."
            },
        );
    }
    Ok(doc)
}
fn warn(doc: &mut Value, msg: &str) {
    if let Some(warnings) = doc["warnings"].as_array_mut() {
        warnings.push(json!(msg));
    }
}

fn file_url(raw: &str) -> Result<Option<Value>> {
    let u = Url::parse(raw)?;
    let ext = u
        .path()
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(
        ext.as_str(),
        "mp4" | "webm" | "m4a" | "ogg" | "wav" | "flac" | "mp3"
    ) {
        return Ok(None);
    }
    let host = u.host_str().context("missing host")?;
    let blocked = [
        "tiktok.com",
        "tiktokcdn.com",
        "tiktokcdn-us.com",
        "tiktokcdn-eu.com",
        "tiktokv.com",
    ];
    ensure!(
        u.scheme() == "https"
            && u.domain().is_some()
            && u.port().is_none()
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
            && raw.is_ascii()
            && !raw.bytes().any(|b| b <= 32 || b == 92)
            && !blocked
                .iter()
                .any(|s| host == *s || host.ends_with(&format!(".{s}"))),
        "provide an unsigned public HTTPS file URL"
    );
    Ok(Some(
        json!({"source":raw,"origin":"public_file","title":u.path().rsplit('/').next(),"author":null,"warnings":[]}),
    ))
}

fn standard_input(args: &Args, prefix: &mut Vec<u8>) -> Result<(String, Option<Value>, Value)> {
    let mut input = std::io::stdin().lock();
    if args.media_source == "auto"
        && (args.ocr || args.frames.is_some() || args.transcribe)
        && !(args.allow_browser
            || args.media.is_some()
            || args.pick.is_some()
            || args.subtitles
            || args.comments
            || args.comments_file.is_some()
            || args.html.is_some())
    {
        input.by_ref().take(12).read_to_end(prefix)?;
        if [
            b"\x1aE\xdf\xa3".as_slice(),
            b"RIFF",
            b"OggS",
            b"fLaC",
            b"ID3",
        ]
        .iter()
        .any(|sig| prefix.starts_with(sig))
            || (prefix.first() == Some(&0) && prefix.get(4..8) == Some(b"ftyp"))
        {
            return Ok(("-".into(), None, json!({"mode":"stdin"})));
        }
    }
    const MAX: usize = 16 * 1024 * 1024;
    let mut bytes = std::mem::take(prefix);
    input
        .take((MAX + 1 - bytes.len()) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX, "pipeline input exceeds 16 MiB");
    resources::read_input(&serde_json::from_slice(&bytes)?, args.pick)
}
fn local_uri(path: &Path) -> Result<String> {
    ensure!(path.is_file(), "--media requires a local regular file");
    Ok(Url::from_file_path(path.canonicalize()?)
        .map_err(|_| anyhow::anyhow!("invalid local path"))?
        .into())
}

pub fn run(mut args: Args, explicit_item: bool) -> Result<Value> {
    if let Some(db) = &args.index
        && (args.get.is_some() || args.search.is_some())
    {
        return evidence::lookup(
            db,
            args.get.as_deref(),
            args.search.as_deref().unwrap_or_default(),
            args.limit,
        );
    }
    let browser = args.media_source == "browser" || args.allow_browser;
    let mut data = json!({});
    let mut prefix = vec![];
    let mut post = None;
    if args.url.as_deref() == Some("-") && args.media_source != "stdin" {
        let (raw, doc, media) = standard_input(&args, &mut prefix)?;
        ensure!(
            doc.is_none()
                || !(args.resolve
                    || args.html.is_some()
                    || args.media.is_some()
                    || args.comments
                    || args.comments_file.is_some()
                    || args.subtitles),
            "request comments and subtitles at the resolve stage"
        );
        args.url = Some(raw);
        post = doc;
        data = media;
    } else if let Some(raw) = &args.url
        && matches!(args.media_source.as_str(), "direct" | "auto")
        && args.html.is_none()
        && args.media.is_none()
        && let Some(file) = file_url(raw)?
    {
        ensure!(
            !args.thumbnails
                && !args.audio_only
                && !args.capabilities
                && !args.subtitles
                && !args.comments
                && args.comments_file.is_none()
                && !args.resolve
                && !browser
                && (args.ocr || args.transcribe || args.frames.is_some()),
            "file URLs require media analysis only"
        );
        data = json!({"mode":"file"});
        post = Some(file);
    }
    let mut doc = if args.media_source == "stdin" || data["mode"] == "stdin" {
        data["mode"] = json!("stdin");
        let mut d = json!({"source":uuid::Uuid::new_v4().urn().to_string(),"origin":"stdin","title":"Piped media","author":null,"warnings":[]});
        if let Some(raw) = &args.cite {
            let key = pages::identity(raw)?;
            ensure!(
                Url::parse(raw)?.query().is_none()
                    || (key[0] == "youtube"
                        && raw == &format!("https://www.youtube.com/watch?v={}", key[1])),
                "remove tracking parameters from citation"
            );
            d["source"] = json!(raw);
            warn(
                &mut d,
                "User-supplied media citation. Association with the post is unverified.",
            );
        }
        d
    } else if let Some(d) = post {
        d
    } else if let Some(raw) = args.url.as_deref() {
        let u = Url::parse(raw)?;
        if matches!(u.host_str(), Some("instagram.com" | "www.instagram.com")) && !explicit_item {
            let slides: Vec<_> = u.query_pairs().filter(|(k, _)| k == "img_index").collect();
            if let Some((_, s)) = slides.first() {
                let n = s.parse::<usize>()?;
                ensure!(
                    slides.len() == 1 && (1..=20).contains(&n) && s == &n.to_string(),
                    "invalid carousel position"
                );
                data["default_item"] = json!(n);
            }
        }
        if browser {
            let key = pages::identity(raw)?;
            if key[0] == "youtube" {
                read_post(
                    &args,
                    &format!("https://www.youtube.com/watch?v={}", key[1]),
                    &mut data,
                )?
            } else {
                ensure!(
                    key[0] == "tiktok" && u.query().is_none(),
                    "browser requires a canonical TikTok or YouTube URL"
                );
                match read_post(&args, raw, &mut data) {
                    Err(_) if args.comments_file.is_none() => {
                        data = json!({});
                        json!({"source":raw,"platform":"tiktok","post_id":key[1],"origin":"user_url","author":null,"title":"TikTok","warnings":["Post metadata unavailable. Source URL supplied by user and unverified."]})
                    }
                    result => result?,
                }
            }
        } else {
            read_post(&args, raw, &mut data)?
        }
    } else {
        let path = args.media.as_deref().context("missing media")?;
        json!({"source":local_uri(path)?,"origin":"local_media","title":path.file_name().and_then(|n|n.to_str()),"author":null,"warnings":[]})
    };
    if browser {
        ensure!(
            doc["platform"] == "tiktok"
                || (doc["platform"] == "youtube" && data["items"][0]["player_heights"].is_array()),
            "browser capture requires a playable public TikTok or YouTube video"
        );
    }
    if args.media_source == "browser" {
        data = json!({"mode":"browser"});
    }
    if matches!(data["mode"].as_str(), Some("stdin" | "file" | "browser")) {
        data["duration"] = json!(args.duration);
    } else {
        ensure!(
            args.duration.is_none(),
            "--duration requires binary stdin, file or browser input"
        );
    }
    doc["schema"] = json!(1);
    if doc.get("captured_at").is_none() {
        doc["captured_at"] = json!(chrono::Utc::now().to_rfc3339());
    }
    let social = matches!(
        doc["platform"].as_str(),
        Some("youtube" | "instagram" | "tiktok")
    );
    if args.capabilities || args.resolve || args.thumbnails || explicit_item || args.audio_only {
        ensure!(social, "requires a YouTube, Instagram or TikTok post");
        resources::check_public_fields(&doc)?;
    }
    if doc["origin"] != "pipeline"
        && data["items"].as_array().is_some_and(|rows| {
            rows.iter().any(|row| {
                row["server_abr"] == true
                    && row["variants"]
                        .as_array()
                        .is_none_or(|vs| vs.iter().all(|v| v["kind"] == "thumbnail"))
            })
        })
    {
        warn(
            &mut doc,
            "YouTube advertises server-managed playback without supported direct streams.",
        );
    }
    if !explicit_item {
        args.item = data["default_item"].as_u64().unwrap_or(1) as usize;
    }
    if args.capabilities {
        let mut result = resources::summary(&doc, &data);
        result["warnings"] = doc["warnings"].clone();
        return Ok(result);
    }
    if !data["items"].is_array() {
        data["items"] = json!([{"duration":data["duration"],"variants":[]}]);
    }
    let analysis = args.ocr || args.transcribe || args.frames.is_some() || args.thumbnails;
    if analysis || args.resolve {
        ensure!(
            args.item > 0 && args.item <= data["items"].as_array().unwrap().len(),
            "no media at this position"
        );
        if social && !args.resolve {
            doc["media_item"] = json!(args.item);
        }
    }
    if let Some(path) = &args.captions {
        let body = local_text(path)?;
        doc["subtitles"] = Value::Array(captions::parse(&body)?);
        warn(
            &mut doc,
            "Caption file supplied locally. Association with the source is unverified.",
        );
        doc["subtitle_source"] = json!({"kind":"local_file","language":args.language,"sha256":hex::encode(<sha2::Sha256 as sha2::Digest>::digest(body.as_bytes()))});
    }
    if args.start > 0 || args.end.is_some() {
        let (start, end) = (
            (args.start * 1000) as u64,
            (args.end.unwrap_or(900) * 1000) as u64,
        );
        doc["interval"] = json!({"start_ms":start,"end_ms":end});
        if let Some(rows) = doc.get_mut("subtitles").and_then(Value::as_array_mut) {
            rows.retain(|r| {
                r["end_ms"].as_u64().unwrap_or(0) > start
                    && r["start_ms"].as_u64().unwrap_or(u64::MAX) < end
            });
        }
    }
    if args.resolve {
        if args.html.is_some() {
            warn(
                &mut doc,
                "User-supplied Instagram HTML. Delivery links are unverified and may have expired.",
            );
        }
        if resources::summary(&doc, &data)["available"]["video"] != true {
            warn(&mut doc, "No supported public video link was found.");
        }
        return resources::handoff(&doc, &data);
    }
    if let Some(path) = &args.media {
        if args.url.is_some() {
            warn(
                &mut doc,
                "Media supplied locally. Association with the post is unverified.",
            );
        }
        doc["media_source"] = json!(local_uri(path)?);
    }
    if analysis || args.media.is_some() {
        media::analyse(&mut doc, &data, &args, &prefix)?;
    }
    if social {
        resources::check_public_fields(&doc)?;
    }
    let texts = evidence::attach(&mut doc)?;
    if let Some(db) = &args.index {
        if args.item > 1 {
            doc["archive_key"] = json!(format!(
                "{}#item={}",
                doc["source"].as_str().context("missing source")?,
                args.item
            ));
        }
        evidence::save(db, &doc, &texts)?;
    }
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn size_limit_includes_bom() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("page");
        let mut bytes = vec![b'a'; LIMIT as usize];
        bytes[..3].copy_from_slice(b"\xef\xbb\xbf");
        std::fs::write(&file, &bytes).unwrap();
        assert_eq!(local_text(&file).unwrap().len(), LIMIT as usize - 3);
        bytes.push(b'a');
        std::fs::write(&file, bytes).unwrap();
        assert!(local_text(&file).is_err());
    }
    #[test]
    fn signed_file_is_never_an_archive_key() {
        for raw in [
            "https://example.com/clip.mp4?key=PRIVATE",
            "https://user@host/clip.mp4",
            "https://127.0.0.1/clip.mp4",
        ] {
            assert!(file_url(raw).is_err());
        }
    }
}
