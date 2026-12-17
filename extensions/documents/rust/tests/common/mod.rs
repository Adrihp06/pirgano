#![allow(dead_code)]

use flate2::Compression;
use flate2::write::DeflateEncoder;
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

pub struct TestDir {
    pub path: PathBuf,
}

impl TestDir {
    pub fn new(name: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "pirgano-test-{name}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    pub fn write(&self, name: &str, data: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, data).unwrap();
        path
    }

    pub fn tool(&self, name: &str, script: &str) -> PathBuf {
        let path = self.write(name, format!("#!/bin/sh\n{script}"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub struct Raw {
    pub code: Option<i32>,
    pub body: Option<Value>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub fn invoke(args: &[&str], cwd: &Path, env: Option<&[(&str, &str)]>) -> Raw {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pirgano-documents"));
    cmd.args(args).current_dir(cwd);
    if let Some(vars) = env {
        cmd.env_clear();
        for (k, v) in vars {
            cmd.env(k, v);
        }
    }
    let out = cmd.output().unwrap();
    Raw {
        code: out.status.code(),
        body: serde_json::from_slice(&out.stdout).ok(),
        stdout: out.stdout,
        stderr: out.stderr,
    }
}

pub fn ok(args: &[&str], cwd: &Path, env: Option<&[(&str, &str)]>) -> Value {
    let raw = invoke(args, cwd, env);
    assert_eq!(
        raw.code,
        Some(0),
        "{}",
        String::from_utf8_lossy(&raw.stdout)
    );
    assert!(
        raw.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&raw.stderr)
    );
    let body = raw.body.expect("json body");
    assert_eq!(body["ok"], true);
    assert_eq!(body["schema"], 1);
    body
}

pub fn fail(args: &[&str], expected_code: i32, cwd: &Path, env: Option<&[(&str, &str)]>) -> Value {
    let raw = invoke(args, cwd, env);
    assert_eq!(
        raw.code,
        Some(expected_code),
        "{}",
        String::from_utf8_lossy(&raw.stdout)
    );
    assert!(
        raw.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&raw.stderr)
    );
    let body = raw.body.expect("json body");
    assert_eq!(body["ok"], false);
    assert_eq!(body["schema"], 1);
    body
}

pub fn raw_output(args: &[&str], cwd: &Path, env: Option<&[(&str, &str)]>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pirgano-documents"));
    cmd.args(args).current_dir(cwd);
    if let Some(vars) = env {
        cmd.env_clear();
        for (k, v) in vars {
            cmd.env(k, v);
        }
    }
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            if c & 1 != 0 {
                c = 0xedb88320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffffffffu32;
    for &byte in data {
        let idx = ((crc ^ byte as u32) & 0xff) as usize;
        crc = CRC_TABLE[idx] ^ (crc >> 8);
    }
    crc ^ 0xffffffff
}

#[derive(Clone)]
pub struct ZipSpec {
    pub name: Vec<u8>,
    pub data: Vec<u8>,
    pub method: u16,
    pub flags: u16,
    pub external_attr: u32,
    pub extra: Vec<u8>,
}

impl ZipSpec {
    pub fn stored(name: &str, data: impl AsRef<[u8]>) -> Self {
        Self {
            name: name.as_bytes().to_vec(),
            data: data.as_ref().to_vec(),
            method: 0,
            flags: 0,
            external_attr: 0,
            extra: Vec::new(),
        }
    }

    pub fn deflated(name: &str, data: impl AsRef<[u8]>) -> Self {
        let mut spec = Self::stored(name, data);
        spec.method = 8;
        spec
    }

    pub fn raw_name(mut self, name: &[u8]) -> Self {
        self.name = name.to_vec();
        self
    }

    pub fn flags(mut self, flags: u16) -> Self {
        self.flags = flags;
        self
    }

    pub fn external(mut self, external_attr: u32) -> Self {
        self.external_attr = external_attr;
        self
    }

    pub fn method(mut self, method: u16) -> Self {
        self.method = method;
        self
    }

    pub fn extra(mut self, extra: &[u8]) -> Self {
        self.extra = extra.to_vec();
        self
    }
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub fn make_zip(entries: &[ZipSpec], comment: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut offsets = Vec::new();
    for entry in entries {
        offsets.push(out.len() as u32);
        let payload = if entry.method == 8 {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&entry.data).unwrap();
            enc.finish().unwrap()
        } else {
            entry.data.clone()
        };
        let crc = crc32(&entry.data);
        let name_len = entry.name.len() as u16;
        let extra_len = entry.extra.len() as u16;
        out.extend_from_slice(b"PK\x03\x04");
        push_u16(&mut out, 20);
        push_u16(&mut out, entry.flags);
        push_u16(&mut out, entry.method);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u32(&mut out, crc);
        push_u32(&mut out, payload.len() as u32);
        push_u32(&mut out, entry.data.len() as u32);
        push_u16(&mut out, name_len);
        push_u16(&mut out, extra_len);
        out.extend_from_slice(&entry.name);
        out.extend_from_slice(&entry.extra);
        out.extend_from_slice(&payload);
        central.extend_from_slice(b"PK\x01\x02");
        push_u16(&mut central, 0x0314);
        push_u16(&mut central, 20);
        push_u16(&mut central, entry.flags);
        push_u16(&mut central, entry.method);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u32(&mut central, crc);
        push_u32(&mut central, payload.len() as u32);
        push_u32(&mut central, entry.data.len() as u32);
        push_u16(&mut central, name_len);
        push_u16(&mut central, extra_len);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u32(&mut central, entry.external_attr);
        push_u32(&mut central, offsets[offsets.len() - 1]);
        central.extend_from_slice(&entry.name);
        central.extend_from_slice(&entry.extra);
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, entries.len() as u16);
    push_u16(&mut out, entries.len() as u16);
    push_u32(&mut out, central_size);
    push_u32(&mut out, central_offset);
    push_u16(&mut out, comment.len() as u16);
    out.extend_from_slice(comment);
    out
}

pub fn make_gzip(data: &[u8]) -> Vec<u8> {
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

pub const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub const S_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
pub const P_NS: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
pub const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
pub const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

pub fn rels(entries: &[(&str, &str, &str, &str)]) -> String {
    let body: String = entries
        .iter()
        .map(|(id, kind, target, extra)| {
            format!(r#"<Relationship Id="{id}" Type="{REL_NS}/{kind}" Target="{target}"{extra}/>"#)
        })
        .collect();
    format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#
    )
}

pub fn rels3(entries: &[(&str, &str, &str)]) -> String {
    let owned: Vec<(&str, &str, &str, &str)> =
        entries.iter().map(|(a, b, c)| (*a, *b, *c, "")).collect();
    rels(&owned)
}

pub fn make_docx(
    body: &str,
    extra: &[(&str, Vec<u8>)],
    relations: &[(&str, &str, &str)],
) -> Vec<u8> {
    let mut entries: Vec<ZipSpec> = vec![
        ZipSpec::deflated(
            "_rels/.rels",
            rels3(&[("r1", "officeDocument", "word/document.xml")]),
        ),
        ZipSpec::deflated(
            "word/document.xml",
            format!(
                r#"<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}"><w:body>{body}</w:body></w:document>"#
            ),
        ),
        ZipSpec::deflated("word/_rels/document.xml.rels", rels3(relations)),
    ];
    for (name, data) in extra {
        entries.push(ZipSpec::deflated(name, data));
    }
    make_zip(&entries, &[])
}
