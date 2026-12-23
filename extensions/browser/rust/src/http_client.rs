pub use crate::policy::MAX_TOTAL_BYTES;
use crate::policy::{
    Blocked, MAX_RESOURCE_BYTES, Origin, USER_AGENT, parse_target_url, pinned_address,
    request_target,
};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAX_HEADER_BYTES: usize = 64 * 1024;
const READ_CHUNK: usize = 64 * 1024;

pub struct Budget {
    left: Mutex<i64>,
}

impl Budget {
    pub fn new(total: usize) -> Self {
        Self {
            left: Mutex::new(total as i64),
        }
    }

    pub fn spend(&self, n: usize) -> Result<(), Blocked> {
        let mut left = self.left.lock().unwrap_or_else(|e| e.into_inner());
        *left -= n as i64;
        if *left < 0 {
            return Err(Blocked("total size limit"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct FetchedResource {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl FetchedResource {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

struct DeadlineTcp {
    stream: TcpStream,
    deadline: Instant,
}

impl DeadlineTcp {
    fn remaining(&self) -> io::Result<Duration> {
        match self.deadline.checked_duration_since(Instant::now()) {
            Some(rem) if !rem.is_zero() => Ok(rem),
            _ => Err(io::Error::new(io::ErrorKind::TimedOut, "deadline")),
        }
    }
}

impl Read for DeadlineTcp {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let rem = self.remaining()?;
            self.stream.set_read_timeout(Some(rem))?;
            match self.stream.read(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "deadline"));
                }
                Err(e) => return Err(e),
            }
        }
    }
}

impl Write for DeadlineTcp {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        loop {
            let rem = self.remaining()?;
            self.stream.set_write_timeout(Some(rem))?;
            match self.stream.write(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "deadline"));
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

type TlsConfigCache = Mutex<HashMap<(Option<OsString>, Option<OsString>), Arc<ClientConfig>>>;

fn tls_cache() -> &'static TlsConfigCache {
    static CACHE: OnceLock<TlsConfigCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn tls_client_config() -> Result<Arc<ClientConfig>, Blocked> {
    static PROVIDER: OnceLock<()> = OnceLock::new();
    PROVIDER.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    let key = (
        std::env::var_os("SSL_CERT_FILE"),
        std::env::var_os("SSL_CERT_DIR"),
    );
    {
        let cache = tls_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(config) = cache.get(&key) {
            return Ok(config.clone());
        }
    }
    let mut roots = RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    for cert in native.certs {
        let _ = roots.add(cert);
    }
    for root in webpki_roots::TLS_SERVER_ROOTS {
        roots.roots.push(root.clone());
    }
    let config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let config = Arc::new(config);
    let mut cache = tls_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.insert(key, config.clone());
    Ok(config)
}

fn io_blocked(e: io::Error) -> Blocked {
    if e.kind() == io::ErrorKind::TimedOut || e.kind() == io::ErrorKind::WouldBlock {
        Blocked("deadline or truncated response")
    } else {
        Blocked("connection failed")
    }
}

fn selected_request_headers(
    headers: &[(String, String)],
) -> Result<(Option<String>, Option<String>), Blocked> {
    let mut accept = None;
    let mut origin = None;
    for (name, value) in headers {
        if value.contains('\r') || value.contains('\n') {
            return Err(Blocked("bad request headers"));
        }
        if name.eq_ignore_ascii_case("accept") && accept.is_none() {
            accept = Some(value.clone());
        } else if name.eq_ignore_ascii_case("origin") && origin.is_none() {
            origin = Some(value.clone());
        }
    }
    Ok((accept, origin))
}

fn build_request(
    origin: &Origin,
    target: &str,
    accept: Option<&str>,
    sent_origin: Option<&str>,
    user_agent: &str,
) -> Vec<u8> {
    let mut request = String::new();
    request.push_str(&format!("GET {target} HTTP/1.1\r\n"));
    request.push_str(&format!("Host: {}\r\n", origin.host_header()));
    request.push_str(&format!("User-Agent: {user_agent}\r\n"));
    request.push_str("Accept-Encoding: identity\r\n");
    request.push_str("Connection: close\r\n");
    if let Some(value) = accept {
        request.push_str(&format!("Accept: {value}\r\n"));
    }
    if let Some(value) = sent_origin {
        request.push_str(&format!("Origin: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.into_bytes()
}

fn read_line<R: BufRead>(
    reader: &mut R,
    limit: usize,
    deadline: Instant,
) -> Result<Vec<u8>, Blocked> {
    let mut out = Vec::new();
    loop {
        if Instant::now() >= deadline {
            return Err(Blocked("deadline or truncated response"));
        }
        let buf = reader.fill_buf().map_err(io_blocked)?;
        if buf.is_empty() {
            if out.is_empty() {
                return Ok(out);
            }
            return Err(Blocked("deadline or truncated response"));
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            if out.len() + pos + 1 > limit {
                return Err(Blocked("response headers too large"));
            }
            out.extend_from_slice(&buf[..=pos]);
            reader.consume(pos + 1);
            return Ok(out);
        }
        if out.len() + buf.len() > limit {
            return Err(Blocked("response headers too large"));
        }
        out.extend_from_slice(buf);
        let n = buf.len();
        reader.consume(n);
    }
}

fn trim_line(line: &[u8]) -> &[u8] {
    let mut end = line.len();
    while end > 0 && (line[end - 1] == b'\n' || line[end - 1] == b'\r') {
        end -= 1;
    }
    &line[..end]
}

fn parse_status_line(line: &[u8]) -> Result<u16, Blocked> {
    let line = trim_line(line);
    let text = std::str::from_utf8(line).map_err(|_| Blocked("bad HTTP response"))?;
    let mut parts = text.split_whitespace();
    let version = parts.next().ok_or(Blocked("bad HTTP response"))?;
    if !version.starts_with("HTTP/") {
        return Err(Blocked("bad HTTP response"));
    }
    let status = parts
        .next()
        .ok_or(Blocked("bad HTTP response"))?
        .parse::<u16>()
        .map_err(|_| Blocked("bad HTTP response"))?;
    if !(100..=599).contains(&status) {
        return Err(Blocked("bad HTTP response"));
    }
    Ok(status)
}

fn append_body(body: &mut Vec<u8>, chunk: &[u8], budget: &Budget) -> Result<(), Blocked> {
    if body.len().saturating_add(chunk.len()) > MAX_RESOURCE_BYTES {
        return Err(Blocked("resource size limit"));
    }
    budget.spend(chunk.len())?;
    body.extend_from_slice(chunk);
    Ok(())
}

fn read_body_until_eof<R: Read>(
    reader: &mut R,
    body: &mut Vec<u8>,
    budget: &Budget,
    deadline: Instant,
) -> Result<(), Blocked> {
    let mut buf = [0u8; READ_CHUNK];
    loop {
        if Instant::now() >= deadline {
            return Err(Blocked("deadline or truncated response"));
        }
        let n = reader.read(&mut buf).map_err(io_blocked)?;
        if n == 0 {
            break;
        }
        append_body(body, &buf[..n], budget)?;
    }
    Ok(())
}

fn read_body_length<R: Read>(
    reader: &mut R,
    body: &mut Vec<u8>,
    length: usize,
    budget: &Budget,
    deadline: Instant,
) -> Result<(), Blocked> {
    let mut buf = [0u8; READ_CHUNK];
    while body.len() < length {
        if Instant::now() >= deadline {
            return Err(Blocked("deadline or truncated response"));
        }
        let want = (length - body.len()).min(buf.len());
        let n = reader.read(&mut buf[..want]).map_err(io_blocked)?;
        if n == 0 {
            break;
        }
        append_body(body, &buf[..n], budget)?;
    }
    if body.len() != length || Instant::now() >= deadline {
        return Err(Blocked("deadline or truncated response"));
    }
    Ok(())
}

fn read_chunked_body<R: BufRead>(
    reader: &mut R,
    body: &mut Vec<u8>,
    budget: &Budget,
    deadline: Instant,
) -> Result<(), Blocked> {
    let mut buf = [0u8; READ_CHUNK];
    loop {
        let line = read_line(reader, 4096, deadline)?;
        if line.is_empty() {
            return Err(Blocked("deadline or truncated response"));
        }
        let line = trim_line(&line);
        let size_text = std::str::from_utf8(line)
            .map_err(|_| Blocked("bad HTTP response"))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size =
            usize::from_str_radix(size_text, 16).map_err(|_| Blocked("bad HTTP response"))?;
        if size == 0 {
            loop {
                let trailer = read_line(reader, MAX_HEADER_BYTES, deadline)?;
                if trailer.is_empty() || trim_line(&trailer).is_empty() {
                    break;
                }
            }
            break;
        }
        let mut remaining = size;
        while remaining > 0 {
            if Instant::now() >= deadline {
                return Err(Blocked("deadline or truncated response"));
            }
            let want = remaining.min(buf.len());
            let n = reader.read(&mut buf[..want]).map_err(io_blocked)?;
            if n == 0 {
                return Err(Blocked("deadline or truncated response"));
            }
            append_body(body, &buf[..n], budget)?;
            remaining -= n;
        }
        let mut crlf = [0u8; 2];
        let mut read = 0;
        while read < 2 {
            let n = reader.read(&mut crlf[read..]).map_err(io_blocked)?;
            if n == 0 {
                return Err(Blocked("deadline or truncated response"));
            }
            read += n;
        }
        if &crlf != b"\r\n" {
            return Err(Blocked("bad HTTP response"));
        }
    }
    if Instant::now() >= deadline {
        return Err(Blocked("deadline or truncated response"));
    }
    Ok(())
}

fn request_and_read_response<S: Read + Write>(
    stream: &mut S,
    request: &[u8],
    deadline: Instant,
    budget: &Budget,
    public: bool,
) -> Result<FetchedResource, Blocked> {
    stream.write_all(request).map_err(io_blocked)?;
    stream.flush().map_err(io_blocked)?;
    let mut reader = BufReader::new(stream);

    let status_line = read_line(&mut reader, 8192, deadline)?;
    if status_line.is_empty() {
        return Err(Blocked("deadline or truncated response"));
    }
    let status = parse_status_line(&status_line)?;
    if public && status != 200 {
        return Ok(FetchedResource {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        });
    }

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut header_bytes = status_line.len();
    loop {
        let line = read_line(&mut reader, MAX_HEADER_BYTES, deadline)?;
        if line.is_empty() {
            return Err(Blocked("deadline or truncated response"));
        }
        header_bytes += line.len();
        if header_bytes > MAX_HEADER_BYTES {
            return Err(Blocked("response headers too large"));
        }
        let line = trim_line(&line);
        if line.is_empty() {
            break;
        }
        let text = std::str::from_utf8(line).map_err(|_| Blocked("bad HTTP response"))?;
        let (name, value) = text.split_once(':').ok_or(Blocked("bad HTTP response"))?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }

    if (300..400).contains(&status) {
        return Err(Blocked("redirect"));
    }
    let content_encoding = headers
        .iter()
        .find(|(n, _)| n == "content-encoding")
        .map(|(_, v)| v.as_str())
        .unwrap_or("identity");
    if !content_encoding.eq_ignore_ascii_case("identity") {
        return Err(Blocked("compressed response"));
    }

    let transfer_chunked = headers.iter().any(|(n, v)| {
        n == "transfer-encoding"
            && v.split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("chunked"))
    });
    let content_length = if transfer_chunked {
        None
    } else {
        match headers.iter().find(|(n, _)| n == "content-length") {
            Some((_, value)) => Some(
                value
                    .parse::<usize>()
                    .map_err(|_| Blocked("bad HTTP response"))?,
            ),
            None => None,
        }
    };
    if let Some(length) = content_length
        && length > MAX_RESOURCE_BYTES
    {
        return Err(Blocked("resource size limit"));
    }

    let mut body = Vec::new();
    if transfer_chunked {
        read_chunked_body(&mut reader, &mut body, budget, deadline)?;
    } else if let Some(length) = content_length {
        read_body_length(&mut reader, &mut body, length, budget, deadline)?;
    } else {
        read_body_until_eof(&mut reader, &mut body, budget, deadline)?;
        if Instant::now() >= deadline {
            return Err(Blocked("deadline or truncated response"));
        }
    }

    let passed = [
        "content-type",
        "content-security-policy",
        "access-control-allow-origin",
    ];
    let passed_headers = passed
        .iter()
        .filter_map(|name| {
            headers
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, value)| ((*name).to_string(), value.clone()))
        })
        .collect();

    Ok(FetchedResource {
        status,
        headers: passed_headers,
        body,
    })
}

pub fn fetch(
    url: &str,
    request_headers: &[(String, String)],
    origins: &HashSet<Origin>,
    deadline: Instant,
    budget: &Budget,
) -> Result<FetchedResource, Blocked> {
    fetch_with_tls(
        url,
        request_headers,
        origins,
        deadline,
        budget,
        tls_client_config,
    )
}

fn fetch_with_tls(
    url: &str,
    request_headers: &[(String, String)],
    origins: &HashSet<Origin>,
    deadline: Instant,
    budget: &Budget,
    config: impl FnOnce() -> Result<Arc<ClientConfig>, Blocked>,
) -> Result<FetchedResource, Blocked> {
    let (origin, parsed) = parse_target_url(url)?;
    if !origins.contains(&origin) {
        return Err(Blocked("origin not allowed"));
    }
    let ip = pinned_address(&origin.host, origin.port)?;
    fetch_at(
        origin,
        parsed,
        request_headers,
        ip,
        deadline,
        budget,
        config,
        USER_AGENT,
    )
}

/// The public policy supplies a single checked DNS pin for robots and all resource reads.
pub(crate) fn fetch_public(
    origin: Origin,
    parsed: url::Url,
    headers: &[(String, String)],
    ip: std::net::IpAddr,
    deadline: Instant,
    budget: &Budget,
) -> Result<FetchedResource, Blocked> {
    if !crate::policy::is_public(ip) {
        return Err(Blocked("public address required"));
    }
    fetch_at(
        origin,
        parsed,
        headers,
        ip,
        deadline,
        budget,
        tls_client_config,
        "pirgano/1.0",
    )
}

#[allow(clippy::too_many_arguments)]
fn fetch_at(
    origin: Origin,
    parsed: url::Url,
    request_headers: &[(String, String)],
    ip: std::net::IpAddr,
    deadline: Instant,
    budget: &Budget,
    config: impl FnOnce() -> Result<Arc<ClientConfig>, Blocked>,
    user_agent: &str,
) -> Result<FetchedResource, Blocked> {
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .ok_or(Blocked("deadline"))?;
    if remaining.is_zero() {
        return Err(Blocked("deadline"));
    }
    let (accept, sent_origin) = selected_request_headers(request_headers)?;
    let target = request_target(&parsed);
    let request = build_request(
        &origin,
        &target,
        accept.as_deref(),
        sent_origin.as_deref(),
        user_agent,
    );

    let socket_addr = SocketAddr::new(ip, origin.port);
    let tcp = TcpStream::connect_timeout(&socket_addr, remaining).map_err(|e| {
        if e.kind() == io::ErrorKind::TimedOut {
            Blocked("deadline")
        } else {
            Blocked("connection failed")
        }
    })?;
    let _ = tcp.set_nodelay(true);
    let mut transport = DeadlineTcp {
        stream: tcp,
        deadline,
    };

    if origin.scheme == "https" {
        let config = config()?;
        let server_name =
            ServerName::try_from(origin.host.clone()).map_err(|_| Blocked("bad server name"))?;
        let mut connection =
            ClientConnection::new(config, server_name).map_err(|_| Blocked("TLS failed"))?;
        connection
            .complete_io(&mut transport)
            .map_err(|_| Blocked("TLS failed"))?;
        let mut tls = StreamOwned::new(connection, transport);
        request_and_read_response(
            &mut tls,
            &request,
            deadline,
            budget,
            user_agent != USER_AGENT,
        )
    } else {
        request_and_read_response(
            &mut transport,
            &request,
            deadline,
            budget,
            user_agent != USER_AGENT,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::parse_allowlist;
    use rustls::pki_types::pem::PemObject;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;

    type SeenRequest = (String, Vec<(String, String)>);
    struct Fixture {
        addr: SocketAddr,
        seen: Arc<Mutex<Vec<SeenRequest>>>,
        stop: Arc<AtomicBool>,
    }

    impl Fixture {
        fn start() -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let addr = listener.local_addr().unwrap();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let seen_thread = seen.clone();
            let stop_thread = stop.clone();
            listener.set_nonblocking(true).unwrap();
            thread::spawn(move || {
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
                                let request_line = lines.next().unwrap_or("").to_string();
                                let mut headers = Vec::new();
                                for line in lines {
                                    if let Some((name, value)) = line.split_once(':') {
                                        headers.push((
                                            name.trim().to_ascii_lowercase(),
                                            value.trim().to_string(),
                                        ));
                                    }
                                }
                                let path = request_line
                                    .split_whitespace()
                                    .nth(1)
                                    .unwrap_or("/")
                                    .to_string();
                                seen.lock().unwrap().push((path.clone(), headers));
                                let route = seen.lock().unwrap().len();
                                let route_path = path.split('?').next().unwrap_or("");
                                let _ = write_response(&mut stream, route_path, route);
                            });
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self { addr, seen, stop }
        }

        fn url(&self, path: &str) -> String {
            format!("http://{}{}", self.addr, path)
        }

        fn seen(&self) -> Vec<SeenRequest> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    fn write_response(stream: &mut TcpStream, path: &str, _route: usize) -> io::Result<()> {
        let response: Vec<u8> = match path {
            "/ok" => b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nX-Ignored: no\r\nSet-Cookie: a=1\r\nContent-Length: 9\r\nConnection: close\r\n\r\n<p>ok</p>".to_vec(),
            "/redirect" => b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/away\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/same" => b"HTTP/1.1 301 Moved\r\nLocation: /ok\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            "/compressed" => b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata".to_vec(),
            "/bigdeclared" => format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                MAX_RESOURCE_BYTES + 1
            )
            .into_bytes(),
            "/bigbody" => {
                let mut raw = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    MAX_RESOURCE_BYTES + 1
                )
                .into_bytes();
                raw.extend(std::iter::repeat_n(b'x', MAX_RESOURCE_BYTES + 1));
                raw
            }
            "/mb" => {
                let mut raw = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    1024 * 1024 * 3 / 2
                )
                .into_bytes();
                raw.extend(std::iter::repeat_n(b'x', 1024 * 1024 * 3 / 2));
                raw
            }
            "/truncated" => b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nabc".to_vec(),
            "/chunked" => b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n".to_vec(),
            _ => b"HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nno".to_vec(),
        };
        stream.write_all(&response)
    }

    fn budget() -> Budget {
        Budget::new(MAX_TOTAL_BYTES)
    }

    #[test]
    fn fetch_plain_http_and_header_filtering() {
        let fixture = Fixture::start();
        let origins = parse_allowlist(&format!("http://{}", fixture.addr)).unwrap();
        let budget = budget();
        let res = fetch(
            &fixture.url("/ok?x=1#frag"),
            &[
                ("Accept".to_string(), "text/html".to_string()),
                ("Origin".to_string(), "https://app.test".to_string()),
                ("Cookie".to_string(), "secret".to_string()),
                ("Referer".to_string(), "https://app.test/".to_string()),
                ("Authorization".to_string(), "Bearer x".to_string()),
            ],
            &origins,
            Instant::now() + Duration::from_secs(3),
            &budget,
        )
        .unwrap();
        assert_eq!(res.status, 200);
        assert_eq!(res.body, b"<p>ok</p>");
        assert_eq!(res.header("content-type"), Some("text/html; charset=utf-8"));
        assert!(res.header("x-ignored").is_none());
        assert!(res.header("set-cookie").is_none());
        let seen = fixture.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, "/ok?x=1");
        let headers = &seen[0].1;
        let names: HashSet<_> = headers.iter().map(|(n, _)| n.as_str()).collect();
        assert!(!names.contains("cookie"));
        assert!(!names.contains("referer"));
        assert!(!names.contains("authorization"));
        assert!(
            headers
                .iter()
                .any(|(n, v)| n == "user-agent" && v == USER_AGENT)
        );
        assert!(
            headers
                .iter()
                .any(|(n, v)| n == "accept-encoding" && v == "identity")
        );
        assert!(
            headers
                .iter()
                .any(|(n, v)| n == "accept" && v == "text/html")
        );
        assert!(
            headers
                .iter()
                .any(|(n, v)| n == "origin" && v == "https://app.test")
        );
    }

    #[test]
    fn fetch_blocks_redirects_compression_and_oversize() {
        let fixture = Fixture::start();
        let origins = parse_allowlist(&format!("http://{}", fixture.addr)).unwrap();
        for (path, reason) in [
            ("/redirect", "redirect"),
            ("/same", "redirect"),
            ("/compressed", "compressed response"),
            ("/bigdeclared", "resource size limit"),
            ("/bigbody", "resource size limit"),
            ("/truncated", "deadline or truncated response"),
        ] {
            let res = fetch(
                &fixture.url(path),
                &[],
                &origins,
                Instant::now() + Duration::from_secs(3),
                &budget(),
            );
            assert_eq!(res.unwrap_err().reason(), reason, "{path}");
        }
    }

    #[test]
    fn fetch_respects_total_budget() {
        let fixture = Fixture::start();
        let origins = parse_allowlist(&format!("http://{}", fixture.addr)).unwrap();
        let budget = Budget::new(4 * 1024 * 1024);
        let mut ok = 0;
        for i in 0..4 {
            let url = fixture.url(&format!("/mb?{i}"));
            match fetch(
                &url,
                &[],
                &origins,
                Instant::now() + Duration::from_secs(3),
                &budget,
            ) {
                Ok(_) => ok += 1,
                Err(e) => assert_eq!(e.reason(), "total size limit", "{i}"),
            }
        }
        assert_eq!(ok, 2);
    }

    #[test]
    fn fetch_chunked_body_and_origin_check() {
        let fixture = Fixture::start();
        let origins = parse_allowlist(&format!("http://{}", fixture.addr)).unwrap();
        let res = fetch(
            &fixture.url("/chunked"),
            &[],
            &origins,
            Instant::now() + Duration::from_secs(3),
            &budget(),
        )
        .unwrap();
        assert_eq!(res.body, b"hello");
        let other = parse_allowlist("http://127.0.0.1:1").unwrap();
        assert_eq!(
            fetch(
                &fixture.url("/ok"),
                &[],
                &other,
                Instant::now() + Duration::from_secs(3),
                &budget()
            )
            .unwrap_err()
            .reason(),
            "origin not allowed"
        );
        assert!(fixture.seen().len() == 1);
    }

    #[test]
    fn fetch_trickling_server_hits_deadline() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n");
            for _ in 0..100 {
                if stream.write_all(b"X").is_err() {
                    break;
                }
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(100));
            }
        });
        let origins = parse_allowlist(&format!("http://{}", addr)).unwrap();
        let start = Instant::now();
        let res = fetch(
            &format!("http://{addr}/trickle"),
            &[],
            &origins,
            Instant::now() + Duration::from_millis(300),
            &budget(),
        );
        assert!(res.is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn allowed_name_resolving_to_loopback_is_refused() {
        let origins = parse_allowlist("http://localhost:1").unwrap();
        let res = fetch(
            "http://localhost:1/",
            &[],
            &origins,
            Instant::now() + Duration::from_secs(2),
            &budget(),
        );
        assert!(res.is_err());
    }

    #[test]
    fn short_token_is_refused() {
        assert!(crate::policy::validate_token("short").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn pinned_tls_verifies_the_certificate() {
        if std::process::Command::new("openssl")
            .arg("version")
            .output()
            .is_err()
        {
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let key = folder.path().join("key.pem");
        let cert = folder.path().join("cert.pem");
        let output = std::process::Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=127.0.0.1",
                "-addext",
                "subjectAltName=IP:127.0.0.1",
                "-addext",
                "basicConstraints=critical,CA:FALSE",
                "-keyout",
            ])
            .arg(&key)
            .arg("-out")
            .arg(&cert)
            .output()
            .unwrap();
        if !output.status.success() {
            return;
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let cert_clone = cert.clone();
        let key_clone = key.clone();
        let server = thread::spawn(move || {
            let server_config = {
                let _ = rustls::crypto::ring::default_provider().install_default();
                let certs: Vec<_> = rustls::pki_types::CertificateDer::pem_file_iter(&cert_clone)
                    .unwrap()
                    .map(|r| r.unwrap())
                    .collect();
                let key = rustls::pki_types::PrivateKeyDer::from_pem_file(&key_clone).unwrap();
                rustls::ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(certs, key)
                    .unwrap()
            };
            let (stream, _) = listener.accept().unwrap();
            let conn = rustls::ServerConnection::new(Arc::new(server_config)).unwrap();
            let mut tls = StreamOwned::new(conn, stream);
            let mut buf = [0u8; 4096];
            let _ = tls.read(&mut buf);
            let _ = tls.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 6\r\nConnection: close\r\n\r\nsecure",
            );
            let _ = tls.flush();
        });
        let origins = parse_allowlist(&format!("https://{addr}/")).unwrap();
        let url = format!("https://{addr}/");
        let budget = budget();
        let first = fetch(
            &url,
            &[],
            &origins,
            Instant::now() + Duration::from_secs(3),
            &budget,
        );
        // The first handshake failed, so start a fresh server for the trusted attempt.
        let _ = server.join();
        assert!(first.is_err());

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let cert_clone = cert.clone();
        let key_clone = key.clone();
        let server = thread::spawn(move || {
            let server_config = {
                let _ = rustls::crypto::ring::default_provider().install_default();
                let certs: Vec<_> = rustls::pki_types::CertificateDer::pem_file_iter(&cert_clone)
                    .unwrap()
                    .map(|r| r.unwrap())
                    .collect();
                let key = rustls::pki_types::PrivateKeyDer::from_pem_file(&key_clone).unwrap();
                rustls::ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(certs, key)
                    .unwrap()
            };
            let (stream, _) = listener.accept().unwrap();
            let conn = rustls::ServerConnection::new(Arc::new(server_config)).unwrap();
            let mut tls = StreamOwned::new(conn, stream);
            let mut buf = [0u8; 4096];
            let _ = tls.read(&mut buf);
            let _ = tls.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 6\r\nConnection: close\r\n\r\nsecure",
            );
            let _ = tls.flush();
        });
        let origins = parse_allowlist(&format!("https://{addr}/")).unwrap();
        let url = format!("https://{addr}/");
        let mut roots = RootCertStore::empty();
        roots
            .add(rustls::pki_types::CertificateDer::from_pem_file(&cert).unwrap())
            .unwrap();
        let config = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let second = fetch_with_tls(
            &url,
            &[],
            &origins,
            Instant::now() + Duration::from_secs(3),
            &budget,
            || Ok(Arc::new(config)),
        )
        .unwrap();
        assert_eq!(second.status, 200);
        assert_eq!(second.body, b"secure");
        let _ = server.join();
    }
}
