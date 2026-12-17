use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub type Result<T> = std::result::Result<T, String>;

pub fn sha256_bytes(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let data =
        fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    Ok(sha256_bytes(&data))
}

pub fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn json_bytes_pretty(data: &Value) -> Result<Vec<u8>> {
    let mut text = serde_json::to_string_pretty(data)
        .map_err(|error| format!("json serialization failed: {error}"))?;
    text.push('\n');
    Ok(text.into_bytes())
}

pub fn write_json(path: &Path, data: &Value) -> Result<()> {
    let bytes = json_bytes_pretty(data)?;
    fs::write(path, bytes).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

pub fn canonical_json(payload: &Value) -> Result<String> {
    serde_json::to_string(payload).map_err(|error| format!("json serialization failed: {error}"))
}

pub fn allocated_bytes(path: &Path) -> u64 {
    if !path.exists() {
        return 0;
    }
    if path.is_file() {
        return fs::symlink_metadata(path)
            .map(|meta| meta.blocks().saturating_mul(512))
            .unwrap_or(0);
    }
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let child = entry.path();
            let Ok(meta) = fs::symlink_metadata(&child) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(child);
            } else if meta.is_file() {
                total = total.saturating_add(meta.blocks().saturating_mul(512));
            }
        }
    }
    total
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m as u32, d as u32)
}

fn utc_parts() -> (i64, u32, u32, u32, u32, u32) {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    (year, month, day, rem / 3600, (rem % 3600) / 60, rem % 60)
}

pub fn utc_now() -> String {
    let (year, month, day, hour, minute, second) = utc_parts();
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}+00:00")
}

pub fn utc_stamp() -> String {
    let (year, month, day, hour, minute, second) = utc_parts();
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

pub fn normalize_absolute(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        use std::path::Component;
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn system_info() -> Value {
    let mut map = serde_json::Map::new();
    unsafe {
        let mut info: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut info) == 0 {
            let field = |bytes: &[libc::c_char]| {
                let end = bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len());
                let raw = std::slice::from_raw_parts(bytes.as_ptr() as *const u8, end);
                String::from_utf8_lossy(raw).to_string()
            };
            map.insert("system".into(), Value::String(field(&info.sysname)));
            map.insert("release".into(), Value::String(field(&info.release)));
            map.insert("machine".into(), Value::String(field(&info.machine)));
        }
    }
    let cpus = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    map.insert(
        "cpu_count".into(),
        if cpus > 0 {
            Value::from(cpus as u64)
        } else {
            Value::Null
        },
    );
    map.insert("runtime".into(), Value::String("native-rust".into()));
    map.insert("python".into(), Value::Null);
    Value::Object(map)
}

pub fn clk_tck() -> f64 {
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks > 0 { ticks as f64 } else { 100.0 }
}

pub fn format_bytes(value: Option<f64>) -> String {
    let Some(mut value) = value else {
        return "n/a".into();
    };
    for unit in ["B", "KiB", "MiB", "GiB"] {
        if value < 1024.0 || unit == "GiB" {
            return format!("{value:.1} {unit}");
        }
        value /= 1024.0;
    }
    "n/a".into()
}

pub fn format_kib(value: Option<f64>) -> String {
    format_bytes(value.map(|v| v * 1024.0))
}

pub fn value_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

pub fn value_f64(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

pub fn value_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

pub fn value_bool(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(Value::as_bool)
}

pub fn python_str(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

pub fn python_json_dumps_len(value: &Value) -> usize {
    let mut out = String::new();
    write_python_json(value, &mut out);
    out.chars().count()
}

fn write_python_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => {
            out.push('"');
            for ch in text.chars() {
                match ch {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '\u{08}' => out.push_str("\\b"),
                    '\u{0c}' => out.push_str("\\f"),
                    c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                    c if (c as u32) < 0x7f => out.push(c),
                    c => {
                        let code = c as u32;
                        if code <= 0xffff {
                            out.push_str(&format!("\\u{code:04x}"));
                        } else {
                            let adjusted = code - 0x10000;
                            let high = 0xd800 + (adjusted >> 10);
                            let low = 0xdc00 + (adjusted & 0x3ff);
                            out.push_str(&format!("\\u{high:04x}\\u{low:04x}"));
                        }
                    }
                }
            }
            out.push('"');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_python_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_python_json(&Value::String(key.clone()), out);
                out.push_str(": ");
                write_python_json(item, out);
            }
            out.push('}');
        }
    }
}

pub fn io_error(context: &str, error: io::Error) -> String {
    format!("{context}: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapse_whitespace() {
        assert_eq!(collapse("  uno\n dos\t tres "), "uno dos tres");
    }

    #[test]
    fn timestamp_shape() {
        let now = utc_now();
        assert_eq!(now.len(), 25);
        assert!(now.ends_with("+00:00"));
        let stamp = utc_stamp();
        assert!(stamp.ends_with('Z'));
        assert_eq!(stamp.len(), 16);
    }

    #[test]
    fn python_json_length() {
        let value = serde_json::json!({"a": [1, "ñ", true, null]});
        assert_eq!(
            python_json_dumps_len(&value),
            r#"{"a": [1, "\u00f1", true, null]}"#.chars().count()
        );
    }

    #[test]
    fn allocated_bytes_counts_file_and_dir() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file");
        fs::write(&file, vec![b'x'; 4096]).unwrap();
        assert!(allocated_bytes(&file) > 0);
        assert!(allocated_bytes(temp.path()) > 0);
    }
}
