use chrono::{
    DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc,
    Weekday,
};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

pub fn py_isspace(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}' | '\u{85}')
}

pub fn py_strip(s: &str) -> &str {
    s.trim_matches(py_isspace)
}

pub fn py_lstrip(s: &str) -> &str {
    s.trim_start_matches(py_isspace)
}

pub fn is_py_word(c: char) -> bool {
    // Combining marks in Thai and other scripts can have the Unicode
    // Alphabetic property without being a letter or a number.
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}_]").unwrap());
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || c == '_';
    }
    WORD.is_match(c.encode_utf8(&mut [0; 4]))
}

pub fn casefold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\u{00df}' | '\u{1e9e}' => out.push_str("ss"),
            '\u{03c2}' => out.push('\u{03c3}'),
            '\u{03d0}' => out.push('\u{03b2}'),
            '\u{03d1}' | '\u{03f4}' => out.push('\u{03b8}'),
            '\u{03d5}' => out.push('\u{03c6}'),
            '\u{03d6}' => out.push('\u{03c0}'),
            '\u{03f0}' => out.push('\u{03ba}'),
            '\u{03f1}' => out.push('\u{03c1}'),
            '\u{03f5}' => out.push('\u{03b5}'),
            '\u{0149}' => out.push_str("\u{02bc}n"),
            '\u{01f0}' => out.push_str("j\u{030c}"),
            '\u{1e96}' => out.push_str("h\u{0331}"),
            '\u{1e97}' => out.push_str("t\u{0308}"),
            '\u{1e98}' => out.push_str("w\u{030a}"),
            '\u{1e99}' => out.push_str("y\u{030a}"),
            '\u{1e9a}' => out.push_str("a\u{02be}"),
            '\u{fb00}' => out.push_str("ff"),
            '\u{fb01}' => out.push_str("fi"),
            '\u{fb02}' => out.push_str("fl"),
            '\u{fb03}' => out.push_str("ffi"),
            '\u{fb04}' => out.push_str("ffl"),
            '\u{fb05}' | '\u{fb06}' => out.push_str("st"),
            _ => out.extend(c.to_lowercase()),
        }
    }
    out
}

pub fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                u != 0
            } else if let Some(i) = n.as_i64() {
                i != 0
            } else {
                n.as_f64().is_none_or(|f| f != 0.0)
            }
        }
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub fn get<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    if keys.is_empty() {
        return if matches!(value, Value::Null) {
            None
        } else {
            Some(value)
        };
    }
    let mut current = value;
    for key in keys {
        let Value::Object(map) = current else {
            return None;
        };
        let next = map.get(*key)?;
        if matches!(next, Value::Null) {
            return None;
        }
        current = next;
    }
    Some(current)
}

pub fn array(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(rows)) => rows,
        _ => &[],
    }
}

pub fn string(value: Option<&Value>) -> &str {
    match value {
        Some(Value::String(text)) => text,
        _ => "",
    }
}

pub fn integer_digits(text: &str) -> Option<u64> {
    if text.is_empty() || text.len() > 19 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>().ok()
}

pub fn integer(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::String(text) => integer_digits(text),
        Value::Number(number) => {
            if number.is_f64() {
                return None;
            }
            let raw = if let Some(u) = number.as_u64() {
                u
            } else {
                let i = number.as_i64()?;
                if i < 0 {
                    return None;
                }
                i as u64
            };
            if raw.to_string().len() <= 19 {
                Some(raw)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => {
            let mut out = String::from("'");
            for c in s.chars() {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '\'' => out.push_str("\\'"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    _ => out.push(c),
                }
            }
            out.push('\'');
            out
        }
        Value::Array(rows) => {
            let parts: Vec<String> = rows.iter().map(py_repr).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{}: {}", py_repr(&Value::String(k.clone())), py_repr(v)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        _ => py_str_scalar(v),
    }
}

fn py_str_scalar(v: &Value) -> String {
    match v {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

pub fn py_str(v: &Value) -> String {
    match v {
        Value::Array(_) | Value::Object(_) => py_repr(v),
        _ => py_str_scalar(v),
    }
}

pub fn first_truthy<'a, I>(values: I) -> Option<&'a Value>
where
    I: IntoIterator<Item = Option<&'a Value>>,
{
    for value in values {
        if let Some(v) = value
            && py_truthy(v)
        {
            return Some(v);
        }
    }
    None
}

pub fn value_eq_str(value: Option<&Value>, text: &str) -> bool {
    match value {
        Some(Value::String(s)) => s == text,
        _ => false,
    }
}

pub fn json_u64(n: u64) -> Value {
    Value::Number(n.into())
}

fn timestamp_iso(n: u64) -> Option<String> {
    let (secs, micros) = if n >= 1_000_000_000_000 {
        (n / 1000, (n % 1000) * 1000)
    } else {
        (n, 0)
    };
    if secs > i64::MAX as u64 {
        return None;
    }
    let dt = DateTime::<Utc>::from_timestamp(secs as i64, (micros * 1000) as u32)?;
    let year = dt.year();
    if !(1..=9999).contains(&year) {
        return None;
    }
    let naive = dt.naive_utc();
    let base = format_naive(naive, dt.timestamp_subsec_micros());
    Some(format!("{base}+00:00"))
}

fn format_naive(nd: NaiveDateTime, micro: u32) -> String {
    let base = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        nd.year(),
        nd.month(),
        nd.day(),
        nd.hour(),
        nd.minute(),
        nd.second()
    );
    if micro != 0 {
        format!("{base}.{micro:06}")
    } else {
        base
    }
}

fn format_offset(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let abs = seconds.abs();
    let h = abs / 3600;
    let m = (abs % 3600) / 60;
    let s = abs % 60;
    if s != 0 {
        format!("{sign}{h:02}:{m:02}:{s:02}")
    } else {
        format!("{sign}{h:02}:{m:02}")
    }
}

fn digits_at(s: &str, start: usize, count: usize) -> Option<(u32, usize)> {
    let bytes = s.as_bytes();
    if start + count > bytes.len() {
        return None;
    }
    let mut value = 0u32;
    for &b in &bytes[start..start + count] {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u32::from(b - b'0');
    }
    Some((value, start + count))
}

fn parse_fraction(s: &str, start: usize) -> Option<(u32, usize)> {
    let bytes = s.as_bytes();
    let mut idx = start;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    if idx == start {
        return None;
    }
    let digits = &s[start..idx];
    let mut micros = 0u32;
    for (i, b) in digits.bytes().take(6).enumerate() {
        micros += u32::from(b - b'0') * 10u32.pow(5 - i as u32);
    }
    Some((micros, idx))
}

fn parse_offset(s: &str, start: usize) -> Option<(i32, usize)> {
    let bytes = s.as_bytes();
    let sign = match bytes.get(start) {
        Some(b'+') => 1,
        Some(b'-') => -1,
        _ => return None,
    };
    let mut idx = start + 1;
    let (hour, next) = if bytes
        .get(idx..idx + 2)
        .is_some_and(|b| b.iter().all(u8::is_ascii_digit))
    {
        digits_at(s, idx, 2)?
    } else {
        digits_at(s, idx, 1)?
    };
    idx = next;
    if hour > 23 {
        return None;
    }
    let mut minute = 0u32;
    let mut second = 0u32;
    if bytes.get(idx) == Some(&b':') {
        let (m, next) = digits_at(s, idx + 1, 2)?;
        idx = next;
        if m > 59 {
            return None;
        }
        minute = m;
        if bytes.get(idx) == Some(&b':') {
            let (sec, next) = digits_at(s, idx + 1, 2)?;
            idx = next;
            if sec > 59 {
                return None;
            }
            second = sec;
            if matches!(bytes.get(idx), Some(b'.' | b',')) {
                let (_micro, next) = parse_fraction(s, idx + 1)?;
                idx = next;
            }
        }
    } else if bytes.get(idx).is_some_and(u8::is_ascii_digit) {
        let (m, next) = digits_at(s, idx, 2)?;
        idx = next;
        if m > 59 {
            return None;
        }
        minute = m;
        if bytes.get(idx).is_some_and(u8::is_ascii_digit) {
            let (sec, next) = digits_at(s, idx, 2)?;
            idx = next;
            if sec > 59 {
                return None;
            }
            second = sec;
            if matches!(bytes.get(idx), Some(b'.' | b',')) {
                let (_micro, next) = parse_fraction(s, idx + 1)?;
                idx = next;
            }
        }
    }
    let total = (hour as i32) * 3600 + (minute as i32) * 60 + second as i32;
    if total >= 86400 {
        return None;
    }
    Some((sign * total, idx))
}

enum ParsedDateTime {
    Naive(NaiveDateTime),
    Aware(DateTime<FixedOffset>),
}

fn parse_time(s: &str, start: usize) -> Option<(NaiveTime, Option<i32>, usize)> {
    let bytes = s.as_bytes();
    let mut idx = start;
    if idx >= bytes.len() {
        return Some((NaiveTime::from_hms_opt(0, 0, 0)?, None, idx));
    }
    let hour_digits = if bytes.get(idx + 1) == Some(&b':') {
        1
    } else {
        2
    };
    let (hour, next) = digits_at(s, idx, hour_digits)?;
    idx = next;
    if hour > 23 {
        return None;
    }
    let mut minute = 0u32;
    let mut second = 0u32;
    let mut micros = 0u32;
    if bytes.get(idx) == Some(&b':') {
        let (m, next) = digits_at(s, idx + 1, 2)?;
        idx = next;
        if m > 59 {
            return None;
        }
        minute = m;
        if bytes.get(idx) == Some(&b':') {
            let (sec, next) = digits_at(s, idx + 1, 2)?;
            idx = next;
            if sec > 59 {
                return None;
            }
            second = sec;
            if matches!(bytes.get(idx), Some(b'.' | b',')) {
                let (micro, next) = parse_fraction(s, idx + 1)?;
                idx = next;
                micros = micro;
            }
        }
    } else {
        if bytes.get(idx).is_some_and(u8::is_ascii_digit) {
            let (m, next) = digits_at(s, idx, 2)?;
            idx = next;
            if m > 59 {
                return None;
            }
            minute = m;
            if bytes.get(idx).is_some_and(u8::is_ascii_digit) {
                let (sec, next) = digits_at(s, idx, 2)?;
                idx = next;
                if sec > 59 {
                    return None;
                }
                second = sec;
                if matches!(bytes.get(idx), Some(b'.' | b',')) {
                    let (micro, next) = parse_fraction(s, idx + 1)?;
                    idx = next;
                    micros = micro;
                }
            }
        }
    }
    let time = NaiveTime::from_hms_micro_opt(hour, minute, second, micros)?;
    let mut offset = None;
    if idx < bytes.len() {
        match bytes[idx] {
            b'Z' => {
                offset = Some(0);
                idx += 1;
            }
            b'+' | b'-' => {
                let (off, next) = parse_offset(s, idx)?;
                offset = Some(off);
                idx = next;
            }
            _ => return None,
        }
    }
    if idx != bytes.len() {
        return None;
    }
    Some((time, offset, idx))
}

fn parse_iso_datetime(s: &str) -> Option<ParsedDateTime> {
    let bytes = s.as_bytes();
    let (year, mut idx) = digits_at(s, 0, 4)?;
    if year == 0 {
        return None;
    }
    let separated = bytes.get(idx) == Some(&b'-');
    let date: NaiveDate;
    if separated && bytes.get(idx + 1) == Some(&b'W') || !separated && bytes.get(idx) == Some(&b'W')
    {
        if separated {
            idx += 1;
        }
        idx += 1;
        let (week, next) = digits_at(s, idx, 2)?;
        idx = next;
        let mut day = 1u32;
        if separated && bytes.get(idx) == Some(&b'-') {
            let (d, next) = digits_at(s, idx + 1, 1)?;
            idx = next;
            day = d;
        } else if !separated && bytes.get(idx).is_some_and(u8::is_ascii_digit) {
            let (d, next) = digits_at(s, idx, 1)?;
            idx = next;
            day = d;
        }
        let weekday = match day {
            1 => Weekday::Mon,
            2 => Weekday::Tue,
            3 => Weekday::Wed,
            4 => Weekday::Thu,
            5 => Weekday::Fri,
            6 => Weekday::Sat,
            7 => Weekday::Sun,
            _ => return None,
        };
        date = NaiveDate::from_isoywd_opt(year as i32, week, weekday)?;
    } else {
        if separated {
            idx += 1;
        }
        let (month, next) = digits_at(s, idx, 2)?;
        idx = next;
        if separated {
            if bytes.get(idx) != Some(&b'-') {
                return None;
            }
            idx += 1;
        }
        let (day, next) = digits_at(s, idx, 2)?;
        idx = next;
        date = NaiveDate::from_ymd_opt(year as i32, month, day)?;
    }
    if idx == bytes.len() {
        let time = NaiveTime::from_hms_opt(0, 0, 0)?;
        return Some(ParsedDateTime::Naive(date.and_time(time)));
    }
    if bytes[idx].is_ascii_digit() {
        return None;
    }
    idx += 1;
    let (time, offset, _) = parse_time(s, idx)?;
    let naive = date.and_time(time);
    match offset {
        None => Some(ParsedDateTime::Naive(naive)),
        Some(secs) => {
            let off = FixedOffset::east_opt(secs)?;
            let aware = off.from_local_datetime(&naive).single()?;
            Some(ParsedDateTime::Aware(aware))
        }
    }
}

fn isoformat_python(s: &str) -> Option<String> {
    match parse_iso_datetime(s)? {
        ParsedDateTime::Naive(nd) => {
            let micro = nd.and_utc().timestamp_subsec_micros();
            Some(format_naive(nd, micro))
        }
        ParsedDateTime::Aware(dt) => {
            let micro = dt.timestamp_subsec_micros();
            let base = format_naive(dt.naive_local(), micro);
            Some(format!(
                "{base}{}",
                format_offset(dt.offset().local_minus_utc())
            ))
        }
    }
}

pub fn date(value: Option<&Value>) -> Option<String> {
    let v = value?;
    if let Some(n) = integer(Some(v)) {
        return timestamp_iso(n);
    }
    match v {
        Value::String(text) => isoformat_python(text),
        _ => None,
    }
}

static NUMBER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[0-9]+(?:[.,\s][0-9]+)*").expect("valid number pattern"));
static COMPACT_COUNT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[0-9]{1,3}(?:[.,\s][0-9]{3})+\z").expect("valid compact count pattern")
});
static GROUP_SEP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[.,\s]").expect("valid separator pattern"));

pub fn find_numbers(label: &str) -> Vec<String> {
    NUMBER_RE
        .find_iter(label)
        .map(|m| m.as_str().to_owned())
        .collect()
}

pub fn is_compact_count(raw: &str) -> bool {
    COMPACT_COUNT_RE.is_match(raw)
}

pub fn strip_group_separators(raw: &str) -> String {
    GROUP_SEP_RE.replace_all(raw, "").into_owned()
}

pub fn set_field(doc: &mut Value, key: &str, value: Value) {
    if let Value::Object(map) = doc {
        map.insert(key.to_owned(), value);
    }
}

pub fn set_metric(doc: &mut Value, key: &str, value: u64) {
    if let Some(Value::Object(map)) = doc.get_mut("metrics") {
        map.insert(key.to_owned(), json_u64(value));
    }
}

pub fn replace_metrics(doc: &mut Value, rows: Vec<(&str, u64)>) {
    let mut map = serde_json::Map::new();
    for (key, value) in rows {
        map.insert(key.to_owned(), json_u64(value));
    }
    set_field(doc, "metrics", Value::Object(map));
}

pub fn nullable_string(text: &str) -> Value {
    if text.is_empty() {
        Value::Null
    } else {
        Value::String(text.to_owned())
    }
}

pub fn push_field(doc: &mut Value, field: &str, value: Value) {
    if let Some(Value::Array(rows)) = doc.get_mut(field) {
        rows.push(value);
    }
}

pub fn get_opt<'a>(value: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
    get(value?, keys)
}

pub fn py_or_last<'a, I>(values: I) -> Option<&'a Value>
where
    I: IntoIterator<Item = Option<&'a Value>>,
{
    let mut last = None;
    for value in values {
        match value {
            Some(v) if py_truthy(v) => return Some(v),
            Some(v) => last = Some(v),
            None => last = None,
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dates_match_python() {
        assert_eq!(
            date(Some(&json!(1700000000))).as_deref(),
            Some("2023-11-14T22:13:20+00:00")
        );
        assert_eq!(
            date(Some(&json!(1700000000123_i64))).as_deref(),
            Some("2023-11-14T22:13:20.123000+00:00")
        );
        assert_eq!(
            date(Some(&json!("2014-06-30T12:00:00Z"))).as_deref(),
            Some("2014-06-30T12:00:00+00:00")
        );
        assert_eq!(
            date(Some(&json!("2014-06-30"))).as_deref(),
            Some("2014-06-30T00:00:00")
        );
        assert_eq!(
            date(Some(&json!("2014-06-30 12:00:00.123456789+02:00"))).as_deref(),
            Some("2014-06-30T12:00:00.123456+02:00")
        );
        assert_eq!(
            date(Some(&json!("2023-01-01T00:00:00+00"))).as_deref(),
            Some("2023-01-01T00:00:00+00:00")
        );
        assert_eq!(
            date(Some(&json!("2023-W01-1"))).as_deref(),
            Some("2023-01-02T00:00:00")
        );
        assert_eq!(date(Some(&json!(999999999999_i64))), None);
    }

    #[test]
    fn integers_and_truthiness() {
        assert_eq!(integer(Some(&json!("00123"))), Some(123));
        assert_eq!(integer(Some(&json!(-2))), None);
        assert_eq!(integer(Some(&json!(123))), Some(123));
        assert_eq!(integer(Some(&json!(1.5))), None);
        assert!(!py_truthy(&json!({})));
        assert!(py_truthy(&json!({"a": 1})));
        assert!(py_truthy(&json!([0])));
    }
}
