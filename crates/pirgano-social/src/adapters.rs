//! Optional, explicit local workers. Missing tools never trigger an installer.
use crate::{captions, pipeline::local_text};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    env,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) fn tool(name: &str) -> Result<PathBuf> {
    let paths = env::var_os("PATH").unwrap_or_default();
    find_tool(name, &paths, env::consts::EXE_SUFFIX)
        .with_context(|| format!("{name} unavailable. No dependencies were installed."))
}

fn find_tool(name: &str, paths: &std::ffi::OsStr, suffix: &str) -> Option<PathBuf> {
    let filename = format!("{name}{suffix}");
    env::split_paths(paths)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(&filename))
        .find(|p| p.is_file())
}

fn nonempty_file(path: &Path) -> bool {
    path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
}

fn has_voice_model(dir: &Path, language: &str) -> bool {
    dir.read_dir().is_ok_and(|mut items| {
        items.any(|entry| {
            let Ok(entry) = entry else { return false };
            let path = entry.path();
            path.extension().is_some_and(|ext| ext == "tzf")
                && path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|stem| {
                        stem.split('-').any(|code| {
                            (2..=3).contains(&code.len())
                                && code.bytes().all(|b| b.is_ascii_alphabetic())
                                && (language == "auto" || code.eq_ignore_ascii_case(language))
                        })
                    })
                && nonempty_file(&path)
        })
    })
}
fn configured(name: &str) -> Result<PathBuf> {
    let p = PathBuf::from(env::var_os(name).unwrap_or_default());
    ensure!(p.is_absolute(), "Set {name} to an absolute local path");
    Ok(p)
}
fn run(cmd: &mut Command, secs: u64) -> Result<()> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("local worker unavailable")?;
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "local worker failed");
            return Ok(());
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            bail!("local worker timed out")
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}
pub fn voice_engine(requested: Option<&str>) -> String {
    requested
        .unwrap_or_else(|| {
            if env::var_os("PIRGANO_WHISPER_MODEL").is_some()
                && env::var_os("PIRGANO_TINYASR_DIR").is_none()
            {
                "whisper.cpp"
            } else {
                "tinyasr"
            }
        })
        .to_owned()
}
pub fn check_voice(language: &str, engine: &str) -> Result<()> {
    ensure!(
        language == "auto"
            || ((2..=3).contains(&language.len())
                && language.bytes().all(|c| c.is_ascii_lowercase())),
        "use auto or a lowercase language code"
    );
    match engine {
        "tinyasr" => {
            let dir = configured("PIRGANO_TINYASR_DIR")?;
            ensure!(
                nonempty_file(&dir.join("silero_vad.onnx"))
                    && (language != "auto" || nonempty_file(&dir.join("tinylid.bin")))
                    && has_voice_model(&dir, language),
                "missing tinyasr recognition, VAD or language identification files"
            );
            tool("tinyasr-srt")?;
        }
        "whisper.cpp" => {
            ensure!(
                nonempty_file(&configured("PIRGANO_WHISPER_MODEL")?),
                "missing local Whisper model"
            );
            tool("whisper-cli")?;
        }
        _ => bail!("unsupported speech engine"),
    }
    Ok(())
}
pub fn transcribe(wav: &Path, language: &str, engine: &str) -> Result<Vec<Value>> {
    check_voice(language, engine)?;
    let dir = tempfile::tempdir()?;
    let out = dir.path().join("speech.srt");
    let wav = wav.canonicalize()?;
    if engine == "tinyasr" {
        run(
            Command::new(tool("tinyasr-srt")?)
                .current_dir(dir.path())
                .arg(configured("PIRGANO_TINYASR_DIR")?)
                .arg(wav)
                .arg(language)
                .stdout(File::create(&out)?),
            300,
        )?;
        if out.metadata()?.len() == 0 {
            return Ok(vec![]);
        }
    } else {
        run(
            Command::new(tool("whisper-cli")?)
                .current_dir(dir.path())
                .arg("-m")
                .arg(configured("PIRGANO_WHISPER_MODEL")?)
                .args(["-l", language, "-t", "2", "-osrt", "-of"])
                .arg(dir.path().join("speech"))
                .arg("-f")
                .arg(wav)
                .stdout(Stdio::null()),
            300,
        )?;
    }
    captions::parse(&local_text(&out)?)
}
fn ocr_worker() -> Result<PathBuf> {
    let sibling =
        env::current_exe()?.with_file_name(format!("pirgano-ocr{}", env::consts::EXE_SUFFIX));
    if sibling.is_file() {
        Ok(sibling)
    } else {
        tool("pirgano-ocr")
    }
}
// Official Paddle exports start with Global.model_name. The worker validates
// the complete YAML, dictionary and inference graph when it opens an image.
fn ocr_variant(dir: &Path, role: &str) -> Result<&'static str> {
    let config = dir.join("inference.yml");
    ensure!(
        nonempty_file(&dir.join("inference.onnx"))
            && config
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() < 4 * 1024 * 1024),
        "missing local OCR pair"
    );
    let mut header = vec![];
    File::open(config)?.take(1024).read_to_end(&mut header)?;
    let header = String::from_utf8_lossy(&header);
    let mut lines = header.trim_start_matches('\u{feff}').trim_start().lines();
    ensure!(
        lines.next().map(str::trim_end) == Some("Global:"),
        "missing OCR header"
    );
    let name = lines
        .next()
        .filter(|s| s.starts_with([' ', '\t']))
        .and_then(|s| s.trim().strip_prefix("model_name:"))
        .map(str::trim)
        .context("missing OCR model name")?;
    ["tiny", "small", "medium"]
        .into_iter()
        .find(|size| name == format!("PP-OCRv6_{size}_{role}"))
        .context("unexpected PP-OCRv6 model")
}
pub fn check_ocr() -> Result<()> {
    let det = ocr_variant(&configured("PIRGANO_OCR_DET")?, "det")?;
    let rec = ocr_variant(&configured("PIRGANO_OCR_REC")?, "rec")?;
    ensure!(det == rec, "select matching OCR variants");
    ocr_worker()?;
    Ok(())
}
pub fn ocr(path: &Path) -> Result<Vec<Value>> {
    check_ocr()?;
    let dir = tempfile::tempdir()?;
    let out = dir.path().join("result.json");
    run(
        Command::new(ocr_worker()?)
            .arg(path.canonicalize()?)
            .current_dir(dir.path())
            .env("OMP_NUM_THREADS", "1")
            .stdout(File::create(&out)?),
        90,
    )?;
    let rows: Vec<Value> = serde_json::from_str(&local_text(&out)?)?;
    ensure!(
        rows.iter().all(|r| r["text"].is_string()),
        "invalid OCR output"
    );
    Ok(rows)
}
pub fn source_error(stderr: &[u8]) -> String {
    let message = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    let reason = [
        ("unsupported public media", "unsupported media URL"),
        ("expected mp4", "not an MP4"),
        (
            "robots.txt unavailable: http 403",
            "robots.txt unavailable, HTTP 403",
        ),
        (
            "robots.txt unavailable: http 429",
            "robots.txt unavailable, HTTP 429",
        ),
        ("robots.txt unavailable", "robots.txt unavailable"),
        ("robots", "robots policy"),
        ("cooldown", "cooldown"),
        ("http 403", "HTTP 403"),
        ("http 429", "HTTP 429"),
        ("http 404", "HTTP 404"),
        ("http 410", "HTTP 410"),
        ("no readable public post", "no readable public post"),
        ("unsupported public", "unsupported post or track"),
    ]
    .into_iter()
    .find(|(k, _)| message.contains(k))
    .map(|(_, v)| v)
    .unwrap_or("unavailable, blocked or unreadable");
    format!("public source failed ({reason})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_source_warnings_keep_the_failure_stage_but_drop_private_details() {
        for (detail, expected) in [
            (
                "robots.txt unavailable: HTTP 403",
                "robots.txt unavailable, HTTP 403",
            ),
            (
                "robots.txt unavailable: HTTP 429",
                "robots.txt unavailable, HTTP 429",
            ),
            ("HTTP 403", "HTTP 403"),
            ("broken connection", "unavailable, blocked or unreadable"),
        ] {
            let err = format!("{detail} at https://media.invalid/?sig=PRIVATE");
            assert_eq!(
                source_error(err.as_bytes()),
                format!("public source failed ({expected})")
            );
        }
    }

    #[test]
    fn workers_use_absolute_path_entries_and_the_platform_suffix() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin with spaces");
        std::fs::create_dir(&bin).unwrap();
        let paths = env::join_paths([Path::new("."), Path::new("tools"), &bin]).unwrap();
        File::create(bin.join("ffmpeg.cmd")).unwrap();
        File::create(bin.join("ffmpeg")).unwrap();
        assert!(find_tool("ffmpeg", &paths, ".exe").is_none());
        File::create(bin.join("ffmpeg.exe")).unwrap();
        assert_eq!(
            find_tool("ffmpeg", &paths, ".exe"),
            Some(bin.join("ffmpeg.exe"))
        );
        assert_eq!(find_tool("ffmpeg", &paths, ""), Some(bin.join("ffmpeg")));
        assert!(find_tool("ffmpeg", std::ffi::OsStr::new("tools"), "").is_none());
    }

    #[test]
    fn preflight_checks_tinyasr_language_groups_before_streaming() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        std::fs::create_dir(path.join("ja.tzf")).unwrap();
        File::create(path.join("en-es-it-pt.tzf.gz")).unwrap();
        assert!(!has_voice_model(path, "auto"));
        File::create(path.join("en-ES-it-pt.tzf")).unwrap();
        assert!(!has_voice_model(path, "es"));
        std::fs::write(path.join("en-ES-it-pt.tzf"), "fixture").unwrap();
        assert!(has_voice_model(path, "es"));
        assert!(has_voice_model(path, "auto"));
        assert!(!has_voice_model(path, "ja"));
        assert!(!has_voice_model(path, "fr"));
    }

    #[test]
    fn preflight_reads_only_an_official_ocr_header_with_the_right_role() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let yml = path.join("inference.yml");
        let weights = path.join("inference.onnx");
        std::fs::write(
            &yml,
            "\u{feff}Global:\r\n  model_name: PP-OCRv6_tiny_det\r\n",
        )
        .unwrap();
        File::create(&weights).unwrap();
        assert!(ocr_variant(path, "det").is_err());
        std::fs::write(&weights, "fixture").unwrap();
        assert_eq!(ocr_variant(path, "det").unwrap(), "tiny");
        assert!(ocr_variant(path, "rec").is_err());
        for invalid in [
            "",
            "Global:\nmodel_name: PP-OCRv6_tiny_rec",
            "Global:\n  model_name: PP-OCRv6_large_rec",
            "Other:\n  model_name: PP-OCRv6_tiny_rec",
        ] {
            std::fs::write(&yml, invalid).unwrap();
            assert!(ocr_variant(path, "rec").is_err());
        }
    }
}
