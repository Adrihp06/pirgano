use crate::cli::{MIB, Options};
use crate::control::{apply_limit, check_control, timeout_remaining};
use crate::error::{Failure, Result};
use crate::input::read_all;
use crate::util::{py_len, py_strip_string};
use regex::Regex;
use serde_json::{Map, Value};
use std::ffi::{CString, OsStr};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::Duration;

const MAX_TOOL_FILE: u64 = 256 * MIB;

static PAGES_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^Pages:\s+(\d+)").expect("valid pages regex"));

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn path_string(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn random_suffix() -> String {
    let chars = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut bytes = [0u8; 10];
    let mut filled = false;
    if let Ok(mut f) = File::open("/dev/urandom")
        && f.read_exact(&mut bytes).is_ok()
    {
        filled = true;
    }
    if !filled {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id() as u128;
        let mut x = now ^ (pid << 32) ^ 0x9e3779b97f4a7c15;
        for b in bytes.iter_mut() {
            x ^= x << 7;
            x ^= x >> 9;
            *b = (x & 0xff) as u8;
        }
    }
    let mut out = String::with_capacity(8);
    for b in bytes.into_iter().take(8) {
        out.push(chars[(b as usize) % chars.len()] as char);
    }
    out
}

fn create_ocr_temp() -> Result<TempDir> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    for key in ["TMPDIR", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(key)
            && !value.is_empty()
        {
            let path = PathBuf::from(value);
            if path.is_absolute() {
                candidates.push(path);
            } else if let Ok(cwd) = std::env::current_dir() {
                candidates.push(cwd.join(path));
            } else {
                candidates.push(path);
            }
        }
    }
    candidates.push(PathBuf::from("/tmp"));
    candidates.push(PathBuf::from("/var/tmp"));
    candidates.push(PathBuf::from("/usr/tmp"));
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }
    for base in candidates {
        for _ in 0..100 {
            let name = format!("pirgano-ocr-{}", random_suffix());
            let path = base.join(name);
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(TempDir { path }),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => break,
            }
        }
    }
    Err(Failure::tool_failed_code(
        "internal_error",
        "OSError: could not create temporary directory",
    ))
}

fn internal_io(err: std::io::Error) -> Failure {
    Failure::tool_failed_code("internal_error", format!("OSError: {err}"))
}

pub fn find_tool(name: &str) -> Result<String> {
    let path_os = std::env::var_os("PATH").unwrap_or_default();
    let raw = path_os.as_os_str().as_bytes();
    let mut dirs: Vec<Vec<u8>> = Vec::new();
    for part in raw.split(|&b| b == b':') {
        if part.starts_with(b"/") {
            dirs.push(part.to_vec());
        }
    }
    if dirs.is_empty() {
        return Err(Failure::missing_tool(name));
    }
    let name_c = match CString::new(name.as_bytes()) {
        Ok(v) => v,
        Err(_) => return Err(Failure::missing_tool(name)),
    };
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for dir in dirs {
        if seen.iter().any(|d| d == &dir) {
            continue;
        }
        seen.push(dir.clone());
        let mut candidate = dir.clone();
        if !candidate.ends_with(b"/") {
            candidate.push(b'/');
        }
        candidate.extend_from_slice(name_c.as_bytes());
        let cand_c = match CString::new(candidate.clone()) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let stat_ok = unsafe { libc::stat(cand_c.as_ptr(), &mut st) } == 0;
        if !stat_ok {
            continue;
        }
        if (st.st_mode & libc::S_IFMT) == libc::S_IFDIR {
            continue;
        }
        if unsafe { libc::access(cand_c.as_ptr(), libc::X_OK) } != 0 {
            continue;
        }
        return Ok(Path::new(OsStr::from_bytes(&candidate))
            .to_string_lossy()
            .into_owned());
    }
    Err(Failure::missing_tool(name))
}

fn tool_basename(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

fn read_tail(path: &str) -> String {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(_) => return String::new(),
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(500);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    py_strip_string(&String::from_utf8_lossy(&bytes))
}

pub fn run_tool(argv: &[String], work: &str, opts: &Options) -> Result<String> {
    check_control()?;
    let name = tool_basename(&argv[0]);
    let out_path = Path::new(work).join("stdout");
    let err_path = Path::new(work).join("stderr");
    let out_file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&out_path)
        .map_err(internal_io)?;
    let err_file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&err_path)
        .map_err(internal_io)?;
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    command.current_dir(work);
    command.stdin(Stdio::null());
    command.stdout(Stdio::from(out_file));
    command.stderr(Stdio::from(err_file));
    command.env_clear();
    for key in [
        "PATH",
        "LD_LIBRARY_PATH",
        "DYLD_LIBRARY_PATH",
        "ORT_DYLIB_PATH",
        "PIRGANO_OCR_DET",
        "PIRGANO_OCR_REC",
        "FONTCONFIG_PATH",
        "FONTCONFIG_FILE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.env("HOME", work);
    command.env("TMPDIR", work);
    command.env("LC_ALL", "C.UTF-8");
    command.env("OMP_THREAD_LIMIT", "1");
    let cpu_limit = opts.timeout.saturating_add(5) as libc::rlim_t;
    let memory_limit = opts.max_memory_mib.saturating_mul(MIB) as libc::rlim_t;
    unsafe {
        command.pre_exec(move || {
            apply_limit(libc::RLIMIT_CPU, cpu_limit)?;
            apply_limit(libc::RLIMIT_AS, memory_limit)?;
            apply_limit(libc::RLIMIT_FSIZE, MAX_TOOL_FILE as libc::rlim_t)?;
            apply_limit(libc::RLIMIT_CORE, 0)?;
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .map_err(|err| Failure::tool_failed_code("internal_error", format!("OSError: {err}")))?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Failure::tool_failed_code(
                    "internal_error",
                    format!("OSError: {err}"),
                ));
            }
        }
        if let Err(failure) = check_control() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failure);
        }
        let sleep_for = match timeout_remaining() {
            Some(remaining) if remaining < Duration::from_millis(10) => remaining,
            _ => Duration::from_millis(10),
        };
        if !sleep_for.is_zero() {
            std::thread::sleep(sleep_for);
        }
    };
    let code = status.code();
    if code != Some(0) {
        let tail = read_tail(&err_path.to_string_lossy());
        if let Some(signal) = status.signal() {
            return Err(Failure::limit(format!(
                "{name} was killed by signal {signal}: {tail}"
            )));
        }
        let exit_code = code.unwrap_or(1);
        return Err(Failure::tool_failed(format!(
            "{name} exited {exit_code}: {tail}"
        )));
    }
    let limit = opts.max_chars.saturating_mul(4).saturating_add(65536) as u64;
    let mut file = File::open(&out_path).map_err(internal_io)?;
    let mut bytes = Vec::new();
    let mut limited = (&mut file).take(limit);
    limited.read_to_end(&mut bytes).map_err(internal_io)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn recognise(worker: &str, image: &str, work: &str, opts: &Options) -> Result<String> {
    let argv = vec![worker.to_string(), "--text".to_string(), image.to_string()];
    let output = run_tool(&argv, work, opts)?;
    Ok(py_strip_string(&output))
}

fn valid_lang(lang: &str) -> bool {
    if lang.is_empty() {
        return false;
    }
    for part in lang.split('+') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return false;
        }
    }
    true
}

fn detect_ocr_kind(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"%PDF-") {
        return Some("pdf");
    }
    if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some("png");
    }
    if data.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("jpg");
    }
    if data.starts_with(b"II*\0") || data.starts_with(b"MM\0*") {
        return Some("tif");
    }
    if data.len() >= 6
        && data.starts_with(b"GIF8")
        && (data[4] == b'7' || data[4] == b'9')
        && data[5] == b'a'
    {
        return Some("gif");
    }
    if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        return Some("webp");
    }
    if data.starts_with(b"BM") {
        return Some("bmp");
    }
    if data.len() >= 3
        && data[0] == b'P'
        && (b'1'..=b'6').contains(&data[1])
        && matches!(data[2], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
    {
        return Some("pnm");
    }
    None
}

pub fn command_ocr(file: &str, opts: &Options) -> Result<(String, Value, Vec<String>, bool)> {
    if !valid_lang(&opts.lang) {
        return Err(Failure::usage("--lang must look like eng or eng+spa"));
    }
    let data = read_all(file, opts)?;
    let kind = match detect_ocr_kind(&data) {
        Some(k) => k,
        None => {
            return Err(Failure::new(
                "unsupported_format",
                "OCR accepts PDF, PNG, JPEG, TIFF, GIF, WebP, BMP or PNM",
            ));
        }
    };
    let worker = find_tool("pirgano-ocr")?;
    let mut warnings: Vec<String> = Vec::new();
    let mut pages: Vec<Value> = Vec::new();
    let mut truncated = false;
    let mut used: u64 = 0;
    let temp = create_ocr_temp()?;
    let work = temp.path_string();
    let source_path = Path::new(&work).join(format!("input.{kind}"));
    let source = source_path.to_string_lossy().into_owned();
    fs::write(&source_path, &data).map_err(internal_io)?;
    if kind != "pdf" {
        if matches!(kind, "tif" | "gif" | "webp") {
            warnings.push("only the first frame of a multi-frame image is read".to_string());
        }
        let text = recognise(&worker, &source, &work, opts)?;
        let mut page = Map::new();
        page.insert("page".into(), Value::from(1));
        page.insert("text".into(), Value::String(text));
        pages.push(Value::Object(page));
    } else {
        let pdfinfo = find_tool("pdfinfo")?;
        let pdftoppm = find_tool("pdftoppm")?;
        let info_out = run_tool(&[pdfinfo, source.clone()], &work, opts)?;
        let mut last_count: Option<u64> = None;
        for cap in PAGES_RE.captures_iter(&info_out) {
            if let Some(m) = cap.get(1)
                && let Ok(value) = m.as_str().parse::<u64>()
            {
                last_count = Some(value);
            }
        }
        let total = match last_count {
            Some(v) => v,
            None => {
                return Err(Failure::tool_failed("pdfinfo did not report a page count"));
            }
        };
        if opts.first_page > total {
            return Err(Failure::usage(format!(
                "--first-page is past the last page ({total})"
            )));
        }
        let last = total.min(opts.first_page.saturating_add(opts.max_pages - 1));
        let base = Path::new(&work).join("page");
        let base_str = base.to_string_lossy().into_owned();
        let mut number = opts.first_page;
        while number <= last {
            if used >= opts.max_chars as u64 {
                truncated = true;
                break;
            }
            let argv = vec![
                pdftoppm.clone(),
                "-f".to_string(),
                number.to_string(),
                "-l".to_string(),
                number.to_string(),
                "-r".to_string(),
                opts.dpi.to_string(),
                "-gray".to_string(),
                "-png".to_string(),
                "-singlefile".to_string(),
                source.clone(),
                base_str.clone(),
            ];
            run_tool(&argv, &work, opts)?;
            let image_path = format!("{base_str}.png");
            let text = recognise(&worker, &image_path, &work, opts)?;
            used += py_len(&text) as u64;
            let mut page = Map::new();
            page.insert("page".into(), Value::from(number));
            page.insert("text".into(), Value::String(text));
            pages.push(Value::Object(page));
            fs::remove_file(&image_path).map_err(internal_io)?;
            number += 1;
        }
        if last < total {
            truncated = true;
            warnings.push(format!("read up to page {last} of {total}"));
        }
    }
    let mut result = Map::new();
    result.insert("language".into(), Value::String(opts.lang.clone()));
    result.insert("pages".into(), Value::Array(pages));
    Ok((kind.to_string(), Value::Object(result), warnings, truncated))
}

fn env_models_ready(key: &str) -> bool {
    let value = match std::env::var_os(key) {
        Some(v) => v,
        None => return false,
    };
    let bytes = value.as_os_str().as_bytes();
    if !bytes.starts_with(b"/") {
        return false;
    }
    let base = PathBuf::from(&value);
    for name in ["inference.yml", "inference.onnx"] {
        match fs::metadata(base.join(name)) {
            Ok(meta) if meta.is_file() => {}
            _ => return false,
        }
    }
    true
}

pub fn command_doctor() -> Result<(String, Value, Vec<String>, bool)> {
    let mut tools = Map::new();
    let mut found_worker = false;
    let mut pdfinfo_found = false;
    let mut pdftoppm_found = false;
    for name in ["pirgano-ocr", "pdfinfo", "pdftoppm"] {
        match find_tool(name) {
            Ok(path) => {
                if name == "pirgano-ocr" {
                    found_worker = true;
                } else if name == "pdfinfo" {
                    pdfinfo_found = true;
                } else {
                    pdftoppm_found = true;
                }
                tools.insert(name.to_string(), Value::String(path));
            }
            Err(_) => {
                tools.insert(name.to_string(), Value::Null);
            }
        }
    }
    let ready =
        found_worker && env_models_ready("PIRGANO_OCR_DET") && env_models_ready("PIRGANO_OCR_REC");
    let mut data = Map::new();
    data.insert("tools".into(), Value::Object(tools));
    data.insert("ocr_images".into(), Value::Bool(ready));
    data.insert(
        "ocr_pdf".into(),
        Value::Bool(ready && pdfinfo_found && pdftoppm_found),
    );
    Ok(("doctor".to_string(), Value::Object(data), Vec::new(), false))
}
