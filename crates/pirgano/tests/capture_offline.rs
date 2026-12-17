//! End-to-end checks of the interactive capture receiver without a browser,
//! live sites, models or any network access beyond loopback.
//!
//! `pirgano extract --media-source browser` binds an authenticated loopback
//! listener and starts the desktop opener (`xdg-open`) with a private link. The
//! opener on PATH here is a shell wrapper that runs this very test executable
//! as a synthetic browser (`capture_emulator_entry`). It reads the link from
//! its stdin, speaks the real HTTP protocol (`/`, `/chunk/N`, `/finish`,
//! `/cancel`) and records only a verdict in a result file. The link, which
//! carries the session token, is never printed, stored or sent anywhere.
//!
//! TikTok and YouTube posts reach the CLI as `--resolve` handoffs on stdin
//! (`pirgano.media.v1`/`v2`). That path needs no page fetch. A YouTube URL does:
//! the browser route requires a verified playable page, and the page transport
//! only talks to the real site. See `a_youtube_url_needs_a_live_page_and_never_opens_the_browser`.
//! `PIRGANO_CACHE_DIR` points at a regular file, so any accidental fetch fails
//! before it can open a socket, with or without a network namespace.
//!
//! Every process is bounded and the emulator carries its own watchdog.
#![cfg(all(target_os = "linux", feature = "social-extract"))]

mod common;
use common::{BIN, TempDir, isolated_env};
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const TT_URL: &str = "https://www.tiktok.com/@demo/video/1234";
const YT_ID: &str = "0123456789A";
const YT_WATCH_URL: &str = "https://www.youtube.com/watch?v=0123456789A";
/// Generous for a loaded CI box. A healthy run takes a few seconds.
const CLI_LIMIT: Duration = Duration::from_secs(90);

// ---------------------------------------------------------------------------
// Synthetic browser
// ---------------------------------------------------------------------------

struct Reply {
    status: u16,
    headers: String,
    body: Vec<u8>,
}

struct Auth {
    host: String,
    origin: String,
    token: String,
}

impl Auth {
    fn parse(link: &str) -> Result<Self, String> {
        let rest = link
            .trim()
            .strip_prefix("http://127.0.0.1:")
            .ok_or("link is not a loopback URL")?;
        let (port, token) = rest
            .split_once("/#")
            .ok_or("link has no session fragment")?;
        if port.parse::<u16>().is_err() || token.len() != 64 {
            return Err("unexpected link shape".into());
        }
        let host = format!("127.0.0.1:{port}");
        Ok(Self {
            origin: format!("http://{host}"),
            host,
            token: token.to_owned(),
        })
    }
}

fn exchange(a: &Auth, method: &str, path: &str, body: &[u8]) -> Result<Reply, String> {
    exchange_with(a, method, path, body, &a.host, &a.origin, &a.token)
}

fn exchange_with(
    a: &Auth,
    method: &str,
    path: &str,
    body: &[u8],
    host: &str,
    origin: &str,
    token: &str,
) -> Result<Reply, String> {
    let mut stream = TcpStream::connect(&a.host).map_err(|e| format!("connect: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(6)))
        .and_then(|_| stream.set_write_timeout(Some(Duration::from_secs(6))))
        .map_err(|e| e.to_string())?;
    // One write: the receiver may answer early without draining a split body.
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nX-Session: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    request.extend_from_slice(body);
    stream
        .write_all(&request)
        .map_err(|e| format!("write {path}: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read {path}: {e}"))?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| format!("{path}: truncated response"))?;
    let headers = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status = headers
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("{path}: bad status line"))?;
    Ok(Reply {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    })
}

fn expect(what: &str, got: u16, want: u16) -> Result<(), String> {
    if got == want {
        Ok(())
    } else {
        Err(format!("{what}: expected {want}, got {got}"))
    }
}

fn check(condition: bool, what: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(what.to_owned())
    }
}

/// Cheap, real protocol exchange. `scenario`:
/// `complete`, `cancel_early`, `cancel_after_chunk` or `foreign_first_chunk`.
fn browse(link: &str, scenario: &str, platform: &str, clip: &[u8]) -> Result<(), String> {
    let a = Auth::parse(link)?;
    let youtube = platform == "youtube";

    // The page: platform specific, no leftover placeholders, no token.
    let page = exchange(&a, "GET", "/", b"")?;
    expect("GET /", page.status, 200)?;
    let html = String::from_utf8_lossy(&page.body);
    let headers = page.headers.to_ascii_lowercase();
    check(!html.contains(&a.token), "token leaked into the page")?;
    check(
        !page.headers.contains(&a.token),
        "token leaked into headers",
    )?;
    for placeholder in ["__POST__", "__AUDIO__", "__VISUAL__", "__YOUTUBE__"] {
        check(!html.contains(placeholder), "template placeholder left")?;
    }
    check(html.contains("audio = true"), "audio capture not requested")?;
    for header in [
        "cache-control: no-store",
        "referrer-policy: no-referrer",
        "x-content-type-options: nosniff",
        "frame-ancestors 'none'",
        "connect-src 'self'",
    ] {
        check(headers.contains(header), "missing security header")?;
    }
    if youtube {
        check(
            html.contains("const youtube = true"),
            "not the YouTube page",
        )?;
        check(
            html.contains(&format!("watch?v={YT_ID}")),
            "missing YouTube identity",
        )?;
        check(
            headers.contains("frame-src 'none'"),
            "YouTube page may frame",
        )?;
    } else {
        check(
            html.contains("const youtube = false"),
            "not the TikTok page",
        )?;
        check(html.contains("player/v1/1234"), "missing TikTok identity")?;
        check(
            headers.contains("frame-src https://www.tiktok.com"),
            "TikTok frame origin",
        )?;
    }

    // Foreign callers are rejected without touching the session.
    let wrong_token = "0".repeat(64);
    expect(
        "bad token",
        exchange_with(&a, "POST", "/cancel", b"", &a.host, &a.origin, &wrong_token)?.status,
        403,
    )?;
    expect(
        "bad origin",
        exchange_with(
            &a,
            "POST",
            "/cancel",
            b"",
            &a.host,
            "https://example.org",
            &a.token,
        )?
        .status,
        403,
    )?;
    expect(
        "bad host",
        exchange_with(
            &a,
            "POST",
            "/cancel",
            b"",
            "evil.local",
            &a.origin,
            &a.token,
        )?
        .status,
        403,
    )?;
    expect(
        "GET on a chunk",
        exchange(&a, "GET", "/chunk/0", b"")?.status,
        403,
    )?;
    // Neither an early finish nor an out-of-order or non-media chunk ends it.
    expect(
        "finish without media",
        exchange(&a, "POST", "/finish", b"")?.status,
        400,
    )?;
    // Small on purpose: the receiver answers before reading a rejected body.
    expect(
        "future chunk",
        exchange(&a, "POST", "/chunk/1", b"bad")?.status,
        400,
    )?;

    match scenario {
        "cancel_early" => expect("cancel", exchange(&a, "POST", "/cancel", b"")?.status, 204),
        "foreign_first_chunk" => expect(
            "foreign first chunk",
            exchange(&a, "POST", "/chunk/0", b"GIF89a not a WebM stream")?.status,
            400,
        ),
        "cancel_after_chunk" => {
            expect(
                "first chunk",
                exchange(&a, "POST", "/chunk/0", &clip[..500])?.status,
                204,
            )?;
            expect("cancel", exchange(&a, "POST", "/cancel", b"")?.status, 204)
        }
        "complete" => {
            let mut parts = vec![&clip[..500]];
            parts.extend(clip[500..].chunks(16 * 1024));
            for (n, part) in parts.iter().enumerate() {
                let status = exchange(&a, "POST", &format!("/chunk/{n}"), part)?.status;
                // 205: the receiver already has every sample it will use.
                if status == 205 {
                    return Ok(());
                }
                expect(&format!("chunk {n}"), status, 204)?;
                if n == 0 {
                    expect(
                        "replayed chunk",
                        exchange(&a, "POST", "/chunk/0", part)?.status,
                        400,
                    )?;
                }
            }
            expect("finish", exchange(&a, "POST", "/finish", b"")?.status, 204)
        }
        other => Err(format!("unknown scenario {other}")),
    }
}

/// Entry point used when the opener wrapper re-executes this test binary.
/// In the ordinary test run, check that it only accepts loopback sessions.
#[test]
#[ignore = "synthetic browser, started by the xdg-open wrapper"]
fn capture_emulator_entry() {
    let Ok(scenario) = std::env::var("PIRGANO_CAPTURE_SCENARIO") else {
        assert!(Auth::parse("http://127.0.0.1:42/#short").is_err());
        assert!(Auth::parse(&format!("http://example.org:42/#{}", "a".repeat(64))).is_err());
        assert!(Auth::parse(&format!("http://127.0.0.1:42/#{}", "b".repeat(64))).is_ok());
        return;
    };
    let result = PathBuf::from(std::env::var_os("PIRGANO_CAPTURE_RESULT").expect("result path"));
    // A stuck CLI must not leave this process behind.
    let watchdog = result.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(60));
        let _ = fs::write(&watchdog, "fault: emulator watchdog");
        std::process::exit(3);
    });
    let platform = std::env::var("PIRGANO_CAPTURE_PLATFORM").expect("platform");
    let clip =
        fs::read(std::env::var_os("PIRGANO_CAPTURE_CLIP").expect("clip path")).expect("clip");
    let mut link = String::new();
    let outcome = std::io::stdin()
        .take(512)
        .read_to_string(&mut link)
        .map_err(|e| e.to_string())
        .and_then(|_| browse(&link, &scenario, &platform, &clip));
    if outcome.is_err()
        && let Ok(auth) = Auth::parse(&link)
    {
        // Fail fast: end the session instead of leaving the CLI waiting.
        let _ = exchange(&auth, "POST", "/cancel", b"");
    }
    let mut verdict = match outcome {
        Ok(()) => "ok".to_owned(),
        Err(fault) => format!("fault: {fault}"),
    };
    if let Ok(auth) = Auth::parse(&link) {
        verdict = verdict.replace(&auth.token, "<token>");
    }
    let staging = result.with_extension("tmp");
    fs::write(&staging, verdict).expect("write verdict");
    fs::rename(staging, result).expect("publish verdict");
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

struct Run {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Run {
    fn doc(&self) -> Value {
        serde_json::from_slice(&self.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}), exit {:?}, {} stderr bytes",
                self.code,
                self.stderr.len()
            )
        })
    }
}

/// Run with a hard limit, feeding `input` to stdin. Never waits on a stuck child.
fn run_bounded(cmd: &mut Command, input: &[u8], limit: Duration) -> Run {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pirgano");
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    let writer = thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let out = thread::spawn(move || {
        let mut v = vec![];
        let _ = out.read_to_end(&mut v);
        v
    });
    let err = thread::spawn(move || {
        let mut v = vec![];
        let _ = err.read_to_end(&mut v);
        v
    });
    let deadline = Instant::now() + limit;
    let code = loop {
        match child.try_wait().expect("poll pirgano") {
            Some(status) => break status.code(),
            None if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("pirgano exceeded {limit:?} and was killed");
            }
            None => thread::sleep(Duration::from_millis(20)),
        }
    };
    let _ = writer.join();
    Run {
        code,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    }
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

struct Sandbox(TempDir);

impl Sandbox {
    fn new() -> Self {
        let home = TempDir::new("capture-offline");
        let root = home.path();
        for folder in ["bin", "models", "work"] {
            fs::create_dir(root.join(folder)).unwrap();
        }
        let path = std::env::var_os("PATH").expect("PATH");
        for tool in ["ffmpeg", "ffprobe"] {
            let exe = std::env::split_paths(&path)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(tool))
                .find(|f| f.is_file())
                .expect("install FFmpeg including ffprobe for capture tests");
            symlink(exe, root.join("bin").join(tool)).unwrap();
        }
        let mut generate = Command::new(root.join("bin/ffmpeg"));
        isolated_env(&mut generate, root);
        let made = run_bounded(
            generate.current_dir(root).args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x96:rate=8:duration=3",
                "-f",
                "lavfi",
                "-i",
                "sine=duration=3",
                "-c:v",
                "libvpx",
                "-threads",
                "1",
                "-c:a",
                "libopus",
                "-f",
                "webm",
                "sample.webm",
            ]),
            b"",
            Duration::from_secs(60),
        );
        assert_eq!(made.code, Some(0), "FFmpeg needs libvpx and libopus");
        // The adapter only checks that the speech files exist and are not empty.
        for file in ["es.tzf", "silero_vad.onnx"] {
            fs::write(root.join("models").join(file), "fixture").unwrap();
        }
        // Checks the decoded tab audio is a non-empty WAV and answers with one cue.
        Self::script(
            root,
            "tinyasr-srt",
            "test -s \"$2\" && test \"$3\" = es || exit 1\n\
             printf '1\\n00:00:00,000 --> 00:00:00,300\\nPrueba de voz\\n'\n",
        );
        // A regular file as cache directory: any accidental page fetch fails
        // before a socket opens, with or without a network namespace.
        fs::write(root.join("not-a-cache"), "").unwrap();
        Self(home)
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    fn script(root: &Path, name: &str, body: &str) {
        let path = root.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// The desktop opener: re-runs this test executable as the synthetic browser.
    fn opener(&self, scenario: &str, platform: &str) {
        let root = self.root();
        let exe = std::env::current_exe().expect("test executable");
        Self::script(
            root,
            "xdg-open",
            &format!(
                "printf '%s' \"$1\" | PIRGANO_CAPTURE_SCENARIO={} PIRGANO_CAPTURE_PLATFORM={} \
                 PIRGANO_CAPTURE_CLIP={} PIRGANO_CAPTURE_RESULT={} {} \
                 --ignored --exact capture_emulator_entry --test-threads=1 --quiet\n",
                quote(scenario),
                quote(platform),
                quote(root.join("sample.webm").to_str().unwrap()),
                quote(root.join("verdict").to_str().unwrap()),
                quote(exe.to_str().unwrap()),
            ),
        );
    }

    fn verdict(&self) -> Option<String> {
        let path = self.root().join("verdict");
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Ok(text) = fs::read_to_string(&path) {
                return Some(text);
            }
            thread::sleep(Duration::from_millis(25));
        }
        None
    }

    fn extract(&self, source: &str, input: &[u8]) -> Run {
        let root = self.root();
        let mut cli = Command::new(BIN);
        isolated_env(&mut cli, root);
        cli.current_dir(root)
            .env("TMPDIR", root.join("work"))
            .env("PATH", root.join("bin"))
            .env("PIRGANO_TINYASR_DIR", root.join("models"))
            .env("PIRGANO_CACHE_DIR", root.join("not-a-cache"))
            .args(["extract", source, "--media-source", "browser"])
            .args([
                "--frames",
                "frames",
                "--transcribe",
                "--speech-language",
                "es",
            ]);
        run_bounded(&mut cli, input, CLI_LIMIT)
    }

    fn invoke(&self, platform: &str, scenario: &str) -> (Run, Option<String>) {
        self.opener(scenario, platform);
        let (_, handoff) = handoff(platform);
        let run = self.extract("-", handoff.to_string().as_bytes());
        // A prompt is shown only after the analysis returned. Collect the verdict last.
        let verdict = self.verdict();
        (run, verdict)
    }

    fn work_is_clean(&self) {
        assert_eq!(
            fs::read_dir(self.root().join("work")).unwrap().count(),
            0,
            "temporary capture files were left behind"
        );
    }

    fn no_session_secrets(&self, run: &Run) {
        for stream in [&run.stdout, &run.stderr] {
            let text = String::from_utf8_lossy(stream);
            assert!(!text.contains("127.0.0.1"), "loopback link leaked");
            assert!(!text.contains("X-Session"));
        }
    }
}

fn post(platform: &str) -> (&'static str, Value) {
    let (source, id, author) = if platform == "youtube" {
        (YT_WATCH_URL, YT_ID, "Creator")
    } else {
        (TT_URL, "1234", "@demo")
    };
    (
        source,
        json!({
            "source": source,
            "platform": platform,
            "post_id": id,
            "author": author,
            "title": "Testing",
            "description": "caption",
            "language": null,
            "published_at": null,
            "metrics": {},
            "stickers": [],
            "hashtags": [],
            "mentions": [],
            "tracks": [],
            "comments": [],
            "warnings": [],
            "captured_at": "2026-01-01T00:00:00+00:00"
        }),
    )
}

/// The offline `--resolve` handoff a pipeline gives to `extract -`.
fn handoff(platform: &str) -> (&'static str, Value) {
    let (source, post) = post(platform);
    let doc = if platform == "youtube" {
        json!({
            "kind": "pirgano.media.v2",
            "source": source,
            "platform": "youtube",
            "availability": "advertised",
            "media_url": null,
            "default_item": 1,
            "resources": [{
                "duration": 4,
                "embeddable": true,
                "player_heights": [360, 720],
                "variants": []
            }],
            "post": post
        })
    } else {
        json!({
            "kind": "pirgano.media.v1",
            "source": source,
            "platform": "tiktok",
            "availability": "advertised",
            "media_url": null,
            "duration": 3,
            "post": post
        })
    };
    (source, doc)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

fn complete(platform: &str) {
    let sandbox = Sandbox::new();
    let (run, verdict) = sandbox.invoke(platform, "complete");
    let doc = run.doc();
    assert_eq!(run.code, Some(0), "{doc}");
    assert_eq!(
        verdict.as_deref(),
        Some("ok"),
        "synthetic browser: {verdict:?}"
    );
    sandbox.no_session_secrets(&run);
    sandbox.work_is_clean();

    let (source, _) = post(platform);
    assert_eq!(doc["platform"], platform);
    assert_eq!(doc["source"], source);
    assert_eq!(doc["origin"], "pipeline");
    assert_eq!(doc["media_mode"], "browser");
    assert_eq!(doc["media_source"], source);
    assert_eq!(
        doc["branches"],
        json!({"frames": "ok", "transcript": "ok"}),
        "{doc}"
    );
    let warnings = doc["warnings"].to_string();
    assert!(warnings.contains("User-shared tab. Media timestamps refer to capture time"));

    // Samples exist, are inside the shared clip and are real PNG files.
    let frames = doc["frames"].as_array().unwrap();
    assert!(!frames.is_empty(), "{doc}");
    for frame in frames {
        assert!(frame["start_ms"].as_u64().unwrap() < 3000, "{frame}");
        let file = sandbox.root().join(frame["path"].as_str().unwrap());
        assert_eq!(&fs::read(&file).unwrap()[1..4], b"PNG");
    }
    assert!(doc["sampling"]["samples"].as_u64().unwrap() >= 1);

    // Speech evidence is tied to the capture timeline, never the post's.
    assert_eq!(doc["transcript"][0]["text"], "Prueba de voz");
    let evidence = doc["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["pointer"] == "/transcript/0/text")
        .unwrap_or_else(|| panic!("no transcript evidence in {doc}"));
    assert_eq!(evidence["timeline"], "tab_capture");
    assert_eq!(evidence["source"], source);
    if platform == "youtube" {
        // The shared tab cannot be tied to the URL. The result must say so.
        assert_eq!(doc["capture_verified"], false);
        assert_eq!(evidence["capture_verified"], false);
        assert!(warnings.contains("cannot be verified against this YouTube URL"));
    } else {
        assert!(doc.get("capture_verified").is_none(), "{doc}");
        assert!(evidence.get("capture_verified").is_none(), "{evidence}");
        assert!(!warnings.contains("cannot be verified"));
    }
}

#[test]
#[ignore = "requires FFmpeg (libvpx, libopus) and loopback"]
fn a_tiktok_handoff_is_captured_through_the_authenticated_receiver() {
    complete("tiktok");
}

#[test]
#[ignore = "requires FFmpeg (libvpx, libopus) and loopback"]
fn a_youtube_handoff_is_captured_and_marked_unverified() {
    complete("youtube");
}

/// A refused or cancelled session returns a useful document, never captured
/// evidence, and leaves nothing behind.
fn refused(platform: &str, scenario: &str) {
    let sandbox = Sandbox::new();
    let (run, verdict) = sandbox.invoke(platform, scenario);
    let doc = run.doc();
    assert_eq!(
        verdict.as_deref(),
        Some("ok"),
        "synthetic browser: {verdict:?}"
    );
    assert_eq!(run.code, Some(0), "{doc}");
    sandbox.no_session_secrets(&run);
    sandbox.work_is_clean();
    assert_eq!(
        doc["branches"],
        json!({"frames": "unavailable", "transcript": "unavailable"}),
        "{scenario}: {doc}"
    );
    assert!(
        doc["warnings"]
            .to_string()
            .contains("invalid or cancelled browser capture"),
        "{doc}"
    );
    for key in ["frames", "transcript", "capture_verified", "sampling"] {
        assert!(doc.get(key).is_none(), "{scenario} kept {key}: {doc}");
    }
    assert!(
        doc["evidence"]
            .as_array()
            .is_none_or(|e| e.iter().all(|r| r["timeline"] != "tab_capture"))
    );
    assert!(!sandbox.root().join("frames").exists());
}

#[test]
#[ignore = "requires FFmpeg and loopback"]
fn cancelling_before_or_after_media_discards_the_capture() {
    refused("tiktok", "cancel_early");
    refused("youtube", "cancel_after_chunk");
}

#[test]
#[ignore = "requires FFmpeg and loopback"]
fn a_first_chunk_that_is_not_webm_ends_the_session() {
    refused("tiktok", "foreign_first_chunk");
    refused("youtube", "foreign_first_chunk");
}

#[test]
#[ignore = "requires FFmpeg and loopback"]
fn missing_or_failing_desktop_opener_returns_promptly() {
    for installed in [false, true] {
        let sandbox = Sandbox::new();
        if installed {
            Sandbox::script(sandbox.root(), "xdg-open", "exit 1");
        }
        let (_, handoff) = handoff("youtube");
        let run = sandbox.extract("-", handoff.to_string().as_bytes());
        let doc = run.doc();
        assert_eq!(run.code, Some(0), "{doc}");
        assert_eq!(
            doc["branches"],
            json!({"frames": "unavailable", "transcript": "unavailable"})
        );
        assert!(
            doc["warnings"]
                .to_string()
                .contains("open a desktop browser for interactive capture")
        );
        assert!(doc.get("capture_verified").is_none());
        sandbox.no_session_secrets(&run);
        sandbox.work_is_clean();
    }
}

/// A YouTube URL cannot reach the browser route offline: the page must be
/// fetched and verified first, and that transport only speaks to the real site.
/// The refusal must come before any session or opener starts.
#[test]
#[ignore = "requires FFmpeg and loopback"]
fn a_youtube_url_needs_a_live_page_and_never_opens_the_browser() {
    let sandbox = Sandbox::new();
    sandbox.opener("complete", "youtube");
    let run = sandbox.extract(YT_WATCH_URL, b"");
    assert_eq!(run.code, Some(1));
    assert!(run.doc()["error"].is_string());
    sandbox.no_session_secrets(&run);
    // The opener would have written a verdict within moments of any launch.
    thread::sleep(Duration::from_millis(500));
    assert!(
        !sandbox.root().join("verdict").exists(),
        "browser was opened"
    );
}

/// A TikTok URL whose page cannot be read still starts the explicit capture,
/// but says that the metadata is the user's own and unverified.
#[test]
#[ignore = "requires FFmpeg (libvpx, libopus) and loopback"]
fn a_tiktok_url_with_an_unreadable_page_is_captured_with_unverified_metadata() {
    let sandbox = Sandbox::new();
    sandbox.opener("complete", "tiktok");
    let run = sandbox.extract(TT_URL, b"");
    let doc = run.doc();
    assert_eq!(run.code, Some(0), "{doc}");
    assert_eq!(sandbox.verdict().as_deref(), Some("ok"));
    assert_eq!(doc["origin"], "user_url");
    assert_eq!(doc["branches"], json!({"frames": "ok", "transcript": "ok"}));
    assert!(
        doc["warnings"]
            .to_string()
            .contains("Post metadata unavailable. Source URL supplied by user and unverified.")
    );
    sandbox.no_session_secrets(&run);
    sandbox.work_is_clean();
}
