//! Deadline and resource accounting for individual evaluation processes.
use crate::{Runner, V};
use anyhow::{Result, ensure};
use std::process::{Child, Command, ExitStatus};
use std::time::Instant;

pub(super) struct Measurement {
    pub output: std::process::Output,
    pub usage: Option<Usage>,
}

#[derive(Clone, Copy)]
pub(super) struct Usage {
    pub cpu_us: u64,
    pub rss_kib: u64,
}

#[cfg(target_os = "linux")]
fn reap(child: &mut Child) -> std::io::Result<Option<(ExitStatus, Option<Usage>)>> {
    use std::os::unix::process::ExitStatusExt;
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    let mut status = 0;
    // SAFETY: this is the only waiter for this child. WNOHANG keeps the
    // timeout active. Only a positive return initializes both outputs.
    let pid = unsafe {
        libc::wait4(
            child.id() as i32,
            &mut status,
            libc::WNOHANG,
            usage.as_mut_ptr(),
        )
    };
    if pid < 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
        return Ok(None);
    }
    if pid == 0 {
        return Ok(None);
    }
    // SAFETY: wait4 returned this child's PID and filled in the rusage.
    let usage = unsafe { usage.assume_init() };
    let micros = |t: libc::timeval| t.tv_sec as u64 * 1_000_000 + t.tv_usec as u64;
    Ok(Some((
        ExitStatus::from_raw(status),
        Some(Usage {
            cpu_us: micros(usage.ru_utime) + micros(usage.ru_stime),
            rss_kib: usage.ru_maxrss as u64,
        }),
    )))
}

#[cfg(not(target_os = "linux"))]
fn reap(child: &mut Child) -> std::io::Result<Option<(ExitStatus, Option<Usage>)>> {
    Ok(child.try_wait()?.map(|s| (s, None)))
}

impl Runner {
    // A buggy executable must not stall evaluation, fill a pipe, or publish a
    // raw response in a diagnostic. Both the smoke and full replay use this.
    pub(super) fn execute(
        &self,
        command: &mut Command,
        input: Option<&V>,
    ) -> Result<std::process::Output> {
        let reader = input
            .map(serde_json::to_vec)
            .transpose()?
            .map(|bytes| Box::new(std::io::Cursor::new(bytes)) as Box<dyn std::io::Read + Send>);
        self.bounded(command, reader, 30)
    }

    pub(super) fn bounded(
        &self,
        command: &mut Command,
        input: Option<Box<dyn std::io::Read + Send>>,
        timeout_secs: u64,
    ) -> Result<std::process::Output> {
        Ok(self.measured(command, input, timeout_secs)?.output)
    }

    pub(super) fn measured(
        &self,
        command: &mut Command,
        input: Option<Box<dyn std::io::Read + Send>>,
        timeout_secs: u64,
    ) -> Result<Measurement> {
        use std::{io::Read, process::Stdio, sync::mpsc, thread, time::Duration};
        const MAX_OUTPUT: u64 = 32 * 1024 * 1024;
        fn read_output(pipe: impl Read) -> std::io::Result<Vec<u8>> {
            let mut data = vec![];
            pipe.take(MAX_OUTPUT + 1).read_to_end(&mut data)?;
            Ok(data)
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(command, 0);
        let mut child = command
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        // The channel disconnects when every pipe has closed. Waiting for
        // it avoids rounding each fast CLI invocation up to a polling tick.
        let (done, closed) = mpsc::channel::<()>();
        let stdout_guard = done.clone();
        let stderr_guard = done.clone();
        let out = thread::spawn(move || {
            let _guard = stdout_guard;
            read_output(stdout)
        });
        let err = thread::spawn(move || {
            let _guard = stderr_guard;
            read_output(stderr)
        });
        let writer = child
            .stdin
            .take()
            .zip(input)
            .map(move |(mut stdin, mut input)| {
                thread::spawn(move || {
                    let _guard = done;
                    std::io::copy(&mut input, &mut stdin)
                })
            });
        let deadline = Instant::now() + Duration::from_secs(timeout_secs);
        // Keep the leader unreaped and its process group addressable while
        // a grandchild might still hold the pipes. Even after all pipes
        // close the leader could hang, so continue enforcing the deadline.
        let pipes_closed = matches!(
            closed.recv_timeout(deadline.saturating_duration_since(Instant::now())),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        let (status, usage) = loop {
            if pipes_closed && let Some(measured) = reap(&mut child)? {
                break measured;
            }
            if Instant::now() >= deadline {
                // SAFETY: this live, unreaped child leads its own process group.
                // A timeout also has to close any pipes inherited by decoders.
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!("evaluation timed out");
            }
            thread::sleep(Duration::from_micros(100));
        };
        if let Some(writer) = writer
            && let Err(error) = writer
                .join()
                .map_err(|_| anyhow::anyhow!("stdin writer failed"))?
            && error.kind() != std::io::ErrorKind::BrokenPipe
        {
            return Err(error.into());
        }
        let stdout = out
            .join()
            .map_err(|_| anyhow::anyhow!("stdout reader failed"))??;
        let stderr = err
            .join()
            .map_err(|_| anyhow::anyhow!("stderr reader failed"))??;
        for data in [&stdout, &stderr] {
            ensure!(
                data.len() as u64 <= MAX_OUTPUT,
                "excessive evaluation output"
            );
            ensure!(
                !data.windows(7).any(|s| s == b"PRIVATE"),
                "temporary credential leaked"
            );
        }
        Ok(Measurement {
            output: std::process::Output {
                status,
                stdout,
                stderr,
            },
            usage,
        })
    }
}

#[cfg(unix)]
#[test]
fn closing_the_pipes_early_does_not_disable_the_deadline() {
    let runner = Runner {
        bin: "/bin/sh".into(),
        home: tempfile::tempdir().unwrap(),
    };
    assert!(
        matches!(runner.bounded(runner.command().args(["-c", "exec >/dev/null 2>&1; exec /bin/sleep 3"]),None,1),
        Err(e) if e.to_string().contains("evaluation timed out"))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn reaps_only_the_requested_child_and_preserves_status() {
    let runner = Runner {
        bin: "/bin/sh".into(),
        home: tempfile::tempdir().unwrap(),
    };
    let m = runner
        .measured(
            runner
                .command()
                .args(["-c", "printf x; printf y >&2; exit 23"]),
            None,
            2,
        )
        .unwrap();
    assert_eq!(m.output.status.code(), Some(23));
    assert_eq!(m.output.stdout, b"x");
    assert_eq!(m.output.stderr, b"y");
    assert!(m.usage.unwrap().cpu_us > 0);
}
