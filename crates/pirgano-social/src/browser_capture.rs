//! One bounded, authenticated loopback session. The user selects and confirms the tab.
use anyhow::{Result, bail, ensure};
use std::{
    io::{IsTerminal, Read, Write},
    net::{TcpListener, TcpStream},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

struct Session {
    host: String,
    token: String,
    page: String,
    frame: &'static str,
    sequence: usize,
    bytes: usize,
    idle: Instant,
}
impl Session {
    fn reply(&self, stream: &mut TcpStream, code: u16, body: &str) -> std::io::Result<()> {
        write!(
            stream,
            "HTTP/1.1 {code} Response\r\nConnection: close\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; frame-src {}; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\r\n{body}",
            body.len(),
            self.frame
        )
    }
    fn request(
        &mut self,
        stream: &mut TcpStream,
        feed: &mut impl FnMut(&[u8]) -> Result<bool>,
    ) -> Result<(u16, bool)> {
        let mut buf = Vec::new();
        let until = Instant::now() + Duration::from_secs(5);
        let mut chunk = [0; 8192];
        loop {
            if buf.len() > 16384 || Instant::now() > until {
                return Ok((400, false));
            }
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                return Ok((400, false));
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(4).any(|p| p == b"\r\n\r\n") {
                break;
            }
        }
        let mut headers = [httparse::EMPTY_HEADER; 48];
        let mut req = httparse::Request::new(&mut headers);
        let Ok(httparse::Status::Complete(offset)) = req.parse(&buf) else {
            return Ok((400, false));
        };
        let header = |key: &str| {
            let mut it = req
                .headers
                .iter()
                .filter(|h| h.name.eq_ignore_ascii_case(key));
            let v = it.next()?.value;
            if it.next().is_some() {
                None
            } else {
                std::str::from_utf8(v).ok()
            }
        };
        if header("Host") != Some(&self.host) {
            return Ok((403, false));
        }
        let path = req.path.unwrap_or("");
        if req.method == Some("GET") && path == "/" {
            return Ok((200, false));
        }
        if req.method != Some("POST")
            || header("Origin") != Some(&format!("http://{}", self.host))
            || !bool::from(
                header("X-Session")
                    .unwrap_or_default()
                    .as_bytes()
                    .ct_eq(self.token.as_bytes()),
            )
        {
            return Ok((403, false));
        }
        if path == "/cancel" {
            self.bytes = 0;
            return Ok((204, true));
        }
        if path == "/finish" && self.bytes > 0 {
            return Ok((204, true));
        }
        if path != format!("/chunk/{}", self.sequence)
            || req
                .headers
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case("transfer-encoding"))
        {
            return Ok((400, false));
        }
        let Some(size) = header("Content-Length").and_then(|n| n.parse::<usize>().ok()) else {
            return Ok((400, false));
        };
        if !(1..=4 * 1024 * 1024).contains(&size) || self.bytes + size > 128 * 1024 * 1024 {
            return Ok((413, true));
        }
        let mut packet = buf.split_off(offset);
        if packet.len() > size {
            return Ok((400, true));
        }
        while packet.len() < size {
            if Instant::now() > until {
                return Ok((408, true));
            }
            let remain = (size - packet.len()).min(chunk.len());
            let n = stream.read(&mut chunk[..remain])?;
            if n == 0 {
                return Ok((400, true));
            }
            packet.extend_from_slice(&chunk[..n]);
        }
        if self.bytes == 0 && !packet.starts_with(b"\x1aE\xdf\xa3") {
            return Ok((400, true));
        }
        self.sequence += 1;
        self.bytes += size;
        self.idle = Instant::now() + Duration::from_secs(30);
        if !feed(&packet)? {
            return Ok((205, true));
        }
        Ok((204, false))
    }
}
#[cfg(windows)]
fn launch(link: &str) -> bool {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

    let url = link.encode_utf16().chain([0]).collect::<Vec<_>>();
    // SAFETY: the session constructs a loopback URL and keeps its terminated
    // UTF-16 buffer alive for the call. All optional pointers are null.
    // Balance only successful COM initializations on this same thread.
    let result = unsafe {
        let initialized = CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
        let status = ShellExecuteW(
            null_mut(),
            null(),
            url.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
        if initialized >= 0 {
            CoUninitialize();
        }
        status
    };
    result as isize > 32
}

#[cfg(not(windows))]
fn launch(link: &str) -> bool {
    use std::process::{Command, Stdio};
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let Ok(opener) = crate::adapters::tool(opener) else {
        return false;
    };
    let Ok(mut child) = Command::new(opener)
        .arg(link)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    // On headless systems xdg-open can exist but fail immediately. Detect
    // that case without waiting for launchers that stay alive with the tab.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait().is_ok_and(|s| s.success()));
    });
    match rx.recv_timeout(Duration::from_millis(250)) {
        Ok(opened) => opened,
        Err(e) => e == std::sync::mpsc::RecvTimeoutError::Timeout,
    }
}

pub fn capture(
    platform: &str,
    post_id: &str,
    audio: bool,
    visual: bool,
    mut feed: impl FnMut(&[u8]) -> Result<bool>,
) -> Result<()> {
    let youtube = platform == "youtube";
    ensure!(
        if youtube {
            post_id.len() == 11
                && post_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        } else {
            platform == "tiktok"
                && (1..=24).contains(&post_id.len())
                && post_id.bytes().all(|b| b.is_ascii_digit())
        },
        "invalid player identity"
    );
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let mut session = Session {
        host: listener.local_addr()?.to_string(),
        token: hex::encode(rand::random::<[u8; 32]>()),
        page: include_str!("../../../extensions/social/capture.html")
            .replace("__POST__", post_id)
            .replace("__AUDIO__", &audio.to_string())
            .replace("__VISUAL__", &visual.to_string())
            .replace("__YOUTUBE__", &youtube.to_string()),
        frame: if youtube {
            "'none'"
        } else {
            "https://www.tiktok.com"
        },
        sequence: 0,
        bytes: 0,
        idle: Instant::now() + Duration::from_secs(120),
    };
    let link = format!("http://{}/#{}", session.host, session.token);
    if !launch(&link) {
        if std::io::stderr().is_terminal() {
            eprintln!("Open this private session in Chromium: {link}");
        } else {
            bail!("open a desktop browser for interactive capture")
        }
    }
    let deadline = Instant::now() + Duration::from_secs(1050);
    while Instant::now() < deadline.min(session.idle) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                stream.set_write_timeout(Some(Duration::from_secs(5)))?;
                let (code, done) = session.request(&mut stream, &mut feed)?;
                let _ = session.reply(
                    &mut stream,
                    code,
                    if code == 200 { &session.page } else { "" },
                );
                if done {
                    ensure!(
                        code < 300 && session.bytes > 0,
                        "invalid or cancelled browser capture"
                    );
                    return Ok(());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(15))
            }
            Err(e) => return Err(e.into()),
        }
    }
    bail!("browser capture timed out")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loopback_rejects_foreign_or_replayed_packets() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let host = listener.local_addr()?.to_string();
        let mut session = Session {
            host: host.clone(),
            page: String::new(),
            token: "secret".into(),
            frame: "'none'",
            sequence: 0,
            bytes: 0,
            idle: Instant::now(),
        };
        let mut received = Vec::new();
        let mut send = |path: &str, origin: &str, key: &str| -> Result<(u16, bool)> {
            let mut client = TcpStream::connect(&host)?;
            write!(
                client,
                "POST {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{origin}\r\nX-Session: {key}\r\nContent-Length: 4\r\n\r\n"
            )?;
            client.write_all(b"\x1aE\xdf\xa3")?;
            let (mut server, _) = listener.accept()?;
            session.request(&mut server, &mut |packet| {
                received.extend_from_slice(packet);
                Ok(true)
            })
        };
        assert_eq!(send("/chunk/0", "example.org", "secret")?, (403, false));
        assert_eq!(send("/chunk/0", &host, "bad")?, (403, false));
        assert_eq!(send("/chunk/0", &host, "secret")?, (204, false));
        assert_eq!(send("/chunk/0", &host, "secret")?, (400, false));
        assert_eq!(send("/finish", &host, "secret")?, (204, true));
        assert_eq!(received, b"\x1aE\xdf\xa3");
        Ok(())
    }
}
