mod common;

use common::*;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn env_path(bin: &Path) -> String {
    format!("{}:/usr/bin:/bin", bin.to_str().unwrap())
}

fn env_doctor<'a>(
    path: &'a str,
    det: Option<&'a str>,
    rec: Option<&'a str>,
) -> Vec<(&'a str, &'a str)> {
    let mut vars = vec![("PATH", path)];
    if let Some(v) = det {
        vars.push(("PIRGANO_OCR_DET", v));
    }
    if let Some(v) = rec {
        vars.push(("PIRGANO_OCR_REC", v));
    }
    vars
}

#[test]
fn ocr_private_copy_environment_and_stdin() {
    let td = TestDir::new("ocr-env");
    let bin = td.path.join("bin");
    td.tool(
        "bin/pirgano-ocr",
        r#"printf 'ARGS:%s\n' "$*"
printf 'CWD:%s\n' "$(pwd)"
printf 'ENV:HOME=%s|TMPDIR=%s|LC=%s|OMP=%s|SECRET=%s|DET=%s|REC=%s|ORT=%s\n' "$HOME" "$TMPDIR" "$LC_ALL" "$OMP_THREAD_LIMIT" "$SECRET" "$PIRGANO_OCR_DET" "$PIRGANO_OCR_REC" "$ORT_DYLIB_PATH"
printf 'STDIN:'
cat
"#,
    );
    let image = td.write("-rf.png", b"\x89PNG\r\n\x1a\nxx");
    let work = td.path.join("work");
    fs::create_dir_all(&work).unwrap();
    let path_env = env_path(&bin);
    let work_s = work.to_str().unwrap();
    let env = [
        ("PATH", path_env.as_str()),
        ("TMPDIR", work_s),
        ("SECRET", "hidden"),
        ("PIRGANO_OCR_DET", "/det"),
        ("PIRGANO_OCR_REC", "/rec"),
        ("ORT_DYLIB_PATH", "/ort"),
    ];
    let result = ok(&["ocr", "--", "-rf.png"], &td.path, Some(&env));
    let text = result["data"]["pages"][0]["text"].as_str().unwrap();
    assert_eq!(result["format"], "png");
    assert!(text.starts_with("ARGS:--text /"), "{text}");
    assert!(text.contains("/pirgano-ocr-"), "{text}");
    let args_line = text.lines().next().unwrap();
    let image_path = args_line.strip_prefix("ARGS:--text ").unwrap();
    assert!(!image_path.contains("-rf.png"));
    let lines: Vec<&str> = text.lines().collect();
    let cwd = lines[1].strip_prefix("CWD:").unwrap();
    assert_eq!(image_path.strip_prefix(cwd), Some("/input.png"));
    assert!(text.contains(&format!("HOME={cwd}|TMPDIR={cwd}|LC=C.UTF-8|OMP=1")));
    assert!(text.contains("|SECRET=|DET=/det|REC=/rec|ORT=/ort"));
    assert!(text.ends_with("|ORT=/ort\nSTDIN:"), "{text}");
    assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
    let _ = image;
}

#[test]
fn ocr_formats_multiframe_warning_and_validation() {
    let td = TestDir::new("ocr-formats");
    let bin = td.path.join("bin");
    td.tool("bin/pirgano-ocr", "echo hola\n");
    let path_env = env_path(&bin);
    let env = [("PATH", path_env.as_str())];
    let cases: Vec<(&str, &[u8], &str, bool)> = vec![
        ("png", b"\x89PNG\r\n\x1a\nxx", "png", false),
        ("jpg", b"\xff\xd8\xffxx", "jpg", false),
        ("tif", b"II*\0xx", "tif", true),
        ("tif2", b"MM\0*xx", "tif", true),
        ("gif", b"GIF89axx", "gif", true),
        ("gif7", b"GIF87axx", "gif", true),
        ("webp", b"RIFF\x01\x02\x03\nWEBPxx", "webp", true),
        ("bmp", b"BMxx", "bmp", false),
        ("pnm", b"P1 \n", "pnm", false),
        ("pnm6", b"P6\t", "pnm", false),
    ];
    for (name, data, format, warns) in cases {
        let path = td.write(&format!("img.{name}"), data);
        let result = ok(&["ocr", s(&path)], &td.path, Some(&env));
        assert_eq!(result["format"], format, "{name}");
        assert_eq!(
            result["data"]["pages"],
            serde_json::json!([{"page": 1, "text": "hola"}])
        );
        let warnings = result["warnings"].as_array().unwrap();
        if warns {
            assert_eq!(warnings.len(), 1, "{name}");
            assert!(warnings[0].as_str().unwrap().contains("multi-frame"));
        } else {
            assert!(warnings.is_empty(), "{name}");
        }
    }
    let unknown = td.write("unknown.bin", "hello");
    assert_eq!(
        fail(&["ocr", s(&unknown)], 1, &td.path, Some(&env))["error"]["code"],
        "unsupported_format"
    );
    let trap = td.write("trap.png", format!("{}\n", s(&td.path.join("img.png"))));
    assert_eq!(
        fail(&["ocr", s(&trap)], 1, &td.path, Some(&env))["error"]["code"],
        "unsupported_format"
    );
    let missing = td.path.join("missing");
    assert_eq!(
        fail(
            &["ocr", s(&missing), "--lang", "../eng"],
            2,
            &td.path,
            Some(&env)
        )["error"]["code"],
        "usage"
    );
    let png = td.path.join("img.png");
    let spanish = ok(&["ocr", s(&png), "--lang", "spa"], &td.path, Some(&env));
    assert_eq!(spanish["data"]["language"], "spa");
    let _ = &png;
}

fn s(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn ocr_missing_tools_and_doctor_model_metadata() {
    let td = TestDir::new("ocr-tools");
    let bin = td.path.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let png = td.write("a.png", b"\x89PNG\r\n\x1a\nxx");
    let bin_s = bin.to_str().unwrap();
    let env = [("PATH", bin_s)];
    assert_eq!(
        fail(&["ocr", s(&png)], 3, &td.path, Some(&env))["error"]["code"],
        "missing_tool"
    );
    let doctor = ok(&["doctor"], &td.path, Some(&env));
    assert_eq!(
        doctor["data"]["tools"],
        serde_json::json!({
            "pirgano-ocr": null,
            "pdfinfo": null,
            "pdftoppm": null
        })
    );
    assert_eq!(doctor["data"]["ocr_images"], false);
    assert_eq!(doctor["data"]["ocr_pdf"], false);

    for name in ["pirgano-ocr", "pdfinfo", "pdftoppm"] {
        td.tool(&format!("bin/{name}"), "exit 0\n");
    }
    let doctor = ok(&["doctor"], &td.path, Some(&env));
    assert_eq!(
        doctor["data"]["tools"]["pirgano-ocr"],
        bin.join("pirgano-ocr").to_str().unwrap()
    );
    assert_eq!(doctor["data"]["ocr_images"], false);
    let relative_env = [("PATH", "bin")];
    let relative_doctor = ok(&["doctor"], &td.path, Some(&relative_env));
    assert_eq!(relative_doctor["data"]["tools"]["pirgano-ocr"], Value::Null);
    assert_eq!(
        fail(&["ocr", s(&png)], 3, &td.path, Some(&relative_env))["error"]["code"],
        "missing_tool"
    );

    let det = td.path.join("models/det");
    let rec = td.path.join("models/rec");
    for dir in [&det, &rec] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("inference.yml"), "x").unwrap();
        fs::write(dir.join("inference.onnx"), "x").unwrap();
    }
    let det_s = det.to_str().unwrap();
    let rec_s = rec.to_str().unwrap();
    let vars = env_doctor(bin_s, Some(det_s), Some(rec_s));
    let doctor = ok(&["doctor"], &td.path, Some(&vars));
    assert_eq!(doctor["data"]["ocr_images"], true);
    assert_eq!(doctor["data"]["ocr_pdf"], true);

    let rel_vars = env_doctor(bin_s, Some("models/det"), Some(rec_s));
    let doctor = ok(&["doctor"], &td.path, Some(&rel_vars));
    assert_eq!(doctor["data"]["ocr_images"], false);
    assert_eq!(doctor["data"]["ocr_pdf"], false);

    fs::remove_file(rec.join("inference.onnx")).unwrap();
    let doctor = ok(&["doctor"], &td.path, Some(&vars));
    assert_eq!(doctor["data"]["ocr_images"], false);
    assert_eq!(doctor["data"]["ocr_pdf"], false);
    fs::write(rec.join("inference.onnx"), "x").unwrap();

    fs::remove_file(bin.join("pdftoppm")).unwrap();
    let doctor = ok(&["doctor"], &td.path, Some(&vars));
    assert_eq!(doctor["data"]["ocr_images"], true);
    assert_eq!(doctor["data"]["ocr_pdf"], false);
}

#[test]
fn ocr_tool_failure_signal_output_limit_and_timeout() {
    let td = TestDir::new("ocr-worker");
    let bin = td.path.join("bin");
    let png = td.write("a.png", b"\x89PNG\r\n\x1a\nxx");
    let path_env = env_path(&bin);
    let env = [("PATH", path_env.as_str())];

    td.tool("bin/pirgano-ocr", "echo broken >&2; exit 7\n");
    let failed = fail(&["ocr", s(&png)], 5, &td.path, Some(&env));
    assert_eq!(failed["error"]["code"], "tool_failed");
    assert!(
        failed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("broken")
    );

    td.tool("bin/pirgano-ocr", "kill -9 $$\n");
    assert_eq!(
        fail(&["ocr", s(&png)], 4, &td.path, Some(&env))["error"]["code"],
        "limit_exceeded"
    );

    td.tool("bin/pirgano-ocr", "yes | head -c 10000000\n");
    let huge = ok(
        &["ocr", s(&png), "--max-chars", "1000"],
        &td.path,
        Some(&env),
    );
    assert_eq!(huge["truncated"], true);
    assert!(
        huge["data"]["pages"][0]["text"]
            .as_str()
            .unwrap()
            .chars()
            .count()
            <= 1000
    );

    let marker = td.path.join("pid");
    let marker_s = marker.to_str().unwrap();
    td.tool(
        "bin/pirgano-ocr",
        &format!("echo $$ > '{marker_s}'\nexec sleep 30\n"),
    );
    let started = Instant::now();
    let timeout = fail(&["ocr", s(&png), "--timeout", "1"], 4, &td.path, Some(&env));
    assert_eq!(timeout["error"]["code"], "limit_exceeded");
    assert!(started.elapsed() < Duration::from_secs(10));
    let pid = fs::read_to_string(&marker).unwrap().trim().to_string();
    assert!(!Path::new(&format!("/proc/{pid}")).exists());

    // Query the actual child limit in KiB without allocating hundreds of MiB.
    td.tool("bin/pirgano-ocr", "ulimit -S -v\n");
    for limit in [64, 128] {
        let response = ok(
            &["ocr", s(&png), "--max-memory-mib", &limit.to_string()],
            &td.path,
            Some(&env),
        );
        assert_eq!(
            response["data"]["pages"][0]["text"],
            (limit * 1024).to_string()
        );
    }
}

fn write_pdf_tools(td: &TestDir, marker: &Path) {
    td.tool(
        "bin/pdfinfo",
        "printf '%s\\n' 'Pages: 999'\nprintf 'Title: Pages: 888\\n'\nprintf 'Pages:\\n  3\\n'\n",
    );
    let marker_s = marker.to_str().unwrap();
    td.tool(
        "bin/pdftoppm",
        &format!(
            "for last; do :; done\nprintf '%s\\n' \"$*\" >> '{marker_s}'\nprintf '\\211PNG\\r\\n\\032\\n' > \"$last.png\"\nexit 0\n"
        ),
    );
    td.tool("bin/pirgano-ocr", "echo ok\n");
}

#[test]
fn ocr_pdf_pages_poppler_args_limits_and_failures() {
    let td = TestDir::new("ocr-pdf");
    let bin = td.path.join("bin");
    let marker = td.path.join("pdftoppm.args");
    let pdf = td.write("scan.pdf", b"%PDF-1.4\nnothing");
    write_pdf_tools(&td, &marker);
    let path_env = env_path(&bin);
    let env = [("PATH", path_env.as_str())];

    let result = ok(&["ocr", s(&pdf), "--max-pages", "2"], &td.path, Some(&env));
    assert_eq!(result["format"], "pdf");
    assert_eq!(
        result["data"]["pages"],
        serde_json::json!([{"page": 1, "text": "ok"}, {"page": 2, "text": "ok"}])
    );
    assert_eq!(result["truncated"], true);
    assert_eq!(
        result["warnings"],
        serde_json::json!(["read up to page 2 of 3"])
    );
    let lines: Vec<String> = fs::read_to_string(&marker)
        .unwrap()
        .lines()
        .map(|l| l.to_string())
        .collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("-f 1 -l 1 -r 200 -gray -png -singlefile "));

    fs::remove_file(&marker).unwrap();
    let result = ok(
        &["ocr", s(&pdf), "--first-page", "3", "--dpi", "150"],
        &td.path,
        Some(&env),
    );
    assert_eq!(
        result["data"]["pages"],
        serde_json::json!([{"page": 3, "text": "ok"}])
    );
    assert_eq!(result["truncated"], false);
    assert_eq!(result["warnings"], serde_json::json!([]));
    let first = fs::read_to_string(&marker)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_string();
    assert!(first.starts_with("-f 3 -l 3 -r 150 -gray -png -singlefile "));

    assert_eq!(
        fail(
            &["ocr", s(&pdf), "--first-page", "4"],
            2,
            &td.path,
            Some(&env)
        )["error"]["code"],
        "usage"
    );

    let result = ok(&["ocr", s(&pdf), "--max-chars", "1"], &td.path, Some(&env));
    assert_eq!(result["truncated"], true);
    assert_eq!(result["data"]["pages"], serde_json::json!([]));
    assert_eq!(result["warnings"], serde_json::json!([]));

    fs::remove_file(bin.join("pdfinfo")).unwrap();
    assert_eq!(
        fail(&["ocr", s(&pdf)], 3, &td.path, Some(&env))["error"]["code"],
        "missing_tool"
    );
    td.tool("bin/pdfinfo", "echo 'Title: none'\n");
    let no_pages = fail(&["ocr", s(&pdf)], 5, &td.path, Some(&env));
    assert_eq!(no_pages["error"]["code"], "tool_failed");
    assert!(
        no_pages["error"]["message"]
            .as_str()
            .unwrap()
            .contains("page count")
    );
    write_pdf_tools(&td, &marker);
    td.tool("bin/pdftoppm", "echo renderfail >&2\nexit 9\n");
    let failed = fail(&["ocr", s(&pdf)], 5, &td.path, Some(&env));
    assert_eq!(failed["error"]["code"], "tool_failed");
    assert!(
        failed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("renderfail")
    );
}

#[test]
fn ocr_sigterm_interrupts_and_kills_worker() {
    let td = TestDir::new("ocr-signal");
    let bin = td.path.join("bin");
    let marker = td.path.join("pid");
    let marker_s = marker.to_str().unwrap();
    td.tool(
        "bin/pirgano-ocr",
        &format!("echo $$ > '{marker_s}'\nexec sleep 30\n"),
    );
    let png = td.write("a.png", b"\x89PNG\r\n\x1a\nxx");
    let path_env = env_path(&bin);
    let child = Command::new(env!("CARGO_BIN_EXE_pirgano-documents"))
        .arg("ocr")
        .arg(&png)
        .current_dir(&td.path)
        .env_clear()
        .env("PATH", &path_env)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !marker.exists() {
        assert!(started.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
    }
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stderr.is_empty());
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["ok"], false);
    assert_eq!(body["error"]["code"], "interrupted");
    assert_eq!(body["error"]["message"], "terminated");
    let pid = fs::read_to_string(&marker).unwrap().trim().to_string();
    for _ in 0..100 {
        if !PathBuf::from(format!("/proc/{pid}")).exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("worker remained alive");
}
