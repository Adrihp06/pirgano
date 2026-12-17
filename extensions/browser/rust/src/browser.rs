use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tempfile::TempDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CdpError {
    Timeout,
    Closed,
    Protocol,
    Command,
}

impl std::fmt::Display for CdpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CdpError::Timeout => f.write_str("browser timeout"),
            CdpError::Closed => f.write_str("browser connection closed"),
            CdpError::Protocol => f.write_str("browser protocol error"),
            CdpError::Command => f.write_str("browser command failed"),
        }
    }
}

pub struct CdpConnection {
    writer: Option<File>,
    rx: mpsc::Receiver<Vec<u8>>,
    reader: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    next_id: u64,
}

impl CdpConnection {
    fn from_files(writer: File, reader_file: File) -> Self {
        let (tx, rx) = mpsc::sync_channel(64);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let reader = thread::spawn(move || {
            let fd = reader_file.as_raw_fd();
            let mut acc: Vec<u8> = Vec::new();
            loop {
                if stop_thread.load(Ordering::Relaxed) {
                    break;
                }
                let mut pfd = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                let ready = unsafe { libc::poll(&mut pfd, 1, 50) };
                if ready < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                if ready == 0 {
                    continue;
                }
                let mut buf = [0u8; 65536];
                let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
                if n < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted
                        || err.kind() == io::ErrorKind::WouldBlock
                    {
                        continue;
                    }
                    break;
                }
                if n == 0 {
                    break;
                }
                // Bound the CDP queue and each NUL-delimited message. Fail closed
                // if the renderer outruns the consumer, including during shutdown.
                for part in buf[..n as usize].split_inclusive(|b| *b == 0) {
                    if acc.len() + part.len() > 16 * 1024 * 1024 {
                        return;
                    }
                    acc.extend_from_slice(part);
                    if part.last() == Some(&0) {
                        acc.pop();
                        if tx.try_send(std::mem::take(&mut acc)).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        Self {
            writer: Some(writer),
            rx,
            reader: Some(reader),
            stop,
            next_id: 0,
        }
    }

    pub fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn send(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<u64, CdpError> {
        let id = self.next_id();
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        self.send_value(&message)?;
        Ok(id)
    }

    pub fn send_value(&mut self, message: &Value) -> Result<(), CdpError> {
        let mut bytes = serde_json::to_vec(message).map_err(|_| CdpError::Protocol)?;
        bytes.push(0);
        let writer = self.writer.as_mut().ok_or(CdpError::Closed)?;
        writer.write_all(&bytes).map_err(|_| CdpError::Closed)?;
        writer.flush().map_err(|_| CdpError::Closed)
    }

    pub fn send_now(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<(), CdpError> {
        let id = self.next_id();
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        self.send_value(&message)
    }

    pub fn recv(&mut self, deadline: Instant) -> Result<Value, CdpError> {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(CdpError::Timeout)?;
        if remaining.is_zero() {
            return Err(CdpError::Timeout);
        }
        match self.rx.recv_timeout(remaining) {
            Ok(message) => serde_json::from_slice(&message).map_err(|_| CdpError::Protocol),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(CdpError::Timeout),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(CdpError::Closed),
        }
    }

    pub fn pump(&mut self, timeout: Duration) -> Option<Result<Value, CdpError>> {
        match self.rx.recv_timeout(timeout) {
            Ok(message) => Some(serde_json::from_slice(&message).map_err(|_| CdpError::Protocol)),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => Some(Err(CdpError::Closed)),
        }
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.writer.take();
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CdpConnection {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub struct BrowserProcess {
    child: Child,
    tempdir: TempDir,
    pub cdp: CdpConnection,
    closed: bool,
}

fn make_pipe() -> io::Result<(RawFd, RawFd)> {
    let mut fds = [0 as RawFd; 2];
    let result = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((fds[0], fds[1]))
}

fn resolve_unshare() -> Result<PathBuf, String> {
    for candidate in ["/usr/bin/unshare", "/bin/unshare"] {
        let path = Path::new(candidate);
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("unshare");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err("unshare not found".to_string())
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_file()
        && path
            .metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

pub fn discover_chromium() -> Result<PathBuf, String> {
    if let Some(value) = std::env::var_os("PIRGANO_BROWSER_CHROMIUM")
        && !value.is_empty()
    {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return Ok(path);
        }
        if let Ok(cwd) = std::env::current_dir() {
            let joined = cwd.join(&path);
            if joined.exists() {
                return Ok(joined);
            }
        }
        return Ok(path);
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for name in [
            "chromium",
            "chromium-browser",
            "google-chrome",
            "google-chrome-stable",
        ] {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join(name);
                if is_executable(&candidate) {
                    return Ok(candidate);
                }
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let root = PathBuf::from(home).join(".cache/ms-playwright");
        if let Ok(entries) = std::fs::read_dir(&root) {
            let mut dirs: Vec<PathBuf> = entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("chromium-"))
                })
                .collect();
            dirs.sort();
            for dir in dirs.into_iter().rev() {
                for relative in [
                    "chrome-linux64/chrome",
                    "chrome-linux/chrome",
                    "chrome-linux/headless_shell",
                ] {
                    let candidate = dir.join(relative);
                    if is_executable(&candidate) {
                        return Ok(candidate);
                    }
                }
            }
        }
    }
    Err("Chromium not found; set PIRGANO_BROWSER_CHROMIUM".to_string())
}

fn chromium_args(user_data_dir: &Path) -> Vec<OsString> {
    let disabled = [
        "AvoidUnnecessaryBeforeUnloadCheckSync",
        "BoundaryEventDispatchTracksNodeRemoval",
        "DestroyProfileOnBrowserClose",
        "DialMediaRouteProvider",
        "GlobalMediaControls",
        "HttpsUpgrades",
        "LensOverlay",
        "MediaRouter",
        "PaintHolding",
        "ThirdPartyStoragePartitioning",
        "Translate",
        "AutoDeElevate",
        "RenderDocument",
        "OptimizationHints",
    ]
    .join(",");
    [
        "--disable-field-trial-config".to_string(),
        "--disable-background-networking".to_string(),
        "--disable-background-timer-throttling".to_string(),
        "--disable-backgrounding-occluded-windows".to_string(),
        "--disable-back-forward-cache".to_string(),
        "--disable-breakpad".to_string(),
        "--disable-client-side-phishing-detection".to_string(),
        "--disable-component-extensions-with-background-pages".to_string(),
        "--disable-component-update".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-default-apps".to_string(),
        "--disable-dev-shm-usage".to_string(),
        "--disable-extensions".to_string(),
        format!("--disable-features={disabled}"),
        "--allow-pre-commit-input".to_string(),
        "--disable-hang-monitor".to_string(),
        "--disable-ipc-flooding-protection".to_string(),
        "--disable-prompt-on-repost".to_string(),
        "--disable-renderer-backgrounding".to_string(),
        "--force-color-profile=srgb".to_string(),
        "--metrics-recording-only".to_string(),
        "--no-first-run".to_string(),
        "--password-store=basic".to_string(),
        "--use-mock-keychain".to_string(),
        "--no-service-autorun".to_string(),
        "--export-tagged-pdf".to_string(),
        "--disable-search-engine-choice-screen".to_string(),
        "--disable-sync".to_string(),
        "--disable-infobars".to_string(),
        "--enable-automation".to_string(),
        "--enable-unsafe-swiftshader".to_string(),
        "--headless".to_string(),
        "--hide-scrollbars".to_string(),
        "--mute-audio".to_string(),
        "--js-flags=--max-old-space-size=256".to_string(),
        "--remote-debugging-pipe".to_string(),
        "--no-startup-window".to_string(),
        format!("--user-data-dir={}", user_data_dir.display()),
    ]
    .into_iter()
    .map(OsString::from)
    .collect()
}

impl BrowserProcess {
    pub fn launch(chromium: &Path) -> Result<Self, String> {
        let unshare = resolve_unshare()?;
        let tempdir = tempfile::Builder::new()
            .prefix("pirgano-browser-")
            .tempdir()
            .map_err(|e| format!("cannot create profile directory: {e}"))?;
        let (to_child_read, to_child_write) =
            make_pipe().map_err(|e| format!("cannot create pipe: {e}"))?;
        let (from_child_read, from_child_write) = match make_pipe() {
            Ok(pair) => pair,
            Err(e) => {
                unsafe {
                    libc::close(to_child_read);
                    libc::close(to_child_write);
                }
                return Err(format!("cannot create pipe: {e}"));
            }
        };

        let mut command = Command::new(&unshare);
        command
            .arg("--user")
            .arg("--map-current-user")
            .arg("--net")
            .arg("--")
            .arg(chromium);
        for arg in chromium_args(tempdir.path()) {
            command.arg(arg);
        }
        let home = std::env::var_os("HOME").unwrap_or_else(|| OsString::from("/nonexistent"));
        command
            .env_clear()
            .env("PATH", "/bin:/usr/bin")
            .env("HOME", home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);

        let child_read = to_child_read;
        let child_write = from_child_write;
        let all_fds = [
            to_child_read,
            to_child_write,
            from_child_read,
            from_child_write,
        ];
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(child_read, 3) < 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::dup2(child_write, 4) < 0 {
                    return Err(io::Error::last_os_error());
                }
                for fd in [3, 4] {
                    if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                for fd in all_fds {
                    if fd != 3 && fd != 4 {
                        libc::close(fd);
                    }
                }
                Ok(())
            });
        }

        let child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                for fd in all_fds {
                    unsafe {
                        libc::close(fd);
                    }
                }
                return Err(format!("cannot launch unshare: {e}"));
            }
        };

        unsafe {
            libc::close(to_child_read);
            libc::close(from_child_write);
        }
        let writer = unsafe { File::from_raw_fd(to_child_write) };
        let reader = unsafe { File::from_raw_fd(from_child_read) };
        let cdp = CdpConnection::from_files(writer, reader);
        Ok(Self {
            child,
            tempdir,
            cdp,
            closed: false,
        })
    }

    fn kill_group(&mut self) {
        let pid = self.child.id() as i32;
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }

    pub fn profile_dir(&self) -> &Path {
        self.tempdir.path()
    }

    pub fn close_gracefully(&mut self) {
        if self.closed {
            return;
        }
        let _ = self.cdp.send_now("Browser.close", json!({}), None);
        let start = Instant::now();
        let mut exited = false;
        while start.elapsed() < Duration::from_millis(500) {
            match self.child.try_wait() {
                Ok(Some(_)) => {
                    exited = true;
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
        self.kill_group();
        if !exited {
            let _ = self.child.wait();
        }
        self.cdp.shutdown();
        self.closed = true;
    }

    pub fn kill(&mut self) {
        if self.closed {
            return;
        }
        self.kill_group();
        let _ = self.child.wait();
        self.cdp.shutdown();
        self.closed = true;
    }
}

impl Drop for BrowserProcess {
    fn drop(&mut self) {
        if !self.closed {
            self.kill();
        }
    }
}

pub fn check_startup(chromium: &Path) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut browser = BrowserProcess::launch(chromium)?;
    let id = browser
        .cdp
        .send("Browser.getVersion", json!({}), None)
        .map_err(|e| format!("browser handshake failed: {e}"))?;
    loop {
        match browser.cdp.recv(deadline) {
            Ok(message) => {
                if message.get("id").and_then(Value::as_u64) == Some(id) {
                    if message.get("error").is_some() {
                        browser.close_gracefully();
                        return Err("browser handshake failed: command error".to_string());
                    }
                    browser.close_gracefully();
                    return Ok(());
                }
            }
            Err(CdpError::Timeout) => {
                browser.kill();
                return Err("browser handshake timed out".to_string());
            }
            Err(e) => {
                browser.kill();
                return Err(format!("browser handshake failed: {e}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_flags_keep_sandbox_and_isolated_http() {
        let args = chromium_args(Path::new("/tmp/pirgano-browser-test"));
        let text: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert!(!text.iter().any(|a| a == "--no-sandbox"));
        assert!(text.iter().any(|a| a == "--remote-debugging-pipe"));
        assert!(
            text.iter()
                .any(|a| a == "--js-flags=--max-old-space-size=256")
        );
        assert!(text.iter().any(|a| a == "--headless"));
    }
}
