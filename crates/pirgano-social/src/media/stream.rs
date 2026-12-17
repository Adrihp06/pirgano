use super::*;
use process::Worker;
fn tick(i: usize) -> usize {
    (i as f64 + 1751. * (i as f64 / 47.).powi(3)).round_ties_even() as usize
}
fn decoder(
    work: &Path,
    seconds: Option<usize>,
    count: usize,
    start: usize,
    audio: bool,
    deadline: Instant,
) -> Result<Worker> {
    let mut cmd = Command::new(adapters::tool("ffmpeg")?);
    cmd.current_dir(work).args([
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "pipe",
        "-format_whitelist",
        "mov,matroska,webm,ogg,wav,mp3,flac,aac",
        "-max_pixels",
        "9437184",
        "-threads",
        "1",
        "-filter_threads",
        "1",
        if audio { "-vn" } else { "-an" },
        "-i",
        "pipe:0",
        "-threads",
        "1",
        "-t",
        &seconds.unwrap_or(900 - start).to_string(),
    ]);
    if audio {
        cmd.args(["-map", "0:a:0"]);
        if start > 0 {
            cmd.args(["-af", &format!("atrim=start={start},asetpts=PTS-STARTPTS")]);
        }
        cmd.args(["-c:a", "pcm_s16le", "-ac", "1", "-ar", "16000", "audio.wav"]);
    } else {
        let trim = if start > 0 {
            format!("trim=start={start},setpts=PTS-STARTPTS,")
        } else {
            String::new()
        };
        let filter = if let Some(sec) = seconds {
            format!("fps={count}/{sec}:start_time=0,")
        } else {
            format!(
                "fps=2:start_time=0,select='{}',",
                (0..48)
                    .map(|i| format!("eq(n,{})", tick(i)))
                    .collect::<Vec<_>>()
                    .join("+")
            )
        };
        cmd.args([
            "-map",
            "0:v:0",
            "-vf",
            &format!("{trim}{filter}{SCALE}"),
            "-vsync",
            "0",
            "-frames:v",
            &count.to_string(),
            "-c:v",
            "png",
            "frame-%04d.png",
        ]);
    }
    Worker::spawn(&mut cmd, deadline)
}

pub(super) fn source(args: &Args, request: &Value, deadline: Instant) -> Result<Worker> {
    let mut cmd = Command::new(std::env::current_exe()?);
    if let Some(path) = &args.config {
        cmd.arg("--config").arg(path);
    }
    let mut child = Worker::spawn(cmd.arg("social-source"), deadline)?;
    ensure!(
        child.send(&serde_json::to_vec(request)?),
        "public source failed"
    );
    child.input.take();
    Ok(child)
}
fn frames(
    doc: &mut Value,
    work: &Path,
    args: &Args,
    seconds: Option<usize>,
    count: usize,
) -> Result<()> {
    let files: Vec<_> = (1..=count)
        .map(|i| work.join(format!("frame-{i:04}.png")))
        .take_while(|p| p.is_file())
        .collect();
    ensure!(!files.is_empty(), "no usable video samples");
    let pixels = process::run(
        Command::new(adapters::tool("ffmpeg")?)
            .current_dir(work)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-threads",
                "1",
                "-i",
                "frame-%04d.png",
                "-frames:v",
                &count.to_string(),
                "-vf",
                "scale=96:54,format=gray",
                "-threads",
                "1",
                "-f",
                "rawvideo",
                "pipe:1",
            ]),
        frames::SIZE * count,
        after(45),
        &[],
    )?;
    ensure!(
        pixels.len() == files.len() * frames::SIZE,
        "incomplete video samples"
    );
    doc["sampling"] = json!({"duration_ms":seconds.map(|s|s*1000),"samples":files.len()});
    doc["frames"] = json!([]);
    doc["ocr"] = json!([]);
    let mut samples = frames::Samples::new(doc["branches"]["ocr"] == "pending");
    for (i, (png, bytes)) in files
        .into_iter()
        .zip(pixels.as_chunks::<{ frames::SIZE }>().0)
        .enumerate()
    {
        let ms = seconds.map_or_else(
            || tick(i) * 500,
            |s| ((i * s * 1000) as f64 / count as f64).round_ties_even() as usize,
        );
        samples.add(doc, args.start * 1000 + ms, png, bytes)?;
    }
    samples.finish(doc, args)
}

pub(super) struct Job<'a> {
    pub mode: &'a str,
    pub url: Option<&'a str>,
    pub duration: Option<usize>,
    pub audio: bool,
    pub visual: bool,
    pub prefix: &'a [u8],
}
impl Job<'_> {
    pub fn run(&self, doc: &mut Value, args: &Args) -> Result<()> {
        if self.duration.is_some_and(|s| s > 900) && args.end.is_none() {
            warn(doc, "Only the first 15 minutes can be analysed.");
        }
        let stop = args.end.unwrap_or(900).min(self.duration.unwrap_or(900));
        ensure!(args.start < stop, "Interval starts outside the media");
        let seconds = self.duration.or(args.end).map(|_| stop - args.start);
        let count = if self.visual {
            seconds.map_or(48, |s| (args.limit * 3).clamp(12, 48).min(2 * s))
        } else {
            0
        };
        let tmp = tempfile::tempdir()?;
        let work = tmp.path();
        let deadline = after(if matches!(self.mode, "browser" | "stdin") {
            1080
        } else {
            120
        });
        let mut decoders = vec![];
        for (audio, wanted) in [(true, self.audio), (false, self.visual)] {
            if wanted {
                decoders.push((
                    audio,
                    decoder(work, seconds, count, args.start, audio, deadline)?,
                ));
            }
        }
        let mut feed = |data: &[u8]| {
            let mut active = false;
            for (_, w) in &mut decoders {
                active |= w.send(data);
            }
            active
        };
        match self.mode {
            "stdin" => {
                let mut received = false;
                process::transfer(
                    std::io::stdin(),
                    deadline,
                    |block| {
                        received = true;
                        feed(block)
                    },
                    self.prefix,
                )?;
                ensure!(received, "Empty or unreadable media input.");
            }
            "browser" => {
                browser_capture::capture(
                    doc["platform"].as_str().context("missing platform")?,
                    doc["post_id"].as_str().context("missing id")?,
                    self.audio,
                    self.visual,
                    |data| Ok(feed(data)),
                )?;
                if doc["platform"] == "youtube" {
                    doc["capture_verified"] = json!(false);
                    warn(
                        doc,
                        "The selected tab and its audio cannot be verified against this YouTube URL.",
                    );
                }
                warn(
                    doc,
                    "User-shared tab. Media timestamps refer to capture time, not the original timeline.",
                );
            }
            _ => {
                let request = if self.mode == "file" {
                    json!({"url":doc["source"],"file":true})
                } else {
                    json!({"url":doc["source"],"media":self.url.context("missing stream")?})
                };
                let mut src = source(args, &request, deadline)?;
                let active = process::transfer(src.output.take().unwrap(), deadline, feed, &[])?;
                let (ok, details) = src.finish()?;
                ensure!(
                    ok || (!active
                        && String::from_utf8_lossy(&details)
                            .contains("decoder closed the media pipe")),
                    "{}",
                    adapters::source_error(&details)
                );
            }
        }
        for (_, worker) in &mut decoders {
            worker.input.take();
        }
        doc["media_source"] = doc["source"].clone();
        for (audio, worker) in decoders {
            let (ok, err) = worker.finish()?;
            if !ok {
                let missing = String::from_utf8_lossy(&err).contains("matches no streams");
                mark(doc, audio, !audio, if missing { "empty" } else { "failed" });
                warn(
                    doc,
                    match (audio, missing) {
                        (true, true) => "No audio track.",
                        (true, false) => "Audio decoding failed.",
                        (false, true) => "No video track.",
                        _ => "Video decoding failed.",
                    },
                );
            } else if audio {
                let wav = work.join("audio.wav");
                if !wav.metadata().is_ok_and(|m| m.len() > 80) {
                    mark(doc, true, false, "failed");
                    warn(doc, "Audio decoding failed.");
                } else if transcribe(doc, &wav, args).is_err() {
                    mark(doc, true, false, "failed");
                    warn(
                        doc,
                        "Speech recognition failed. Check the local speech model and runtime.",
                    );
                }
            } else if frames(doc, work, args, seconds, count).is_err() {
                mark(doc, false, true, "failed");
                warn(doc, "Frame sampling or export failed.");
            }
        }
        Ok(())
    }
}
