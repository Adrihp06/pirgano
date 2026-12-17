//! Small Python-compatible formatting helpers. The reports are compared with the
//! original Python scripts, so JSON layout, float rendering and round-half-even
//! matter more than the usual Rust defaults.

use serde_json::Value;

pub fn round_digits(value: f64, digits: i32) -> f64 {
    if !value.is_finite() {
        return value;
    }
    format!("{:.*}", digits.max(0) as usize, value)
        .parse::<f64>()
        .unwrap_or(value)
}

pub fn round_int(value: f64) -> i64 {
    value.round_ties_even() as i64
}

/// CPython 3.12+ built-in sum() for floats uses Neumaier compensated summation.
pub fn py_sum_floats(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut result = 0.0f64;
    let mut compensation = 0.0f64;
    for value in values {
        let total = result + value;
        if result.abs() >= value.abs() {
            compensation += (result - total) + value;
        } else {
            compensation += (value - total) + result;
        }
        result = total;
    }
    result + compensation
}

/// Exact floating-point sum expansion (Shewchuk), used where statistics.mean's
/// Fraction-based sum matters before integer rounding.
pub fn exact_sum_floats(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut partials: Vec<f64> = Vec::new();
    for value in values {
        let mut x = value;
        let mut i = 0usize;
        for j in 0..partials.len() {
            let mut y = partials[j];
            if x.abs() < y.abs() {
                std::mem::swap(&mut x, &mut y);
            }
            let hi = x + y;
            let lo = y - (hi - x);
            if lo != 0.0 {
                partials[i] = lo;
                i += 1;
            }
            x = hi;
        }
        partials.truncate(i);
        partials.push(x);
    }
    partials.into_iter().rev().sum()
}

pub fn py_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-Infinity".to_string()
        } else {
            "Infinity".to_string()
        };
    }
    let mut text = format!("{value:?}");
    if let Some(pos) = text.find(['e', 'E']) {
        let mantissa = &text[..pos];
        let exponent: i32 = text[pos + 1..].parse().unwrap_or(0);
        let sign = if exponent < 0 { '-' } else { '+' };
        let digits = exponent.unsigned_abs();
        text = format!("{mantissa}e{sign}{digits:02}");
    } else if !text.contains('.') {
        text.push_str(".0");
    }
    text
}

fn escape_string(text: &str, out: &mut String, ensure_ascii: bool) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if ensure_ascii && (c as u32) > 0x7e => {
                let cp = c as u32;
                if cp <= 0xffff {
                    out.push_str(&format!("\\u{cp:04x}"));
                } else {
                    let rem = cp - 0x1_0000;
                    let hi = 0xd800 + (rem >> 10);
                    let lo = 0xdc00 + (rem & 0x3ff);
                    out.push_str(&format!("\\u{hi:04x}\\u{lo:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_number(number: &serde_json::Number, out: &mut String) {
    if let Some(value) = number.as_i64() {
        out.push_str(&value.to_string());
    } else if let Some(value) = number.as_u64() {
        out.push_str(&value.to_string());
    } else if let Some(value) = number.as_f64() {
        out.push_str(&py_float_repr(value));
    } else {
        out.push_str(&number.to_string());
    }
}

fn write_value(
    value: &Value,
    out: &mut String,
    ensure_ascii: bool,
    indent: Option<usize>,
    level: usize,
) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => write_number(number, out),
        Value::String(text) => escape_string(text, out, ensure_ascii),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            if let Some(width) = indent {
                out.push_str("[\n");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(",\n");
                    }
                    out.push_str(&" ".repeat(width * (level + 1)));
                    write_value(item, out, ensure_ascii, indent, level + 1);
                }
                out.push('\n');
                out.push_str(&" ".repeat(width * level));
                out.push(']');
            } else {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    write_value(item, out, ensure_ascii, indent, level);
                }
                out.push(']');
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            if let Some(width) = indent {
                out.push_str("{\n");
                for (i, (key, item)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push_str(",\n");
                    }
                    out.push_str(&" ".repeat(width * (level + 1)));
                    escape_string(key, out, ensure_ascii);
                    out.push_str(": ");
                    write_value(item, out, ensure_ascii, indent, level + 1);
                }
                out.push('\n');
                out.push_str(&" ".repeat(width * level));
                out.push('}');
            } else {
                out.push('{');
                for (i, (key, item)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    escape_string(key, out, ensure_ascii);
                    out.push_str(": ");
                    write_value(item, out, ensure_ascii, indent, level);
                }
                out.push('}');
            }
        }
    }
}

pub fn dumps(value: &Value, ensure_ascii: bool, indent: Option<usize>) -> String {
    let mut out = String::new();
    write_value(value, &mut out, ensure_ascii, indent, 0);
    out
}

pub fn py_repr_string(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

pub fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(number) => {
            if let Some(v) = number.as_i64() {
                v.to_string()
            } else if let Some(v) = number.as_u64() {
                v.to_string()
            } else if let Some(v) = number.as_f64() {
                py_float_repr(v)
            } else {
                number.to_string()
            }
        }
        Value::String(text) => py_repr_string(text),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(key, value)| format!("{}: {}", py_repr_string(key), py_repr(value)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
    }
}

pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => py_repr(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_layout_matches_python_defaults() {
        let value = json!({"a": 1, "b": [true, null, "é"], "c": 1.0});
        assert_eq!(
            dumps(&value, true, None),
            r#"{"a": 1, "b": [true, null, "\u00e9"], "c": 1.0}"#
        );
        assert_eq!(
            dumps(&value, false, None),
            "{\"a\": 1, \"b\": [true, null, \"é\"], \"c\": 1.0}"
        );
        assert_eq!(
            dumps(&json!({"a": [1, 2]}), true, Some(1)),
            "{\n \"a\": [\n  1,\n  2\n ]\n}"
        );
    }

    #[test]
    fn python_repr_and_rounding() {
        assert_eq!(py_repr(&json!({"bing": 2})), "{'bing': 2}");
        assert_eq!(py_str(&Value::Null), "None");
        assert_eq!(py_str(&json!(3.0)), "3.0");
        assert_eq!(round_digits(1.23456, 3), 1.235);
        assert_eq!(round_digits(0.5, 0), 0.0);
        assert_eq!(round_digits(1.5, 0), 2.0);
        assert_eq!(round_digits(2.5, 0), 2.0);
    }
}
