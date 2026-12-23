use crate::policy::{
    MAX_BODY_BYTES, MAX_CONCURRENT, MAX_RENDER_SECS, Origin, constant_time_eq, origin_of,
    validate_token,
};
use crate::render::{BrowserRenderer, RendererError};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub trait Renderer: Send + Sync {
    fn render(
        &self,
        url: &str,
        origins: &HashSet<Origin>,
        seconds: f64,
    ) -> Result<String, RendererError>;

    fn render_public(
        &self,
        _url: &str,
        _origins: &HashSet<Origin>,
        _seconds: f64,
    ) -> Result<String, RendererError> {
        Err(RendererError::Failed)
    }
}

impl Renderer for BrowserRenderer {
    fn render(
        &self,
        url: &str,
        origins: &HashSet<Origin>,
        seconds: f64,
    ) -> Result<String, RendererError> {
        BrowserRenderer::render(self, url, origins, seconds)
    }

    fn render_public(
        &self,
        url: &str,
        origins: &HashSet<Origin>,
        seconds: f64,
    ) -> Result<String, RendererError> {
        BrowserRenderer::render_public(self, url, origins, seconds)
    }
}

pub struct ServerConfig {
    pub port: u16,
    pub token: String,
    pub origins: HashSet<Origin>,
}

struct Slots {
    max: usize,
    used: AtomicUsize,
}

impl Slots {
    fn new(max: usize) -> Self {
        Self {
            max,
            used: AtomicUsize::new(0),
        }
    }

    fn try_acquire(self: &Arc<Self>) -> Option<SlotGuard> {
        let mut current = self.used.load(Ordering::Acquire);
        loop {
            if current >= self.max {
                return None;
            }
            match self.used.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(SlotGuard {
                        slots: Arc::clone(self),
                    });
                }
                Err(actual) => current = actual,
            }
        }
    }
}

struct SlotGuard {
    slots: Arc<Slots>,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        self.slots.used.fetch_sub(1, Ordering::AcqRel);
    }
}

struct ServerState {
    token: String,
    origins: HashSet<Origin>,
    renderer: Arc<dyn Renderer>,
    slots: Arc<Slots>,
    connections: Arc<Slots>,
}

pub struct Server {
    listener: TcpListener,
    state: Arc<ServerState>,
}

pub struct RunningServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl RunningServer {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn shutdown(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Server {
    pub fn bind(config: ServerConfig, renderer: Arc<dyn Renderer>) -> Result<Self, String> {
        validate_token(&config.token)?;
        let listener = TcpListener::bind(("127.0.0.1", config.port))
            .map_err(|e| format!("cannot bind 127.0.0.1:{}: {e}", config.port))?;
        Ok(Self {
            listener,
            state: Arc::new(ServerState {
                token: config.token,
                origins: config.origins,
                renderer,
                slots: Arc::new(Slots::new(MAX_CONCURRENT)),
                connections: Arc::new(Slots::new(16)),
            }),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn serve(self) -> io::Result<()> {
        let stop = Arc::new(AtomicBool::new(false));
        self.serve_until(stop)
    }

    pub fn spawn(self) -> io::Result<RunningServer> {
        let addr = self.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let join = thread::spawn(move || {
            let _ = self.serve_until(stop_thread);
        });
        Ok(RunningServer {
            addr,
            stop,
            join: Some(join),
        })
    }

    fn serve_until(self, stop: Arc<AtomicBool>) -> io::Result<()> {
        self.listener.set_nonblocking(true)?;
        while !stop.load(Ordering::Relaxed) {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let Some(connection) = self.state.connections.try_acquire() else {
                        drop(stream);
                        continue;
                    };
                    let state = Arc::clone(&self.state);
                    thread::spawn(move || {
                        let _connection = connection;
                        if handle_connection(stream, state).is_err() {
                            eprintln!("request failed: IoError");
                        }
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    eprintln!("request failed: IoError");
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
        Ok(())
    }
}

fn read_limited_line<R: BufRead>(reader: &mut R, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if out.is_empty() {
                return Ok(None);
            }
            return Ok(Some(out));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if out.len() + pos + 1 > limit {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
            }
            out.extend_from_slice(&available[..=pos]);
            reader.consume(pos + 1);
            return Ok(Some(out));
        }
        if out.len() + available.len() > limit {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
        }
        out.extend_from_slice(available);
        let n = available.len();
        reader.consume(n);
    }
}

fn trim_crlf(line: &[u8]) -> &[u8] {
    let mut end = line.len();
    while end > 0 && (line[end - 1] == b'\n' || line[end - 1] == b'\r') {
        end -= 1;
    }
    &line[..end]
}

struct RequestHeaders {
    pairs: Vec<(String, String)>,
}

impl RequestHeaders {
    fn get(&self, name: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn has(&self, name: &str) -> bool {
        self.pairs.iter().any(|(n, _)| n == name)
    }
}

fn is_json_content_type(value: Option<&str>) -> bool {
    match value {
        Some(value) => value
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("application/json"),
        None => false,
    }
}

enum TimeoutParse {
    Seconds(f64),
    Bad,
}

fn parse_timeout_ms(value: &Value) -> TimeoutParse {
    let ms = match value {
        Value::Number(number) => match number.as_f64() {
            Some(v) => v,
            None => return TimeoutParse::Bad,
        },
        Value::String(text) => match text.trim().parse::<f64>() {
            Ok(v) => v,
            Err(_) => return TimeoutParse::Bad,
        },
        Value::Bool(_) => 0.0,
        _ => return TimeoutParse::Bad,
    };
    let seconds = (1.0f64).max(ms / 1000.0).min(MAX_RENDER_SECS);
    TimeoutParse::Seconds(seconds)
}

fn reply(stream: &mut TcpStream, status: u16, payload: Value) -> io::Result<()> {
    reply_policy(stream, status, payload, false)
}

fn reply_policy(
    stream: &mut TcpStream,
    status: u16,
    payload: Value,
    public: bool,
) -> io::Result<()> {
    let body = serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        415 => "Unsupported Media Type",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Error",
    };
    let policy = if public {
        "X-Pirgano-Render-Policy: public-document-v1\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{policy}Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}

type Request = (String, String, RequestHeaders, Vec<u8>);

fn read_request(stream: TcpStream) -> io::Result<Option<Request>> {
    let mut reader_stream = stream.try_clone()?;
    let mut reader = BufReader::new(&mut reader_stream);
    let Some(request_line) = read_limited_line(&mut reader, 8192)? else {
        return Ok(None);
    };
    let request_line = trim_crlf(&request_line);
    let request_line = std::str::from_utf8(request_line)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad request"))?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    let version = parts.next().unwrap_or("");
    if method.is_empty() || target.is_empty() || !version.starts_with("HTTP/") {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad request"));
    }
    let mut pairs = Vec::new();
    let mut header_bytes = 0usize;
    loop {
        let Some(line) = read_limited_line(&mut reader, 65536)? else {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated headers",
            ));
        };
        header_bytes += line.len();
        if header_bytes > 65536 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "headers too large",
            ));
        }
        let line = trim_crlf(&line);
        if line.is_empty() {
            break;
        }
        let text = std::str::from_utf8(line)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad header"))?;
        let (name, value) = text
            .split_once(':')
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad header"))?;
        pairs.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    let headers = RequestHeaders { pairs };
    let length = match headers.get("content-length") {
        Some(value) => match value.trim().parse::<i64>() {
            Ok(length) if length > 0 && length as usize <= MAX_BODY_BYTES => length as usize,
            _ => {
                let mut stream = stream;
                let _ = reply(&mut stream, 400, json!({"error": "bad request"}));
                return Ok(None);
            }
        },
        None => {
            let mut stream = stream;
            let _ = reply(&mut stream, 400, json!({"error": "bad request"}));
            return Ok(None);
        }
    };
    let mut body = vec![0u8; length];
    if reader.read_exact(&mut body).is_err() {
        let mut stream = stream;
        let _ = reply(&mut stream, 400, json!({"error": "bad request"}));
        return Ok(None);
    }
    Ok(Some((method, target, headers, body)))
}

fn handle_connection(mut stream: TcpStream, state: Arc<ServerState>) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Some((method, target, headers, body)) = read_request(stream.try_clone()?)? else {
        return Ok(());
    };
    if method != "POST" {
        reply(&mut stream, 405, json!({"error": "method not allowed"}))?;
        return Ok(());
    }
    let port = stream.local_addr()?.port();
    let host_ok = headers.get("host").is_some_and(|host| {
        host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
    });
    if !host_ok || headers.has("origin") {
        reply(&mut stream, 403, json!({"error": "forbidden"}))?;
        return Ok(());
    }
    let expected_path = format!("/render/{}", state.token);
    let public = constant_time_eq(
        target.as_bytes(),
        format!("/document-render/{}", state.token).as_bytes(),
    );
    if !public && !constant_time_eq(target.as_bytes(), expected_path.as_bytes()) {
        reply(&mut stream, 404, json!({"error": "not found"}))?;
        return Ok(());
    }
    if !is_json_content_type(headers.get("content-type")) {
        reply(
            &mut stream,
            415,
            json!({"error": "expected application/json"}),
        )?;
        return Ok(());
    }

    let payload: Value = match serde_json::from_slice(&body) {
        Ok(payload) => payload,
        Err(_) => {
            reply(&mut stream, 400, json!({"error": "bad request"}))?;
            return Ok(());
        }
    };
    let Some(object) = payload.as_object() else {
        reply(&mut stream, 400, json!({"error": "bad request"}))?;
        return Ok(());
    };
    let Some(url) = object.get("url").and_then(Value::as_str) else {
        reply(&mut stream, 400, json!({"error": "bad request"}))?;
        return Ok(());
    };
    let url = url.to_string();
    let seconds = match object.get("timeout_ms") {
        None => MAX_RENDER_SECS,
        Some(value) => match parse_timeout_ms(value) {
            TimeoutParse::Seconds(seconds) => seconds,
            TimeoutParse::Bad => {
                reply(&mut stream, 400, json!({"error": "bad request"}))?;
                return Ok(());
            }
        },
    };
    let allowed = origin_of(&url)
        .ok()
        .is_some_and(|origin| state.origins.contains(&origin));
    if !allowed {
        reply(&mut stream, 403, json!({"error": "origin not allowed"}))?;
        return Ok(());
    }
    let Some(slot) = state.slots.try_acquire() else {
        reply(&mut stream, 503, json!({"error": "busy"}))?;
        return Ok(());
    };
    let result = if public {
        state.renderer.render_public(&url, &state.origins, seconds)
    } else {
        state.renderer.render(&url, &state.origins, seconds)
    };
    drop(slot);
    match result {
        Ok(html) => {
            reply_policy(&mut stream, 200, json!({"html": html}), public)?;
        }
        Err(error) => {
            eprintln!("render failed: {error}");
            let status = match error {
                RendererError::Timeout => 504,
                RendererError::Failed => 502,
            };
            reply(&mut stream, status, json!({"error": "render failed"}))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::parse_allowlist;
    use std::sync::Mutex;
    use std::time::Instant;

    type Counter = Arc<Mutex<usize>>;
    type RenderFn = dyn Fn(&str, f64) -> Result<String, RendererError> + Send + Sync;
    type SeenRequest = (String, Vec<(String, String)>);
    struct MockRenderer {
        calls: Mutex<Vec<(String, f64)>>,
        block: Option<(Counter, Counter)>,
        result: Box<RenderFn>,
    }

    impl Renderer for MockRenderer {
        fn render(
            &self,
            url: &str,
            _origins: &HashSet<Origin>,
            seconds: f64,
        ) -> Result<String, RendererError> {
            self.calls.lock().unwrap().push((url.to_string(), seconds));
            if let Some((started, release)) = &self.block {
                *started.lock().unwrap() += 1;
                while *release.lock().unwrap() == 0 {
                    thread::sleep(Duration::from_millis(5));
                }
            }
            (self.result)(url, seconds)
        }
    }

    struct Fixture {
        server: Option<RunningServer>,
        seen: Arc<Mutex<Vec<SeenRequest>>>,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(server) = self.server.take() {
                server.shutdown();
            }
        }
    }

    fn fixture() -> (Fixture, String) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let seen_thread = seen.clone();
        let stop_thread = stop.clone();
        thread::spawn(move || {
            let listener = TcpListener::bind(addr).unwrap();
            listener.set_nonblocking(true).unwrap();
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let seen = seen_thread.clone();
                        thread::spawn(move || {
                            let mut raw = Vec::new();
                            let mut buf = [0u8; 4096];
                            loop {
                                let n = match stream.read(&mut buf) {
                                    Ok(0) => break,
                                    Ok(n) => n,
                                    Err(_) => break,
                                };
                                raw.extend_from_slice(&buf[..n]);
                                if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                                    break;
                                }
                            }
                            let text = String::from_utf8_lossy(&raw).to_string();
                            let mut lines = text.split("\r\n");
                            let request_line = lines.next().unwrap_or("");
                            let path = request_line
                                .split_whitespace()
                                .nth(1)
                                .unwrap_or("/")
                                .to_string();
                            let mut headers = Vec::new();
                            for line in lines {
                                if let Some((name, value)) = line.split_once(':') {
                                    headers.push((
                                        name.trim().to_ascii_lowercase(),
                                        value.trim().to_string(),
                                    ));
                                }
                            }
                            seen.lock().unwrap().push((path.clone(), headers));
                            let response = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 3\r\nConnection: close\r\n\r\n<p>";
                            let _ = stream.write_all(response);
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        let url = format!("http://{addr}");
        (
            Fixture {
                server: None,
                seen,
                stop,
            },
            url,
        )
    }

    fn start_server(
        origins: HashSet<Origin>,
        renderer: Arc<dyn Renderer>,
    ) -> (RunningServer, String) {
        let server = Server::bind(
            ServerConfig {
                port: 0,
                token: "test-token-0123456789".to_string(),
                origins,
            },
            renderer,
        )
        .unwrap();
        let running = server.spawn().unwrap();
        let base = format!("http://127.0.0.1:{}", running.addr().port());
        (running, base)
    }

    fn post(
        port: u16,
        path: &str,
        body: &[u8],
        headers: &[(&str, &str)],
        timeout: Duration,
    ) -> (u16, Value) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(timeout)).unwrap();
        stream.set_write_timeout(Some(timeout)).unwrap();
        let has_content_type = headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-type"));
        let has_host = headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("host"));
        let mut request = format!("POST {path} HTTP/1.1\r\n");
        if !has_host {
            request.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
        }
        if !has_content_type {
            request.push_str("Content-Type: application/json\r\n");
        }
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => raw.extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
        }
        let text = String::from_utf8_lossy(&raw).to_string();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, "{}"));
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }

    fn token_origin(url: &str) -> (HashSet<Origin>, String) {
        (parse_allowlist(url).unwrap(), url.to_string())
    }

    #[test]
    fn api_refuses_other_callers() {
        let (fixture, url) = fixture();
        let (origins, _) = token_origin(&url);
        let renderer = Arc::new(MockRenderer {
            calls: Mutex::new(Vec::new()),
            block: None,
            result: Box::new(|_, _| Ok("<p>x</p>".to_string())),
        });
        let (running, _base) = start_server(origins, renderer.clone());
        let port = running.addr().port();
        let token = "test-token-0123456789";
        let good = json!({"url": url}).to_string();
        assert_eq!(
            post(port, "/", good.as_bytes(), &[], Duration::from_secs(2)).0,
            404
        );
        assert_eq!(
            post(
                port,
                "/render/wrong-token-0123456",
                good.as_bytes(),
                &[],
                Duration::from_secs(2)
            )
            .0,
            404
        );
        assert_eq!(
            post(
                port,
                &format!("/render/{token}"),
                good.as_bytes(),
                &[("Origin", "https://evil.example")],
                Duration::from_secs(2)
            )
            .0,
            403
        );
        let (status, _) = {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream
                .write_all(
                    format!(
                        "POST /render/{token} HTTP/1.1\r\nHost: evil.example\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        good.len(),
                        good
                    )
                    .as_bytes(),
                )
                .unwrap();
            let mut raw = Vec::new();
            let _ = stream.read_to_end(&mut raw);
            let text = String::from_utf8_lossy(&raw).to_string();
            let status = text
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(0);
            (status, text)
        };
        assert_eq!(status, 403);
        let body = json!({"url": url}).to_string();
        let path = format!("/render/{token}");
        assert_eq!(
            post(
                port,
                &path,
                body.as_bytes(),
                &[("Content-Type", "text/plain")],
                Duration::from_secs(2)
            )
            .0,
            415
        );
        for bad in [
            b"not json".to_vec(),
            b"[]".to_vec(),
            b"{}".to_vec(),
            json!({"url": 1}).to_string().into_bytes(),
            json!({"url": url, "timeout_ms": "x"})
                .to_string()
                .into_bytes(),
            vec![b'x'; MAX_BODY_BYTES + 1],
        ] {
            let (status, _) = post(port, &path, &bad, &[], Duration::from_secs(2));
            assert_eq!(
                status,
                400,
                "{}",
                String::from_utf8_lossy(&bad[..bad.len().min(40)])
            );
        }
        assert!(renderer.calls.lock().unwrap().is_empty());
        assert!(fixture.seen.lock().unwrap().is_empty());
        assert_eq!(running.addr().ip().to_string(), "127.0.0.1");
    }

    #[test]
    fn api_clamps_timeout_and_returns_html() {
        let (_fixture, url) = fixture();
        let (origins, _) = token_origin(&url);
        let renderer = Arc::new(MockRenderer {
            calls: Mutex::new(Vec::new()),
            block: None,
            result: Box::new(|_, _| Ok("<p>ok</p>".to_string())),
        });
        let (running, _) = start_server(origins, renderer.clone());
        let port = running.addr().port();
        let path = "/render/test-token-0123456789";
        for (extra, _expected) in [
            ("", 8.5),
            (",\"timeout_ms\":9000", 8.5),
            (",\"timeout_ms\":500", 1.0),
            (",\"timeout_ms\":4000", 4.0),
            (",\"timeout_ms\":\"3000\"", 3.0),
        ] {
            let body = format!("{{\"url\":\"{url}\",\"block_media\":true{extra}}}");
            let (status, response) = post(port, path, body.as_bytes(), &[], Duration::from_secs(2));
            assert_eq!(status, 200, "{extra}");
            assert_eq!(response["html"], "<p>ok</p>");
        }
        let calls = renderer.calls.lock().unwrap();
        let seconds: Vec<f64> = calls.iter().map(|(_, s)| *s).collect();
        assert_eq!(seconds, vec![8.5, 8.5, 1.0, 4.0, 3.0]);
    }

    #[test]
    fn api_refuses_disallowed_origin_and_maps_render_failures() {
        let (_fixture, url) = fixture();
        let (origins, _) = token_origin(&url);
        let renderer = Arc::new(MockRenderer {
            calls: Mutex::new(Vec::new()),
            block: None,
            result: Box::new(|_, _| Err(RendererError::Timeout)),
        });
        let (running, _) = start_server(origins, renderer.clone());
        let port = running.addr().port();
        let path = "/render/test-token-0123456789";
        let body = json!({"url": "http://127.0.0.1:1/"}).to_string();
        let (status, response) = post(port, path, body.as_bytes(), &[], Duration::from_secs(2));
        assert_eq!(status, 403);
        assert_eq!(response["error"], "origin not allowed");
        let body = json!({"url": url}).to_string();
        let (status, response) = post(port, path, body.as_bytes(), &[], Duration::from_secs(2));
        assert_eq!(status, 504);
        assert_eq!(response["error"], "render failed");
    }

    #[test]
    fn concurrency_is_capped() {
        let (_fixture, url) = fixture();
        let (origins, _) = token_origin(&url);
        let started = Arc::new(Mutex::new(0usize));
        let release = Arc::new(Mutex::new(0usize));
        let renderer = Arc::new(MockRenderer {
            calls: Mutex::new(Vec::new()),
            block: Some((started.clone(), release.clone())),
            result: Box::new(|_, _| Ok("<p>x</p>".to_string())),
        });
        let (running, _) = start_server(origins, renderer);
        let port = running.addr().port();
        let path = "/render/test-token-0123456789";
        let body = format!("{{\"url\":\"{url}\"}}");
        let handlers: Vec<_> = (0..2)
            .map(|_| {
                let path = path.to_string();
                let body = body.clone();
                thread::spawn(move || {
                    post(port, &path, body.as_bytes(), &[], Duration::from_secs(2))
                })
            })
            .collect();
        let start = Instant::now();
        while *started.lock().unwrap() < 2 && start.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*started.lock().unwrap(), 2);
        let (status, response) = post(port, path, body.as_bytes(), &[], Duration::from_secs(2));
        assert_eq!(status, 503);
        assert_eq!(response["error"], "busy");
        *release.lock().unwrap() = 1;
        for handle in handlers {
            let (status, _) = handle.join().unwrap();
            assert_eq!(status, 200);
        }
    }

    #[test]
    fn short_token_is_refused() {
        let renderer = Arc::new(MockRenderer {
            calls: Mutex::new(Vec::new()),
            block: None,
            result: Box::new(|_, _| Ok(String::new())),
        });
        let error = Server::bind(
            ServerConfig {
                port: 0,
                token: "short".to_string(),
                origins: HashSet::new(),
            },
            renderer,
        )
        .err()
        .unwrap();
        assert!(error.contains("token"));
    }
}
