//! PDF parsing, kept away from the rest of the process.
//!
//! The parser is third-party code that answers a malformed file with a panic, unbounded recursion,
//! an endless loop or an allocation of many gigabytes. Only the first can be caught, so the
//! executables read each PDF in a short-lived child: the same binary, started with `CHILD_ARG`.
//! Library users that never call [`run_child_if_requested`] parse in their own process, where
//! only panics are contained.
//!
//! Async code reads PDFs inside [`blocking`], which bounds the readers of the whole process and
//! stops the child as soon as its caller goes away.

use pdf_extract::Document;
use std::cell::RefCell;
use std::fmt;
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio, exit};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, SemaphorePermit};

const CHILD_ARG: &str = "__read-pdf";
/// Time to read one PDF. The files that fit in the default `max_body_bytes` need under 2 s.
const READ_TIME: Duration = Duration::from_secs(20);
/// Time for the wait and the read together: a good file behind two endless ones still has a turn.
const TOTAL_TIME: Duration = Duration::from_secs(30);
/// Address space of a child. A few kilobytes of PDF can inflate to any size.
#[cfg(unix)]
const CHILD_MEMORY: libc::rlim_t = 512 << 20;
/// Answer of a child. A few kilobytes can also describe any amount of text.
const MAX_OUTPUT: u64 = 16 << 20;
/// Same stack as the threads that used to parse these files.
const CHILD_STACK: usize = 8 << 20;
/// Exit status of a child that ran out of time.
const OUT_OF_TIME: i32 = 3;

/// PDFs read at once in the whole process.
static READERS: Semaphore = Semaphore::const_new(2);
/// Downloaded PDFs that may wait for a reader without a permit of their caller. They are in
/// memory, so the ones after them keep that permit and slow the downloads down.
static QUEUE: Semaphore = Semaphore::const_new(32);
/// Never has permits. It is closed by [`stop_all`].
static RUNNING: Semaphore = Semaphore::const_new(0);
static READER: OnceLock<PathBuf> = OnceLock::new();

thread_local! {
    /// The job that [`blocking`] runs on this thread.
    static JOB: RefCell<Option<Arc<Job>>> = const { RefCell::new(None) };
}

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

/// Why a PDF was not read, apart from having no text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Failure {
    Broken,
    TooMuchText,
    OutOfTime,
    NoTurn,
    Stopped,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Broken => {
                f.write_str("no readable PDF text (the file is broken or needs too much memory)")
            }
            Self::TooMuchText => {
                write!(f, "the text of the PDF exceeds {} MB", MAX_OUTPUT >> 20)
            }
            Self::OutOfTime => write!(f, "the PDF was not read in time ({READ_TIME:?} at most)"),
            Self::NoTurn => write!(
                f,
                "the PDF waited more than {TOTAL_TIME:?} for others to be read"
            ),
            Self::Stopped => f.write_str("the PDF reader was stopped"),
        }
    }
}

impl std::error::Error for Failure {}

/// Call first in `main`. In a child it reads one PDF from stdin and exits; otherwise it
/// makes this executable the one that [`read`] starts.
pub fn run_child_if_requested() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == CHILD_ARG) {
        let mut arg = || args.next()?.into_string().ok();
        let mode = match arg().as_deref() {
            Some("text") => Mode::Text,
            Some("pages") => Mode::Pages,
            Some("fast") => Mode::Fast,
            _ => exit(2),
        };
        let mut number = || arg()?.parse().ok();
        let (Some(size), Some(millis)) = (number(), number()) else {
            exit(2)
        };
        child(mode, size, Duration::from_millis(millis));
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

/// Read a PDF of `size` bytes from stdin, which the parent keeps open for as long as it wants
/// the answer. Its end is how every system tells that the parent is gone.
fn child(mode: Mode, size: u64, time: Duration) -> ! {
    restrict_child();
    std::thread::spawn(move || {
        std::thread::sleep(time);
        exit(OUT_OF_TIME);
    });
    let mut stdin = std::io::stdin().lock();
    let mut bytes = Vec::with_capacity(size as usize);
    let input = stdin.by_ref().take(size).read_to_end(&mut bytes);
    if input.is_err() || bytes.len() as u64 != size {
        exit(1);
    }
    let work = move || -> std::io::Result<()> {
        let answer = serde_json::to_vec(&parse(&bytes, mode))?;
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(&answer)?;
        stdout.flush()
    };
    let worker = std::thread::Builder::new()
        .stack_size(CHILD_STACK)
        .spawn(move || {
            let done = catch_unwind(AssertUnwindSafe(work));
            exit(i32::from(!matches!(done, Ok(Ok(())))))
        });
    if worker.is_ok() {
        let _ = stdin.read(&mut [0]);
    }
    exit(1)
}

/// Failing to set a limit only means not having it. Windows has none of these.
fn restrict_child() {
    #[cfg(unix)]
    for (resource, value) in [(libc::RLIMIT_AS, CHILD_MEMORY), (libc::RLIMIT_CORE, 0)] {
        let limit = libc::rlimit {
            rlim_cur: value,
            rlim_max: value,
        };
        // SAFETY: a plain system call with a valid pointer.
        unsafe { libc::setrlimit(resource, &limit) };
    }
    // The kernel sends the first signal when the *thread* that started this child ends. That is
    // the one that waits for it in `Job::read`, so it cannot be recycled during a read. The
    // second call covers systems that send core dumps to a program, whatever RLIMIT_CORE says.
    #[cfg(target_os = "linux")]
    // SAFETY: plain system calls without pointers.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong);
        libc::prctl(libc::PR_SET_DUMPABLE, 0 as libc::c_ulong);
    }
}

/// One PDF being read, shared by the thread that waits for the child and its caller.
struct Job {
    deadline: Instant,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    stopped: bool,
    child: Option<Child>,
    /// Outcome of the last read.
    failure: Option<Failure>,
}

impl Job {
    /// `limit` is the moment when the caller stops waiting.
    fn new(limit: Instant) -> Arc<Self> {
        Arc::new(Self {
            deadline: limit.min(Instant::now() + READ_TIME),
            state: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The thread in `read` sees the end of the child and reaps it.
    fn stop(&self) {
        let mut state = self.state();
        state.stopped = true;
        if let Some(child) = &mut state.child {
            let _ = child.kill();
        }
    }

    fn read(&self, bytes: &[u8], mode: Mode) -> Option<Vec<String>> {
        let result = self.ask_child(bytes, mode);
        self.state().failure = result.as_ref().err().copied();
        result.unwrap_or_default()
    }

    fn ask_child(&self, bytes: &[u8], mode: Mode) -> Result<Option<Vec<String>>, Failure> {
        let Some(reader) = READER.get() else {
            return parse_here(bytes, mode);
        };
        let time = self.deadline.saturating_duration_since(Instant::now());
        if time.is_zero() {
            return Err(Failure::OutOfTime);
        }
        let mut command = Command::new(reader);
        command
            .args([CHILD_ARG, mode.name()])
            .args([bytes.len().to_string(), time.as_millis().to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .env_clear();
        // Only what the system may need to start it. The rest can hold credentials.
        for name in CHILD_ENV {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            // Some sandboxes forbid new processes. Reading the file is still worth it.
            Err(error) => {
                tracing::warn!(%error, "could not start the PDF reader, reading without isolation");
                return parse_here(bytes, mode);
            }
        };
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        {
            let mut state = self.state();
            if state.stopped {
                let _ = child.kill();
            }
            state.child = Some(child);
        }
        // The child reads all its input before it writes. If it dies first, its status tells why.
        let mut stdin = stdin.expect("a piped stdin");
        let _ = stdin.write_all(bytes);
        let mut answer = Vec::new();
        let output = stdout
            .expect("a piped stdout")
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut answer);
        let too_long = answer.len() as u64 > MAX_OUTPUT;
        let (mut child, stopped) = {
            let mut state = self.state();
            let child = state.child.take().expect("only this thread takes it");
            (child, state.stopped)
        };
        if too_long || output.is_err() {
            let _ = child.kill();
        }
        let status = child.wait();
        drop(stdin);
        let failure = match &status {
            _ if stopped => Failure::Stopped,
            _ if too_long => Failure::TooMuchText,
            Ok(status) if status.success() && output.is_ok() => {
                return serde_json::from_slice(&answer).map_err(|_| Failure::Broken);
            }
            Ok(status) if status.code() == Some(OUT_OF_TIME) => Failure::OutOfTime,
            _ => Failure::Broken,
        };
        tracing::warn!(
            ?status,
            bytes = bytes.len(),
            "the PDF reader failed: {failure}"
        );
        Err(failure)
    }
}

/// Library folders of unusual installations, and what Windows needs to load its own.
#[cfg(not(windows))]
const CHILD_ENV: &[&str] = &[
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
];
#[cfg(windows)]
const CHILD_ENV: &[&str] = &["SystemRoot", "PATH"];

/// Stops the reader when its caller is dropped: a closed connection, a deadline, a cancellation.
struct StopOnDrop(Arc<Job>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Takes the job off its thread, also after a panic.
struct Current;

impl Drop for Current {
    fn drop(&mut self) {
        JOB.take();
    }
}

/// Run `work`, which reads one PDF, on a blocking thread when a reader is free. The `permit` of
/// the caller is returned before the wait. Dropping the future ends the wait or stops the child.
pub async fn blocking<T: Send + 'static>(
    permit: Option<OwnedSemaphorePermit>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    tokio::select! {
        biased;
        _ = RUNNING.acquire() => Err(Failure::Stopped),
        done = in_turn(permit, work) => done,
    }
}

async fn in_turn<T: Send + 'static>(
    permit: Option<OwnedSemaphorePermit>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    let limit = Instant::now() + TOTAL_TIME;
    let reader = {
        let place = QUEUE.try_acquire();
        let _kept = permit.filter(|_| place.is_err());
        tokio::time::timeout_at(limit.into(), READERS.acquire())
            .await
            .map_err(|_| Failure::NoTurn)?
            .expect("never closed")
    };
    let job = Job::new(limit);
    let _stop = StopOnDrop(job.clone());
    let current = job.clone();
    let done = tokio::task::spawn_blocking(move || {
        // Held until the child has been reaped, even if the caller is gone.
        let _reader: SemaphorePermit<'static> = reader;
        JOB.set(Some(current));
        let _current = Current;
        work()
    })
    .await;
    match (done, job.state().failure) {
        (_, Some(failure)) => Err(failure),
        (Ok(done), None) => Ok(done),
        (Err(_), None) => Err(Failure::Broken),
    }
}

/// Stop every reader inside [`blocking`], now and from now on: the process is about to end.
pub fn stop_all() {
    RUNNING.close();
}

/// Text of a PDF, or `None` when it cannot be read. Blocks until the reader ends.
pub(crate) fn read(bytes: &[u8], mode: Mode) -> Option<Vec<String>> {
    if let Some(job) = JOB.with_borrow(Clone::clone) {
        return job.read(bytes, mode);
    }
    // A synchronous caller waits its turn on its own thread.
    let limit = Instant::now() + TOTAL_TIME;
    let _reader = loop {
        if let Ok(reader) = READERS.try_acquire() {
            break reader;
        }
        if Instant::now() >= limit {
            tracing::warn!("the PDF reader failed: {}", Failure::NoTurn);
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    Job::new(limit).read(bytes, mode)
}

fn parse_here(bytes: &[u8], mode: Mode) -> Result<Option<Vec<String>>, Failure> {
    catch_unwind(AssertUnwindSafe(|| parse(bytes, mode))).map_err(|_| {
        tracing::warn!(bytes = bytes.len(), "the PDF reader panicked");
        Failure::Broken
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
