#![allow(dead_code)]
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

mod process;
pub use process::*;
mod server;
#[allow(unused_imports)]
pub use server::*;

pub const BIN: &str = env!("CARGO_BIN_EXE_pirgano");

pub fn sample_pdf(amount: &str) -> Vec<u8> {
    let text = format!("BT /F1 14 Tf 50 700 Td (Total: {amount} EUR) Tj ET");
    pdf_from(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len()),
    ])
}

/// A PDF with these objects, numbered from 1. The first one is the catalogue.
pub fn pdf_from(objects: &[String]) -> Vec<u8> {
    let size = objects.len() + 1;
    let mut data = b"%PDF-1.4\n".to_vec();
    let mut xref = format!("xref\n0 {size}\n0000000000 65535 f \n").into_bytes();
    for (index, body) in objects.iter().enumerate() {
        xref.extend_from_slice(format!("{:010} 00000 n \n", data.len()).as_bytes());
        data.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        data.extend_from_slice(body.as_bytes());
        data.extend_from_slice(b"\nendobj\n");
    }
    let startxref = data.len();
    data.extend_from_slice(&xref);
    data.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{startxref}\n%%EOF\n")
            .as_bytes(),
    );
    data
}

pub fn http_request(
    addr: &str,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<u16> {
    http_response(addr, method, path, extra_headers, body).map(|(status, _)| status)
}

pub fn http_response(
    addr: &str,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<(u16, String)> {
    let socket: SocketAddr = addr
        .parse()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("{e}")))?;
    let mut stream = TcpStream::connect_timeout(&socket, Duration::from_millis(500))?;
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    // Request a close-delimited response, including for the streaming endpoint.
    let mut request = format!(
        "{method} {path} HTTP/1.0\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response)?;
    let text = String::from_utf8_lossy(&response);
    let status_line = text
        .lines()
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "empty HTTP response"))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("bad status line: {status_line}"),
            )
        })?;
    let (_, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing header terminator"))?;
    Ok((status, body.to_owned()))
}

pub fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("reserve port");
    listener.local_addr().expect("reserved address").port()
}

pub fn fence(guide: &str, language: &str) -> String {
    let marker = format!("```{language}\n");
    let start = guide.find(&marker).expect("fenced block start") + marker.len();
    let rest = &guide[start..];
    let end = rest.find("\n```").expect("fenced block end");
    rest[..end].to_owned()
}
