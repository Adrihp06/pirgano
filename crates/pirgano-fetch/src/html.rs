//! Reading HTML, kept away from the rest of the process.
//!
//! The libraries that read a page have loops inside loops, so a small hostile one can take
//! minutes or gigabytes, and a thread cannot be stopped. The executables read all HTML in
//! children: the same binary, started with [`CHILD_ARG`]. A child is killed when its page takes
//! too long or nobody wants it any more, and otherwise reads the next one: starting it costs
//! more than reading a small page.
//!
//! Programs that never call [`crate::init_process`] read in their own process.

use crate::process;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::{Stdio, exit};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(crate) const CHILD_ARG: &str = "__read-html";
/// Time to read one page. The slowest real ones of 5 MB need about 4 s.
const READ_TIME: Duration = Duration::from_secs(20);
/// Address space of a child. Real pages of 5 MB need less than half.
const CHILD_MEMORY: u64 = 1 << 30;
/// Answer of a child.
const MAX_ANSWER: usize = 64 << 20;
/// HTML reader children alive in the whole process. Four children at the
/// 1 GiB address-space limit each bound the process to 4 GiB for HTML parsing.
const MAX_READERS: usize = 4;
/// Pages that a child reads before another takes its place, as its memory only grows.
const MAX_PAGES: usize = 50;
/// How long a child waits for its next page.
const IDLE_TIME: Duration = Duration::from_secs(30);

/// One way to read a page, that a child can run too.
pub(crate) trait Work: Into<Job> + Send + 'static {
    type Answer: Serialize + DeserializeOwned + Send + 'static;
    fn run(&self, body: &[u8]) -> Self::Answer;
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Job {
    Page(crate::fetcher::PageJob),
    Document(crate::document::DocumentJob),
    Directory(crate::map::DirectoryJob),
}

impl Job {
    fn answer(&self, body: &[u8]) -> Option<Vec<u8>> {
        let answer = match self {
            Self::Page(job) => rmp_serde::to_vec_named(&job.run(body)),
            Self::Document(job) => rmp_serde::to_vec_named(&job.run(body)),
            Self::Directory(job) => rmp_serde::to_vec_named(&job.run(body)),
        };
        answer.ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Failure {
    Broken,
    TooLong,
    OutOfTime,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Broken => f.write_str(
                "the page could not be read (it breaks the reader or needs too much memory)",
            ),
            Self::TooLong => write!(f, "the text of the page exceeds {} MB", MAX_ANSWER >> 20),
            Self::OutOfTime => write!(f, "the page was not read in time ({READ_TIME:?} at most)"),
        }
    }
}

/// The HTML reader children alive in this process, shared by every fetcher.
#[derive(Default)]
pub(crate) struct Readers(Mutex<Vec<Reader>>);

/// Limits active HTML reads across the whole process, not per fetcher.
static READER_SLOTS: Semaphore = Semaphore::const_new(MAX_READERS);

/// The process-wide reader pool. Every fetcher reuses the same children, so
/// idle readers cannot accumulate per profile, handler or request.
pub(crate) fn global() -> Arc<Readers> {
    static GLOBAL: OnceLock<Arc<Readers>> = OnceLock::new();
    GLOBAL.get_or_init(|| Arc::new(Readers::default())).clone()
}

struct Reader {
    /// Killed when this is dropped.
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    pages: usize,
    last_used: Instant,
}

impl Readers {
    /// Dropping the future stops the read. The `permit` counts until it has really ended.
    pub async fn read<W: Work>(
        self: &Arc<Self>,
        work: W,
        body: Vec<u8>,
        permit: OwnedSemaphorePermit,
    ) -> (Result<W::Answer, Failure>, OwnedSemaphorePermit) {
        let deadline = Instant::now() + READ_TIME;
        let slot = match tokio::time::timeout_at(deadline.into(), READER_SLOTS.acquire()).await {
            Ok(Ok(slot)) => slot,
            Ok(Err(_)) | Err(_) => return (Err(Failure::OutOfTime), permit),
        };
        let reader = match self.take() {
            Some(reader) => Some(reader),
            None => Reader::start(),
        };
        let Some(reader) = reader else {
            // No child process could be started; release the child slot before
            // the in-process fallback so other fetchers are not starved.
            drop(slot);
            let done = tokio::task::spawn_blocking(move || {
                let answer = catch_unwind(AssertUnwindSafe(|| work.run(&body)));
                (answer.map_err(|_| Failure::Broken), permit)
            });
            return done.await.expect("panics are caught");
        };
        let size = body.len();
        let answer = self.ask(reader, &work.into(), &body, deadline).await;
        drop(slot);
        let answer = answer.and_then(|answer| {
            // Large answers take a while, but in proportion to their size.
            rmp_serde::from_slice(&answer).map_err(|_| Failure::Broken)
        });
        if let Err(failure) = &answer {
            tracing::warn!(bytes = size, "the HTML reader failed: {failure}");
        }
        (answer, permit)
    }

    async fn ask(
        self: &Arc<Self>,
        mut reader: Reader,
        job: &Job,
        body: &[u8],
        deadline: Instant,
    ) -> Result<Vec<u8>, Failure> {
        let job = serde_json::to_vec(job).map_err(|_| Failure::Broken)?;
        let answer = tokio::time::timeout_at(deadline.into(), reader.ask(&job, body)).await;
        let answer = answer.map_err(|_| Failure::OutOfTime)??;
        reader.pages += 1;
        reader.last_used = Instant::now();
        if reader.pages < MAX_PAGES {
            self.idle().push(reader);
            let readers = Arc::downgrade(self);
            tokio::spawn(async move {
                tokio::time::sleep(IDLE_TIME).await;
                if let Some(readers) = readers.upgrade() {
                    readers
                        .idle()
                        .retain(|reader| reader.last_used.elapsed() < IDLE_TIME);
                }
            });
        }
        Ok(answer)
    }

    fn idle(&self) -> MutexGuard<'_, Vec<Reader>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self) -> Option<Reader> {
        let mut idle = self.idle();
        // Something else may have killed it meanwhile.
        std::iter::from_fn(|| idle.pop()).find_map(|mut reader| {
            let alive = matches!(reader.child.try_wait(), Ok(None));
            alive.then_some(reader)
        })
    }
}

impl Reader {
    fn start() -> Option<Self> {
        let mut command = tokio::process::Command::from(process::command(CHILD_ARG)?);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        // Some sandboxes forbid new processes. Reading the page is still worth it.
        let mut child = command
            .spawn()
            .inspect_err(|error| {
                tracing::warn!(%error, "could not start the HTML reader, reading without isolation");
            })
            .ok()?;
        Some(Self {
            stdin: child.stdin.take()?,
            stdout: child.stdout.take()?,
            child,
            pages: 0,
            last_used: Instant::now(),
        })
    }

    /// Both ways, each part goes after its length.
    async fn ask(&mut self, job: &[u8], body: &[u8]) -> Result<Vec<u8>, Failure> {
        let exchange = async {
            for part in [job, body] {
                self.stdin.write_u64_le(part.len() as u64).await?;
                self.stdin.write_all(part).await?;
            }
            self.stdin.flush().await?;
            let size = self.stdout.read_u64_le().await? as usize;
            let mut answer = Vec::new();
            if size <= MAX_ANSWER {
                answer.resize(size, 0);
                self.stdout.read_exact(&mut answer).await?;
            }
            std::io::Result::Ok((size, answer))
        };
        match exchange.await {
            Ok((size, _)) if size > MAX_ANSWER => Err(Failure::TooLong),
            // The page made it panic.
            Ok((0, _)) | Err(_) => Err(Failure::Broken),
            Ok((_, answer)) => Ok(answer),
        }
    }
}

/// Read pages from stdin until it ends, which is how every system tells that the parent is gone.
pub(crate) fn child() -> ! {
    process::restrict(CHILD_MEMORY);
    let (pages, next) = mpsc::channel::<(Vec<u8>, Vec<u8>)>();
    let worker = std::thread::Builder::new()
        .stack_size(process::STACK)
        .spawn(move || {
            for (job, body) in next {
                let work = || serde_json::from_slice::<Job>(&job).ok()?.answer(&body);
                let answer = catch_unwind(AssertUnwindSafe(work));
                let answer = answer.ok().flatten().unwrap_or_default();
                let mut stdout = std::io::stdout().lock();
                let sent = stdout
                    .write_all(&(answer.len() as u64).to_le_bytes())
                    .and_then(|()| stdout.write_all(&answer))
                    .and_then(|()| stdout.flush());
                if sent.is_err() {
                    exit(1);
                }
            }
        });
    if worker.is_err() {
        exit(1);
    }
    let mut stdin = std::io::stdin().lock();
    let mut part = || {
        let mut size = [0; 8];
        stdin.read_exact(&mut size).ok()?;
        let mut bytes = vec![0; u64::from_le_bytes(size) as usize];
        stdin.read_exact(&mut bytes).ok()?;
        Some(bytes)
    };
    while let (Some(job), Some(body)) = (part(), part()) {
        if pages.send((job, body)).is_err() {
            break;
        }
    }
    exit(0)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    #[test]
    fn all_fetchers_share_one_process_wide_reader_pool() {
        use std::sync::Arc;
        let first = crate::html::global();
        let second = crate::html::global();
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn answers_come_back_as_they_were() {
        let numbers: Vec<_> = (1..2_000).map(|n| f64::from(n) / 1.7e7).collect();
        let answer =
            json!({"numbers": numbers, "whole": [0, -5, u64::MAX], "none": null, "é": "ñ"});
        let bytes = rmp_serde::to_vec_named(&answer).unwrap();
        assert_eq!(rmp_serde::from_slice::<Value>(&bytes).unwrap(), answer);
    }
}
