//! Opt-in checks for amounts, dates and currencies. Values are never rewritten.
use crate::FieldType;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq)]
pub(crate) struct Value {
    /// Canonical number or ISO date. Empty for a bare currency.
    main: String,
    currency: Option<&'static str>,
}

/// Values agree when they match and their currencies can be the same one.
pub(crate) fn agree(a: &Value, b: &Value) -> bool {
    a.main == b.main && compatible(a.currency, b.currency)
}

fn compatible(a: Option<&str>, b: Option<&str>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return true;
    };
    let covers = |symbol: &str, code: &str| match symbol {
        "$" => matches!(
            code,
            "USD" | "CAD" | "AUD" | "NZD" | "MXN" | "HKD" | "SGD" | "COP" | "ARS" | "CLP"
        ),
        "¥" => matches!(code, "JPY" | "CNY"),
        _ => false,
    };
    a == b || covers(a, b) || covers(b, a)
}

fn currency(raw: &str) -> Option<&'static str> {
    const CODES: [&str; 22] = [
        "USD", "GBP", "JPY", "CNY", "CHF", "CAD", "AUD", "NZD", "MXN", "HKD", "SGD", "SEK", "NOK",
        "DKK", "PLN", "CZK", "HUF", "BRL", "INR", "COP", "ARS", "CLP",
    ];
    let raw = raw.trim();
    match raw.to_lowercase().as_str() {
        "€" | "eur" | "euro" | "euros" => Some("EUR"),
        "$" | "dollar" | "dollars" | "dólar" | "dólares" => Some("$"),
        "us$" => Some("USD"),
        "£" => Some("GBP"),
        "¥" => Some("¥"),
        _ => CODES.into_iter().find(|c| c.eq_ignore_ascii_case(raw)),
    }
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// `1.234,56`, `1,234.56`, `1 234,56`. A lone separator before exactly three digits groups thousands.
fn number(body: &str) -> Option<String> {
    let body = body.replace(['\u{a0}', '\u{202f}', '\''], " ");
    let decimal = body.rfind(['.', ',']).filter(|&i| {
        let sep = char::from(body.as_bytes()[i]);
        let other = if sep == '.' { ',' } else { '.' };
        let grouping = body.matches(sep).count() > 1
            || (!body.contains([other, ' '])
                && body.len() - i - 1 == 3
                && (1..=3).contains(&i)
                && &body[..i] != "0");
        !grouping
    });
    let (integer, fraction) = match decimal {
        Some(i) => (&body[..i], &body[i + 1..]),
        None => (body.as_str(), ""),
    };
    if decimal.is_some() && !digits(fraction) {
        return None;
    }
    let sep = integer.chars().find(|c| !c.is_ascii_digit()).unwrap_or(' ');
    let groups = integer.split(sep).collect::<Vec<_>>();
    if !groups.iter().all(|g| digits(g))
        || (groups.len() > 1 && (groups[0].len() > 3 || groups[1..].iter().any(|g| g.len() != 3)))
    {
        return None;
    }
    let joined = groups.concat();
    let integer = joined.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    let mut out = if integer.is_empty() { "0" } else { integer }.to_string();
    if !fraction.is_empty() {
        out.push('.');
        out.push_str(fraction);
    }
    Some(out)
}

fn amount(raw: &str) -> Option<Value> {
    let start = raw.find(|c: char| c.is_ascii_digit())?;
    let end = raw.rfind(|c: char| c.is_ascii_digit())? + 1;
    let mut prefix = raw[..start].trim().to_string();
    let negative = prefix.contains(['-', '−']);
    if negative {
        prefix = prefix.replacen(['-', '−'], "", 1);
    }
    let mut code = None;
    for part in [
        prefix.trim(),
        raw[end..].trim().trim_end_matches(['.', ';']),
    ] {
        if part.is_empty() {
            continue;
        }
        let found = currency(part)?;
        if !compatible(code, Some(found)) {
            return None;
        }
        // Keep the specific code over an ambiguous symbol.
        if code.is_none_or(|c| matches!(c, "$" | "¥")) {
            code = Some(found);
        }
    }
    let mut main = number(&raw[start..end])?;
    if negative && main != "0" {
        main.insert(0, '-');
    }
    Some(Value {
        main,
        currency: code,
    })
}

fn month(word: &str) -> Option<u32> {
    const ES: [&str; 12] = [
        "enero",
        "febrero",
        "marzo",
        "abril",
        "mayo",
        "junio",
        "julio",
        "agosto",
        "septiembre",
        "octubre",
        "noviembre",
        "diciembre",
    ];
    const EN: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    if word == "setiembre" || word == "sept" {
        return Some(9);
    }
    (0..12)
        .find(|&i| word == ES[i] || word == EN[i] || word == &EN[i][..3])
        .map(|i| i as u32 + 1)
}

fn iso(year: &str, month: u32, day: &str) -> Option<String> {
    if year.len() != 4 || !digits(year) || !digits(day) || day.len() > 2 {
        return None;
    }
    let (year, day): (u32, u32) = (year.parse().ok()?, day.parse().ok()?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28 + u32::from(leap),
        _ => return None,
    };
    (1..=last)
        .contains(&day)
        .then(|| format!("{year:04}-{month:02}-{day:02}"))
}

/// A date starting at `words[0]`: words consumed and the date, `None` if it is not on the calendar.
fn date_at(words: &[&str]) -> Option<(usize, Option<String>)> {
    let first = *words.first()?;
    let numeric = first.split('t').next().unwrap_or(first);
    for sep in ['-', '/', '.'] {
        let p = numeric.split(sep).collect::<Vec<_>>();
        if p.len() != 3 || !p.iter().all(|x| digits(x)) {
            continue;
        }
        // Day first, except for the unambiguous year-first form.
        let (y, m, d) = if p[0].len() == 4 {
            (p[0], p[1], p[2])
        } else if p[2].len() == 4 {
            (p[2], p[1], p[0])
        } else {
            continue;
        };
        return Some((1, m.parse().ok().and_then(|m| iso(y, m, d))));
    }
    let day = |w: &str| {
        let d = ["st", "nd", "rd", "th"]
            .iter()
            .find_map(|s| w.strip_suffix(s))
            .unwrap_or(w);
        (digits(d) && d.len() <= 2).then(|| d.to_string())
    };
    let year = |w: &str| digits(w) && w.len() == 4;
    let at = |i: usize| words.get(i).copied().unwrap_or("");
    let skip = |i: usize| i + usize::from(matches!(at(i), "de" | "del" | "of"));
    if let Some(d) = day(first) {
        let m = skip(1);
        let y = skip(m + 1);
        if let Some(number) = month(at(m))
            && year(at(y))
        {
            return Some((y + 1, iso(at(y), number, &d)));
        }
    } else if let Some(number) = month(first)
        && let Some(d) = day(at(1))
        && year(at(2))
    {
        return Some((3, iso(at(2), number, &d)));
    }
    None
}

/// Text around the date is allowed (times, "until"), a second date is not.
fn date(raw: &str) -> Option<Value> {
    let lower = raw.to_lowercase();
    let words = lower
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>();
    let mut found = Vec::new();
    let mut i = 0;
    while i < words.len() {
        match date_at(&words[i..]) {
            Some((used, value)) => {
                found.push(value);
                i += used;
            }
            None => i += 1,
        }
    }
    let [Some(main)] = found.as_slice() else {
        return None;
    };
    Some(Value {
        main: main.clone(),
        currency: None,
    })
}

pub(crate) fn parse(kind: FieldType, raw: &str) -> Option<Value> {
    match kind {
        FieldType::Amount => amount(raw),
        FieldType::Date => date(raw),
        FieldType::Currency => currency(raw).map(|c| Value {
            main: String::new(),
            currency: Some(c),
        }),
    }
}

/// Set `_invalid` and `_conflicts` to comma-separated field names.
pub(crate) fn check(
    types: &BTreeMap<String, FieldType>,
    same: &[Vec<String>],
    row: &mut BTreeMap<String, String>,
) {
    // Reused PDF fields may carry flags computed against an earlier listing.
    row.remove("_invalid");
    row.remove("_conflicts");
    let mut invalid = BTreeSet::new();
    let mut conflicts = row
        .get("_pdf_conflicts")
        .into_iter()
        .flat_map(|s| s.split(','))
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
    let mut typed = Vec::new();
    for (name, &kind) in types {
        let Some(raw) = row.get(name) else { continue };
        match parse(kind, raw) {
            Some(value) => typed.push((name, kind, value)),
            None => {
                invalid.insert(name.clone());
            }
        }
    }
    // An amount naming one currency cannot sit beside a currency field naming another.
    for (a, _, amount) in typed.iter().filter(|t| matches!(t.1, FieldType::Amount)) {
        for (c, _, code) in typed.iter().filter(|t| matches!(t.1, FieldType::Currency)) {
            if !compatible(amount.currency, code.currency) {
                conflicts.extend([(*a).clone(), (*c).clone()]);
            }
        }
    }
    for group in same {
        let kind = group.iter().find_map(|n| types.get(n).copied());
        let mut values: Vec<(&String, Value)> = Vec::new();
        for name in group {
            let Some(raw) = row.get(name) else { continue };
            let value = match kind {
                Some(kind) => parse(kind, raw),
                None => Some(Value {
                    main: raw
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .to_lowercase(),
                    currency: None,
                }),
            };
            let Some(value) = value else {
                invalid.insert(name.clone());
                continue;
            };
            for (other, seen) in &values {
                if !agree(seen, &value) {
                    conflicts.extend([(*other).clone(), name.clone()]);
                }
            }
            values.push((name, value));
        }
    }
    for (key, names) in [("_invalid", invalid), ("_conflicts", conflicts)] {
        if !names.is_empty() {
            row.insert(key.into(), names.into_iter().collect::<Vec<_>>().join(","));
        }
    }
}

/// Compare only typed fields of records with an explicitly chosen common identity.
pub(crate) fn compare_documents(
    rows: &mut [crate::Fields],
    key: &str,
    types: &BTreeMap<String, FieldType>,
) {
    let mut flags = vec![BTreeSet::new(); rows.len()];
    for (name, kind) in types {
        let mut seen: BTreeMap<&str, Vec<(usize, Value)>> = BTreeMap::new();
        for (index, row) in rows.iter().enumerate() {
            let Some(id) = row.get(key).filter(|id| !id.trim().is_empty()) else {
                continue;
            };
            let Some(value) = row.get(name).and_then(|v| parse(*kind, v)) else {
                continue;
            };
            let previous = seen.entry(id).or_default();
            for (other, prior) in previous.iter() {
                if !agree(&value, prior) {
                    flags[index].insert(name.clone());
                    flags[*other].insert(name.clone());
                }
            }
            previous.push((index, value));
        }
    }
    for (row, names) in rows.iter_mut().zip(flags) {
        row.remove("_document_conflicts");
        if !names.is_empty() {
            row.insert(
                "_document_conflicts".into(),
                names.into_iter().collect::<Vec<_>>().join(","),
            );
        }
    }
}

#[test]
fn separate_documents_with_a_shared_id() {
    let row = |id: &str, amount: &str| {
        crate::Fields::from([("id".into(), id.into()), ("amount".into(), amount.into())])
    };
    let mut rows = [row("a", "100"), row("b", "90"), row("a", "95")];
    compare_documents(
        &mut rows,
        "id",
        &BTreeMap::from([("amount".into(), FieldType::Amount)]),
    );
    assert_eq!(rows[0]["_document_conflicts"], "amount");
    assert_eq!(rows[2]["_document_conflicts"], "amount");
    assert!(!rows[1].contains_key("_document_conflicts"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn main_of(kind: FieldType, raw: &str) -> Option<String> {
        parse(kind, raw).map(|v| v.main)
    }

    #[test]
    fn amounts() {
        for (raw, want) in [
            ("1.234.567,89 €", "1234567.89"),
            ("$1,234.50", "1234.5"),
            ("1 234,56 EUR.", "1234.56"),
            ("1.234", "1234"),
            ("0.125", "0.125"),
            ("12,50", "12.5"),
            ("-€ 5", "-5"),
        ] {
            assert_eq!(
                main_of(FieldType::Amount, raw).as_deref(),
                Some(want),
                "{raw}"
            );
        }
        for raw in ["", "n/a", "1.2.3", "1,234.567,8", "12 apples", "€ 5 USD"] {
            assert_eq!(main_of(FieldType::Amount, raw), None, "{raw}");
        }
    }

    #[test]
    fn dates() {
        for raw in [
            "2026-11-05",
            "2026-11-05T14:00:00Z",
            "05/11/2026",
            "Hasta las 14:00 horas del 5 de noviembre de 2026",
            "November 5th, 2026",
            "5 Nov 2026.",
        ] {
            assert_eq!(
                main_of(FieldType::Date, raw).as_deref(),
                Some("2026-11-05"),
                "{raw}"
            );
        }
        assert!(main_of(FieldType::Date, "29/02/2028").is_some());
        for raw in [
            "29/02/2026",
            "12/25/2026",
            "5 de noviembre",
            "1/1/2026 - 2/1/2026",
        ] {
            assert_eq!(main_of(FieldType::Date, raw), None, "{raw}");
        }
    }

    #[test]
    fn row_reports_invalid_and_contradicting_fields() {
        let types = BTreeMap::from([
            ("a".to_string(), FieldType::Amount),
            ("c".to_string(), FieldType::Currency),
            ("d".to_string(), FieldType::Date),
        ]);
        let same = vec![vec!["a".to_string(), "b".to_string()]];
        let row = |pairs: &[(&str, &str)]| {
            let mut row = pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>();
            check(&types, &same, &mut row);
            row
        };
        let ok = row(&[("a", "1.000 €"), ("b", "1000,00 EUR"), ("c", "euros")]);
        assert!(!ok.contains_key("_invalid") && !ok.contains_key("_conflicts"));
        let bad = row(&[("a", "1.000 €"), ("b", "999"), ("c", "USD"), ("d", "soon")]);
        assert_eq!(bad["_invalid"], "d");
        assert_eq!(bad["_conflicts"], "a,b,c");
        let fixed = row(&[("a", "1"), ("_invalid", "a"), ("_conflicts", "a,b")]);
        assert!(!fixed.contains_key("_invalid") && !fixed.contains_key("_conflicts"));
    }
}
