//! PDF parsing, kept away from the rest of the process.
//!
//! The parser is third-party code that answers a malformed file with a panic, unbounded recursion,
//! an endless loop or an allocation of many gigabytes. Only the first can be caught, so the
//! executables read each PDF in a short-lived child: the same binary, started with `CHILD_ARG`.
//! Library users that never call [`run_child_if_requested`] parse in their own process, where
//! only panics are contained.

use pdf_extract::Document;
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

const CHILD_ARG: &str = "__read-pdf";
/// A reader that has not finished by then never will, and it holds a permit of its caller.
const CHILD_TIMEOUT: Duration = Duration::from_secs(60);
/// Address space of a child. A few megabytes of PDF can inflate to any size.
#[cfg(unix)]
const CHILD_MEMORY: u64 = 2 << 30;
/// Same stack as the threads that used to parse these files.
const CHILD_STACK: usize = 8 << 20;

static READER: OnceLock<PathBuf> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mode {
    /// The whole document as one string.
    Text,
    /// One string per page.
    Pages,
    /// One string per page, only when every page is plain enough for the simple reader.
    Fast,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Pages => "pages",
            Self::Fast => "fast",
        }
    }
}

/// Call first in `main`. In a child it reads one PDF from stdin and exits; otherwise it
/// makes this executable the one that [`read`] starts.
pub fn run_child_if_requested() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some(CHILD_ARG) {
        let mode = match args.next().as_deref() {
            Some("text") => Mode::Text,
            Some("pages") => Mode::Pages,
            Some("fast") => Mode::Fast,
            _ => std::process::exit(2),
        };
        std::process::exit(child(mode));
    }
    // This name still works after an upgrade replaces the file under a running server.
    #[cfg(target_os = "linux")]
    let exe = std::io::Result::Ok(PathBuf::from("/proc/self/exe"));
    #[cfg(not(target_os = "linux"))]
    let exe = std::env::current_exe();
    match exe {
        Ok(exe) => {
            let _ = READER.set(exe);
        }
        Err(error) => tracing::warn!(%error, "PDFs will be read without isolation"),
    }
}

fn child(mode: Mode) -> i32 {
    #[cfg(unix)]
    {
        let limit = libc::rlimit {
            rlim_cur: CHILD_MEMORY as _,
            rlim_max: CHILD_MEMORY as _,
        };
        // SAFETY: a plain system call with a valid pointer. Failing only means no limit.
        unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) };
    }
    std::thread::spawn(|| {
        std::thread::sleep(CHILD_TIMEOUT);
        eprintln!("PDF reader stopped after {CHILD_TIMEOUT:?}");
        std::process::exit(3);
    });
    let work = move || -> std::io::Result<()> {
        let mut bytes = Vec::new();
        std::io::stdin().lock().read_to_end(&mut bytes)?;
        let answer = serde_json::to_vec(&parse(&bytes, mode))?;
        std::io::stdout().lock().write_all(&answer)
    };
    let done = std::thread::Builder::new()
        .stack_size(CHILD_STACK)
        .spawn(work)
        .map(|thread| matches!(thread.join(), Ok(Ok(()))));
    i32::from(!matches!(done, Ok(true)))
}

/// Text of a PDF, or `None` when it cannot be read. Blocks until the reader ends.
pub(crate) fn read(bytes: &[u8], mode: Mode) -> Option<Vec<String>> {
    let Some(reader) = READER.get() else {
        return parse_here(bytes, mode);
    };
    let spawned = Command::new(reader)
        .args([CHILD_ARG, mode.name()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        // Some sandboxes forbid new processes. Reading the file is still worth it.
        Err(error) => {
            tracing::warn!(%error, "could not start the PDF reader, reading without isolation");
            return parse_here(bytes, mode);
        }
    };
    // The child reads all its input before it writes. If it dies first, its status tells why.
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(bytes);
    }
    match child.wait_with_output() {
        Ok(output) if output.status.success() => {
            serde_json::from_slice(&output.stdout).unwrap_or_default()
        }
        Ok(output) => {
            tracing::warn!(status = %output.status, bytes = bytes.len(), "the PDF reader failed");
            None
        }
        Err(error) => {
            tracing::warn!(%error, "the PDF reader failed");
            None
        }
    }
}

fn parse_here(bytes: &[u8], mode: Mode) -> Option<Vec<String>> {
    catch_unwind(AssertUnwindSafe(|| parse(bytes, mode))).unwrap_or_else(|_| {
        tracing::warn!(bytes = bytes.len(), "the PDF reader panicked");
        None
    })
}

fn parse(bytes: &[u8], mode: Mode) -> Option<Vec<String>> {
    match mode {
        Mode::Text => pdf_extract::extract_text_from_mem(bytes)
            .ok()
            .map(|text| vec![text]),
        Mode::Pages => pdf_extract::extract_text_from_mem_by_pages(bytes).ok(),
        Mode::Fast => parse_fast(bytes),
    }
}

fn parse_fast(bytes: &[u8]) -> Option<Vec<String>> {
    let doc = Document::load_mem(bytes).ok()?;
    if doc.is_encrypted() {
        return None;
    }
    let pages = doc.get_pages();
    if pages.len() > 128 {
        return None;
    }
    let mut size = 0;
    let mut text = Vec::with_capacity(pages.len());
    for page in pages.keys() {
        let block = doc.extract_text(&[*page]).ok()?;
        size += block.len();
        if block.trim().is_empty()
            || block.contains('\u{fffd}')
            || block.contains('\x0c')
            || size > 8_000_000
        {
            return None;
        }
        text.push(block);
    }
    Some(text)
}

/// Pages from the simple and quicker reader, each ended by a form feed. `None` when a page
/// needs the complete one, see [`crate::extract::extract_pdf_text`].
pub fn extract_pdf_text_fast(bytes: &[u8]) -> Option<String> {
    let pages = read(bytes, Mode::Fast)?;
    Some(
        pages
            .into_iter()
            .flat_map(|page| [page, "\x0c".into()])
            .collect(),
    )
}
