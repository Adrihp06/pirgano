use super::*;
const INPUT: [&str; 6] = [
    "-protocol_whitelist",
    "file",
    "-format_whitelist",
    "mov,matroska,webm,ogg,wav,mp3,flac,aac,avi",
    "-v",
    "error",
];
pub fn analyse(doc: &mut Value, args: &Args, path: &Path, speech: bool) -> Result<()> {
    if args.transcribe && !speech {
        warn(
            doc,
            "Using available subtitles. Speech recognition skipped.",
        );
        if !args.ocr && args.frames.is_none() {
            return Ok(());
        }
    }
    let source = path.canonicalize()?;
    ensure!(
        source.is_file() && source.metadata()?.len() <= 1024 * 1024 * 1024,
        "expected regular file up to 1 GiB"
    );
    let raw = process::run(
        Command::new(adapters::tool("ffprobe")?)
            .args(INPUT)
            .args([
                "-show_entries",
                "format=duration:stream=codec_type,width,height",
                "-of",
                "json",
            ])
            .arg(&source),
        1024 * 1024,
        after(12),
        &[],
    )?;
    let meta: Value = serde_json::from_slice(&raw)?;
    let duration = meta["format"]["duration"]
        .as_str()
        .context("unknown media duration")?
        .parse::<f64>()?;
    ensure!(
        duration > 0. && duration <= 900.,
        "expected media up to 15 minutes"
    );
    let duration = duration.min(args.end.unwrap_or(900) as f64) - args.start as f64;
    ensure!(duration > 0., "Interval starts outside the media");
    let streams = meta["streams"].as_array().context("missing streams")?;
    let video = streams.iter().find(|s| s["codec_type"] == "video");
    if let Some(video) = video {
        ensure!(
            video["width"]
                .as_u64()
                .unwrap_or(0)
                .saturating_mul(video["height"].as_u64().unwrap_or(0))
                <= 4096 * 2304,
            "video resolution exceeds 4K limit"
        );
    }
    let tmp = tempfile::tempdir()?;
    let ffmpeg = adapters::tool("ffmpeg")?;
    let at = |time: &str| {
        let mut cmd = Command::new(&ffmpeg);
        cmd.args(["-nostdin", "-y"])
            .args(INPUT)
            .args(["-max_pixels", "9437184", "-threads", "2", "-ss", time, "-i"])
            .arg(&source);
        cmd
    };
    for key in ["frames", "ocr", "transcript"] {
        doc[key] = json!([]);
    }
    let branched = doc["branches"].is_object();
    if speech && doc["branches"]["transcript"] != "unavailable" {
        if streams.iter().any(|s| s["codec_type"] == "audio") {
            let wav = tmp.path().join("audio.wav");
            let audio = process::run(
                at(&args.start.to_string())
                    .args([
                        "-map",
                        "0:a:0",
                        "-vn",
                        "-t",
                        &duration.to_string(),
                        "-ac",
                        "1",
                        "-ar",
                        "16000",
                        "-c:a",
                        "pcm_s16le",
                    ])
                    .arg(&wav),
                0,
                after(45),
                &[],
            )
            .and_then(|_| transcribe(doc, &wav, args));
            if let Err(e) = audio {
                if !branched {
                    return Err(e);
                }
                mark(doc, true, false, "failed");
                warn(doc, "Audio decoding or speech recognition failed.");
            } else if doc["transcript"] == json!([]) {
                warn(doc, "No speech recognized.");
            }
        } else {
            warn(doc, "No audio stream.");
        }
    }
    if video.is_none() {
        if args.frames.is_some() || args.ocr {
            warn(doc, "No video stream.");
        }
        return Ok(());
    }
    let ocr = args.ocr && doc["branches"]["ocr"] != "unavailable";
    if args.frames.is_none() && !ocr && (speech || branched) {
        return Ok(());
    }
    if let Err(e) = sample_video(doc, args, duration, tmp.path(), at, ocr) {
        if !branched {
            return Err(e);
        }
        mark(doc, false, true, "failed");
        warn(doc, "Frame sampling or export failed.");
    }
    Ok(())
}

fn sample_video(
    doc: &mut Value,
    args: &Args,
    duration: f64,
    work: &Path,
    at: impl Fn(&str) -> Command,
    ocr: bool,
) -> Result<()> {
    let deadline = after(180);
    let count = (args.limit * 3)
        .clamp(12, 48)
        .min((duration * 2.).ceil() as usize);
    doc["sampling"] =
        json!({"duration_ms":(duration*1000.).round_ties_even() as usize,"samples":count});
    let mut samples = frames::Samples::new(ocr);
    for i in 0..count {
        let ms = args.start * 1000
            + (i as f64 * duration * 1000. / count as f64).round_ties_even() as usize;
        let png = work.join(format!("{ms}.png"));
        let pixels = process::run(
            at(&format!("{:.3}", ms as f64 / 1000.))
                .args([
                    "-map",
                    "0:v:0",
                    "-frames:v",
                    "1",
                    "-vf",
                    SCALE,
                    "-threads",
                    "1",
                ])
                .arg(&png)
                .args([
                    "-map",
                    "0:v:0",
                    "-frames:v",
                    "1",
                    "-vf",
                    "scale=96:54,format=gray",
                    "-threads",
                    "1",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ]),
            frames::SIZE,
            deadline.min(after(45)),
            &[],
        )?;
        if !pixels.is_empty() && png.is_file() {
            samples.add(doc, ms, png, &pixels)?;
        }
    }
    samples.finish(doc, args)
}
