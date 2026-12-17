//! Pipe lifetime is independent of blocking reads and writes. The supervisor
//! reaps the process even if the caller returns early or a decoder stalls.
use super::*;
use std::io::Read;
use std::process::{ChildStdin, ChildStdout, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

pub struct Worker {
    pub input: Option<ChildStdin>,
    pub output: Option<ChildStdout>,
    kill: SyncSender<()>,
    status: Receiver<std::io::Result<ExitStatus>>,
    err: Option<JoinHandle<Vec<u8>>>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.kill.try_send(());
    }
}
impl Worker {
    pub fn spawn(cmd: &mut Command, deadline: Instant) -> Result<Self> {
        ensure!(Instant::now() < deadline, "media time budget exceeded");
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take();
        let output = child.stdout.take();
        let mut stream = child.stderr.take().context("missing diagnostics")?;
        let err = thread::spawn(move || {
            let mut buf = vec![];
            let _ = stream.by_ref().take(4096).read_to_end(&mut buf);
            let _ = std::io::copy(&mut stream, &mut std::io::sink());
            buf
        });
        let (kill, rx) = mpsc::sync_channel(1);
        let (tx, status) = mpsc::sync_channel(1);
        thread::spawn(move || {
            loop {
                match child.try_wait() {
                    Ok(Some(s)) => {
                        let _ = tx.send(Ok(s));
                        break;
                    }
                    Ok(None)
                        if Instant::now() < deadline
                            && matches!(
                                rx.recv_timeout(Duration::from_millis(10)),
                                Err(mpsc::RecvTimeoutError::Timeout)
                            ) => {}
                    _ => {
                        let _ = child.kill();
                        let _ = tx.send(child.wait());
                        break;
                    }
                }
            }
        });
        Ok(Self {
            input,
            output,
            kill,
            status,
            err: Some(err),
        })
    }
    pub fn send(&mut self, bytes: &[u8]) -> bool {
        if self
            .input
            .as_mut()
            .is_some_and(|p| p.write_all(bytes).is_ok())
        {
            true
        } else {
            self.input.take();
            false
        }
    }
    pub fn finish(mut self) -> Result<(bool, Vec<u8>)> {
        self.input.take();
        self.output.take();
        let status = self.status.recv()??;
        Ok((
            status.success(),
            self.err.take().unwrap().join().unwrap_or_default(),
        ))
    }
}
pub fn run(cmd: &mut Command, limit: usize, deadline: Instant, input: &[u8]) -> Result<Vec<u8>> {
    let mut worker = Worker::spawn(cmd, deadline)?;
    if !input.is_empty() {
        ensure!(worker.send(input), "decoder closed input");
    }
    worker.input.take();
    let mut data = vec![];
    worker
        .output
        .take()
        .unwrap()
        .take(limit as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= limit, "decoder output exceeded limit");
    ensure!(worker.finish()?.0, "media decoding failed");
    Ok(data)
}
pub fn transfer(
    reader: impl Read + Send + 'static,
    deadline: Instant,
    mut feed: impl FnMut(&[u8]) -> bool,
    prefix: &[u8],
) -> Result<bool> {
    let (tx, rx) = mpsc::sync_channel(2);
    thread::spawn(move || {
        let mut input = reader;
        loop {
            let mut block = vec![0; 65536];
            let msg = input.read(&mut block).map(|n| {
                block.truncate(n);
                block
            });
            let stop = msg.as_ref().map_or(true, Vec::is_empty);
            if tx.send(msg).is_err() || stop {
                break;
            }
        }
    });
    let mut size = prefix.len();
    if size > 0 && !feed(prefix) {
        return Ok(false);
    }
    loop {
        let data = rx
            .recv_timeout(
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_secs(30)),
            )
            .context("media input stalled")??;
        if data.is_empty() {
            return Ok(true);
        }
        size += data.len();
        ensure!(size <= 128 * 1024 * 1024, "media input exceeds 128 MiB");
        if !feed(&data) {
            return Ok(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_forwards_detection_prefix_exactly_once_and_honors_decoder_stop() {
        let body = vec![2; 90_000];
        let mut received = vec![];
        let active = transfer(
            std::io::Cursor::new(body.clone()),
            after(3),
            |bytes| {
                received.extend_from_slice(bytes);
                true
            },
            &[0, 1],
        )
        .unwrap();
        assert!(active);
        assert_eq!(&received[..2], &[0, 1]);
        assert_eq!(received[2..], body);
        let mut calls = 0;
        let active = transfer(
            std::io::Cursor::new(body),
            after(3),
            |_| {
                calls += 1;
                false
            },
            &[],
        )
        .unwrap();
        assert!(!active);
        assert_eq!(calls, 1);
    }

    #[test]
    fn an_interrupted_input_is_not_a_successful_short_video() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::UnexpectedEof.into())
            }
        }
        let mut received = 0;
        let reader = std::io::Cursor::new([1, 2, 3]).chain(Broken);
        let result = transfer(
            reader,
            after(3),
            |b| {
                received += b.len();
                true
            },
            &[],
        );
        assert_eq!(received, 3);
        assert!(result.is_err());
    }
}
