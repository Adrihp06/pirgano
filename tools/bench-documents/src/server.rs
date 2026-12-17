use crate::fixtures::Fixtures;
use crate::util::{Result, collapse};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub struct FixtureServer {
    addr: SocketAddr,
    files: Arc<HashMap<String, Vec<u8>>>,
    requests: Arc<Mutex<BTreeMap<String, u64>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl FixtureServer {
    pub fn new(fixtures: &Fixtures) -> Result<Self> {
        let mut files = HashMap::new();
        files.insert(
            "/robots.txt".to_string(),
            b"User-agent: *\nAllow: /\n".to_vec(),
        );
        for listing in &fixtures.listings {
            let path = fixtures.root.join(&listing.file);
            let data = fs::read(&path)
                .map_err(|error| format!("cannot read listing {}: {error}", path.display()))?;
            files.insert(listing.url.clone(), data);
        }
        for doc in &fixtures.docs {
            let path = fixtures.root.join(&doc.pdf);
            let data = fs::read(&path)
                .map_err(|error| format!("cannot read PDF {}: {error}", path.display()))?;
            files.insert(Fixtures::pdf_path(doc), data);
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|error| format!("cannot bind loopback server: {error}"))?;
        let addr = listener
            .local_addr()
            .map_err(|error| format!("cannot read loopback address: {error}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("cannot configure loopback listener: {error}"))?;
        let files = Arc::new(files);
        let requests = Arc::new(Mutex::new(BTreeMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_files = files.clone();
        let thread_requests = requests.clone();
        let thread_stop = stop.clone();
        let handle = thread::spawn(move || {
            while !thread_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _peer)) => {
                        let conn_files = thread_files.clone();
                        let conn_requests = thread_requests.clone();
                        thread::spawn(move || {
                            handle_connection(stream, &conn_files, &conn_requests);
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => {
                        if thread_stop.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                }
            }
        });
        Ok(Self {
            addr,
            files,
            requests,
            stop,
            thread: Some(handle),
        })
    }

    pub fn start(&self) {}

    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }

    pub fn request_counts(&self) -> BTreeMap<String, u64> {
        self.requests.lock().unwrap().clone()
    }

    pub fn total_requests(&self) -> u64 {
        self.request_counts().values().sum()
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }

    pub fn shutdown(&mut self) {
        self.stop();
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_connection(
    mut stream: TcpStream,
    files: &HashMap<String, Vec<u8>>,
    requests: &Mutex<BTreeMap<String, u64>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n")
                    || buffer.windows(2).any(|window| window == b"\n\n")
                {
                    break;
                }
                if buffer.len() > 16_384 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&buffer);
    let request_line = text.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or("/");
    if method != "GET" {
        let body = b"not found\n";
        let _ = write_response(
            &mut stream,
            404,
            "Not Found",
            "text/plain; charset=utf-8",
            body,
        );
        return;
    }
    {
        let mut counts = requests.lock().unwrap();
        *counts.entry(path.to_string()).or_insert(0) += 1;
    }
    match files.get(path) {
        Some(data) => {
            let content_type = if path.ends_with(".pdf") {
                "application/pdf"
            } else if path.ends_with(".html") || path.starts_with("/boe/") {
                "text/html; charset=utf-8"
            } else {
                "text/plain; charset=utf-8"
            };
            let _ = write_response(&mut stream, 200, "OK", content_type, data);
        }
        None => {
            let body = b"not found\n";
            let _ = write_response(
                &mut stream,
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                body,
            );
        }
    }
}

fn write_response(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Both);
    Ok(())
}

pub fn normalize_request_path(path: &str) -> String {
    collapse(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{default_fixtures_dir, default_project_root, load_fixtures};

    fn get(addr: SocketAddr, path: &str) -> (u16, Vec<u8>, String) {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .write_all(
                format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap();
        let head = String::from_utf8_lossy(&response[..split]).to_string();
        let code = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let content_type = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-type") {
                    Some(value.trim().to_string())
                } else {
                    None
                }
            })
            .unwrap_or_default();
        (code, response[split + 4..].to_vec(), content_type)
    }

    #[test]
    fn serves_robots_fixtures_and_404() {
        let root = default_project_root();
        let fixtures = load_fixtures(&default_fixtures_dir(&root), &root, None, true).unwrap();
        let server = FixtureServer::new(&fixtures).unwrap();
        server.start();
        let addr = server.addr;
        let (code, body, content_type) = get(addr, "/robots.txt");
        assert_eq!(code, 200);
        assert!(content_type.starts_with("text/plain"));
        assert!(String::from_utf8_lossy(&body).contains("Allow: /"));
        for listing in &fixtures.listings {
            let (code, body, content_type) = get(addr, &listing.url);
            assert_eq!(code, 200);
            assert!(content_type.starts_with("text/html"));
            assert_eq!(body, fs::read(fixtures.root.join(&listing.file)).unwrap());
        }
        for doc in &fixtures.docs {
            let (code, body, content_type) = get(addr, &Fixtures::pdf_path(doc));
            assert_eq!(code, 200);
            assert_eq!(content_type, "application/pdf");
            assert_eq!(body, fs::read(fixtures.root.join(&doc.pdf)).unwrap());
        }
        let (code, body, _) = get(addr, "/missing");
        assert_eq!(code, 404);
        assert_eq!(body, b"not found\n");
        let counts = server.request_counts();
        assert_eq!(counts.get("/robots.txt"), Some(&1));
        assert_eq!(
            server.total_requests() as usize,
            1 + fixtures.listings.len() + fixtures.docs.len() + 1
        );
    }
}
