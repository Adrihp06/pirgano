//! Exercise the real decoders with synthetic audio and video. The recognizers
//! are deliberately small stand-ins. They check their inputs and can fail
//! independently without fetching weights or requiring an account.
#![cfg(all(unix, feature = "social-extract"))]

mod common;
use common::{BIN, TempDir, isolated_env};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Stdio};

struct Clip(TempDir);

#[test]
fn absent_workers_are_reported_before_decoding_or_opening_a_browser() {
    let home = TempDir::new("native-preflight");
    let root = home.path();
    fs::create_dir(root.join("bin")).unwrap();
    for tool in ["ffmpeg", "xdg-open", "open", "pirgano-ocr", "tinyasr-srt"] {
        Clip::worker(root, tool, "echo called > \"$HOME/called\"; exit 1");
    }
    let mut cli = Command::new(BIN);
    isolated_env(&mut cli, root);
    let out = cli
        .current_dir(root)
        .env("PATH", root.join("bin"))
        .args([
            "extract",
            "-",
            "--media-source",
            "stdin",
            "--transcribe",
            "--ocr",
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(out.status.success());
    assert_eq!(
        doc["branches"],
        json!({"ocr":"unavailable","transcript":"unavailable"})
    );
    assert_eq!(doc["warnings"].as_array().unwrap().len(), 2);
    assert!(!root.join("called").exists());
}

impl Clip {
    fn new(audio: bool, video: bool) -> Self {
        let home = TempDir::new("native-media");
        let dir = home.path();
        for folder in ["bin", "models", "det", "rec", "work"] {
            fs::create_dir(dir.join(folder)).unwrap();
        }
        // The CLI prefers a sibling OCR executable to PATH. Keep that search
        // local even if a real worker was built in the same Cargo target.
        // A symlink would resolve back into the build directory.
        let exe = dir.join("pirgano");
        if fs::hard_link(BIN, &exe).is_err() {
            fs::copy(BIN, exe).unwrap();
        }
        let path = std::env::var_os("PATH").unwrap();
        for tool in ["ffmpeg", "ffprobe"] {
            let exe = std::env::split_paths(&path)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(tool))
                .find(|f| f.is_file())
                .expect("install FFmpeg including ffprobe for media tests");
            symlink(exe, dir.join("bin").join(tool)).unwrap();
        }
        let mut generate = Command::new(dir.join("bin/ffmpeg"));
        isolated_env(&mut generate, dir);
        generate.current_dir(dir).args(["-nostdin", "-v", "error"]);
        if video {
            generate.args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x96:rate=8:duration=2",
            ]);
        }
        if audio {
            generate.args(["-f", "lavfi", "-i", "sine=duration=2"]);
        }
        if video {
            generate.args(["-c:v", "libvpx", "-threads", "1"]);
        }
        if audio {
            generate.args(["-c:a", "libopus"]);
        }
        assert!(generate.arg("sample.webm").status().unwrap().success());
        for role in ["det", "rec"] {
            fs::write(
                dir.join(role).join("inference.yml"),
                format!("Global:\n  model_name: PP-OCRv6_small_{role}\n"),
            )
            .unwrap();
            fs::write(dir.join(role).join("inference.onnx"), "fixture").unwrap();
        }
        for file in ["es.tzf", "silero_vad.onnx"] {
            fs::write(dir.join("models").join(file), "fixture").unwrap();
        }
        Self::worker(
            dir,
            "tinyasr-srt",
            r#"
test -s "$2" && test "$3" = es || exit 1
printf '1\n00:00:00,000 --> 00:00:00,300\nPrueba de voz\n'
"#,
        );
        Self::worker(
            dir,
            "pirgano-ocr",
            r#"
test -s "$1" || exit 1
echo '[{"text":"Cartel 東京","confidence":0.95}]'
"#,
        );
        Self(home)
    }

    fn worker(root: &Path, name: &str, body: &str) {
        let script = root.join("bin").join(name);
        fs::write(&script, format!("#!/bin/sh\nif [ \"$FAIL\" = \"{name}\" ]; then echo PRIVATE >&2; exit 1; fi\n{body}")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn run(&self, mode: &str, fail: &str) -> Value {
        let root = self.0.path();
        let mut cli = Command::new(root.join("pirgano"));
        isolated_env(&mut cli, root);
        cli.current_dir(root)
            .env("TMPDIR", root.join("work"))
            .env("PATH", root.join("bin"))
            .env("FAIL", fail)
            .arg("extract");
        if fail != "models" {
            cli.env("PIRGANO_TINYASR_DIR", root.join("models"))
                .env("PIRGANO_OCR_DET", root.join("det"))
                .env("PIRGANO_OCR_REC", root.join("rec"));
        }
        let input = root.join("sample.webm");
        if mode == "file" {
            cli.arg("--media").arg(input);
        } else {
            cli.args(["-", "--duration", "2"])
                .stdin(Stdio::from(fs::File::open(input).unwrap()));
            if mode != "auto" {
                cli.args(["--media-source", mode]);
            }
        }
        let dest = if fail == "export" {
            "conflict"
        } else {
            "frames"
        };
        if fail == "export" {
            fs::write(root.join(dest), "keep").unwrap();
        }
        let out = cli
            .args([
                "--start",
                "1",
                "--end",
                "2",
                "--transcribe",
                "--speech-language",
                "es",
                "--frames",
                dest,
                "--ocr",
            ])
            .output()
            .unwrap();
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(out.status.success(), "{mode}/{fail} {doc}");
        assert!(!doc.to_string().contains("PRIVATE"));
        assert!(!String::from_utf8_lossy(&out.stderr).contains("PRIVATE"));
        assert_eq!(fs::read_dir(root.join("work")).unwrap().count(), 0);
        if fail == "export" {
            assert_eq!(fs::read(root.join(dest)).unwrap(), b"keep");
        }
        if doc["branches"]["frames"] == "ok" {
            let frames = doc["frames"].as_array().unwrap();
            assert!(!frames.is_empty());
            for frame in frames {
                let ms = frame["start_ms"].as_u64().unwrap();
                assert!((1000..2000).contains(&ms));
                assert!(root.join(frame["path"].as_str().unwrap()).is_file());
            }
        }
        for (field, text, end) in [
            ("transcript", "Prueba de voz", 1300),
            ("ocr", "Cartel 東京", 1500),
        ] {
            if doc["branches"][field] == "ok" {
                assert_eq!(doc[field][0]["text"], text);
                assert_eq!(doc[field][0]["start_ms"], 1000);
                assert_eq!(doc[field][0]["end_ms"], end);
                let pointer = format!("/{field}/0/text");
                assert!(
                    doc["evidence"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|e| e["pointer"] == pointer)
                );
            }
        }
        doc
    }
}

#[test]
#[ignore = "requires FFmpeg and ffprobe"]
fn automatic_and_explicit_streams_keep_the_same_interval_and_cues() {
    let clip = Clip::new(true, true);
    let doc = clip.run("stdin", "");
    assert_eq!(
        doc["branches"],
        json!({"frames":"ok","ocr":"ok","transcript":"ok"})
    );
    assert_eq!(doc["sampling"], json!({"duration_ms":1000,"samples":2}));
    let auto = clip.run("auto", "");
    for key in [
        "branches",
        "media_mode",
        "sampling",
        "frames",
        "ocr",
        "transcript",
        "warnings",
    ] {
        assert_eq!(doc[key], auto[key], "{key}");
    }
}

#[test]
#[ignore = "requires FFmpeg and ffprobe"]
fn a_missing_track_is_empty_and_leaves_the_other_decoder_usable() {
    let audio = Clip::new(true, false);
    let video = Clip::new(false, true);
    for mode in ["stdin", "file"] {
        assert_eq!(
            audio.run(mode, "")["branches"],
            json!({"frames":"empty","ocr":"empty","transcript":"ok"})
        );
        assert_eq!(
            video.run(mode, "")["branches"],
            json!({"frames":"ok","ocr":"ok","transcript":"empty"})
        );
    }
}

#[test]
#[ignore = "requires FFmpeg and ffprobe"]
fn decoder_failure_is_distinct_from_a_missing_track() {
    let clip = Clip::new(true, true);
    let dir = clip.0.path();
    fs::rename(dir.join("bin/ffmpeg"), dir.join("bin/ffmpeg-real")).unwrap();
    Clip::worker(
        dir,
        "ffmpeg",
        r#"
for arg in "$@"; do
    if [ "$FAIL" = "silent-audio" ] && [ "$arg" = "0:a:0" ]; then exit 0; fi
    if [ "$arg" = "$FAIL" ]; then echo PRIVATE >&2; exit 1; fi
done
exec ffmpeg-real "$@"
"#,
    );
    for mode in ["stdin", "file"] {
        assert_eq!(
            clip.run(mode, "silent-audio")["branches"],
            json!({"frames":"ok","ocr":"ok","transcript":"failed"})
        );
        assert_eq!(
            clip.run(mode, "0:a:0")["branches"],
            json!({"frames":"ok","ocr":"ok","transcript":"failed"})
        );
        assert_eq!(
            clip.run(mode, "0:v:0")["branches"],
            json!({"frames":"failed","ocr":"failed","transcript":"ok"})
        );
    }
}

#[test]
#[ignore = "requires FFmpeg and ffprobe"]
fn a_bad_local_source_or_failed_single_operation_still_fails_the_request() {
    let clip = Clip::new(true, true);
    let root = clip.0.path();
    fs::write(root.join("bad.webm"), "not media").unwrap();
    for args in [
        &["--media", "sample.webm", "--transcribe"][..],
        &["--media", "sample.webm", "--ocr"],
        &[
            "--media",
            "bad.webm",
            "--frames",
            "selected",
            "--transcribe",
        ],
    ] {
        let mut cli = Command::new(root.join("pirgano"));
        isolated_env(&mut cli, root);
        let out = cli
            .current_dir(root)
            .env("PATH", root.join("bin"))
            .arg("extract")
            .args(args)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(doc["error"].is_string());
        assert!(doc.get("branches").is_none());
    }
}

#[test]
#[ignore = "requires FFmpeg and ffprobe"]
fn a_worker_failure_does_not_discard_successful_siblings() {
    let clip = Clip::new(true, true);
    for mode in ["stdin", "file"] {
        for (failure, expected) in [
            (
                "tinyasr-srt",
                json!({"frames":"ok","ocr":"ok","transcript":"failed"}),
            ),
            (
                "pirgano-ocr",
                json!({"frames":"ok","ocr":"failed","transcript":"ok"}),
            ),
            (
                "models",
                json!({"frames":"ok","ocr":"unavailable","transcript":"unavailable"}),
            ),
        ] {
            let doc = clip.run(mode, failure);
            assert_eq!(doc["branches"], expected, "{mode}/{failure} {doc}");
            if failure == "models" {
                let warnings = doc["warnings"].to_string();
                assert!(warnings.contains("PIRGANO_TINYASR_DIR"));
                assert!(warnings.contains("Configure local OCR models"));
                assert!(!warnings.contains("decoding failed"));
            }
        }
    }
}

#[test]
#[ignore = "requires FFmpeg and ffprobe"]
fn empty_input_is_distinct_from_a_corrupt_container() {
    let clip = Clip::new(true, true);
    let file = clip.0.path().join("sample.webm");
    fs::write(&file, "").unwrap();
    let doc = clip.run("stdin", "");
    assert_eq!(
        doc["branches"],
        json!({"frames":"unavailable","ocr":"unavailable","transcript":"unavailable"})
    );
    assert_eq!(doc["warnings"], json!(["Empty or unreadable media input."]));
    fs::write(&file, "broken").unwrap();
    assert_eq!(
        clip.run("stdin", "")["branches"],
        json!({"frames":"failed","ocr":"failed","transcript":"failed"})
    );
}

#[test]
#[ignore = "requires FFmpeg and ffprobe"]
fn wrong_ocr_pair_is_reported_before_decoding() {
    let clip = Clip::new(true, true);
    fs::write(
        clip.0.path().join("rec/inference.yml"),
        "Global:\n  model_name: PP-OCRv6_medium_rec\n",
    )
    .unwrap();
    for mode in ["stdin", "file"] {
        let doc = clip.run(mode, "");
        assert_eq!(
            doc["branches"],
            json!({"frames":"ok","ocr":"unavailable","transcript":"ok"})
        );
        assert!(
            doc["warnings"]
                .to_string()
                .contains("Configure local OCR models")
        );
    }
}

#[test]
#[ignore = "requires FFmpeg and ffprobe"]
fn a_frame_export_error_preserves_ocr_and_speech_evidence() {
    let clip = Clip::new(true, true);
    for mode in ["stdin", "file"] {
        let doc = clip.run(mode, "export");
        assert_eq!(
            doc["branches"],
            json!({"frames":"failed","ocr":"ok","transcript":"ok"}),
            "{mode} {doc}"
        );
    }
}
