use serde_json::Value;

pub fn is_py_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

pub fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

pub fn py_strip_string(s: &str) -> String {
    py_strip(s).to_string()
}

pub fn py_len(s: &str) -> usize {
    s.chars().count()
}

pub fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub fn py_repr_str(s: &str) -> String {
    let use_double = s.contains('\'') && !s.contains('"');
    let quote = if use_double { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || (c as u32) == 0x7f || ('\u{80}'..='\u{a0}').contains(&c) => {
                let n = c as u32;
                out.push_str(&format!("\\x{n:02x}"));
            }
            c if c.is_control() => {
                let n = c as u32;
                if n <= 0xff {
                    out.push_str(&format!("\\x{n:02x}"));
                } else if n <= 0xffff {
                    out.push_str(&format!("\\u{n:04x}"));
                } else {
                    out.push_str(&format!("\\U{n:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

pub fn py_repr_option(s: Option<&str>) -> String {
    match s {
        Some(v) => py_repr_str(v),
        None => "None".to_string(),
    }
}

pub struct Budget {
    pub remaining: i64,
    pub truncated: bool,
}

pub fn clip(value: Value, budget: &mut Budget) -> Value {
    match value {
        Value::String(s) => {
            let mut length = py_len(&s) as i64;
            let mut text = s;
            if length > 200 && length > budget.remaining {
                let keep = budget.remaining.max(200) as usize;
                text = take_chars(&text, keep);
                budget.truncated = true;
                length = keep as i64;
            }
            budget.remaining -= length;
            Value::String(text)
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                out.insert(key, clip(value, budget));
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                if budget.remaining <= 0 {
                    budget.truncated = true;
                    break;
                }
                out.push(clip(item, budget));
            }
            Value::Array(out)
        }
        other => other,
    }
}
