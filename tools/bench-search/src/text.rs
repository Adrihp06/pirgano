//! Unicode folding, evidence matching and place-name normalization shared by the
//! agent, places and discovery benchmarks.

use fancy_regex::Regex;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::canonical_combining_class;

pub fn casefold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            'ß' | 'ẞ' => out.push_str("ss"),
            'ς' => out.push('σ'),
            'ſ' => out.push('s'),
            '\u{0149}' => out.push_str("ʼn"),
            '\u{fb00}' => out.push_str("ff"),
            '\u{fb01}' => out.push_str("fi"),
            '\u{fb02}' => out.push_str("fl"),
            '\u{fb03}' => out.push_str("ffi"),
            '\u{fb04}' => out.push_str("ffl"),
            '\u{fb05}' | '\u{fb06}' => out.push_str("st"),
            '\u{0587}' => out.push_str("եւ"),
            _ => {
                for lower in ch.to_lowercase() {
                    out.push(lower);
                }
            }
        }
    }
    out
}

fn py_lower(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        for lower in ch.to_lowercase() {
            out.push(lower);
        }
    }
    out
}

fn strip_combining(iter: impl Iterator<Item = char>) -> String {
    iter.filter(|c| canonical_combining_class(*c) == 0)
        .collect()
}

pub fn fold(text: &str) -> String {
    let stripped = strip_combining(text.nfkd());
    casefold(&stripped)
}

pub fn fold_pattern(pattern: &str) -> String {
    let stripped = strip_combining(pattern.nfkd());
    py_lower(&stripped)
}

pub fn coverage(evidence: &[String], text: &str) -> f64 {
    let folded = fold(text);
    let mut matched = 0usize;
    for group in evidence {
        let pattern = fold_pattern(group);
        let re = Regex::new(&pattern).expect("valid evidence pattern");
        if re.is_match(&folded).unwrap_or(false) {
            matched += 1;
        }
    }
    matched as f64 / evidence.len() as f64
}

pub fn is_latin_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0041..=0x005A
            | 0x0061..=0x007A
            | 0x00C0..=0x00D6
            | 0x00D8..=0x00F6
            | 0x00F8..=0x024F
            | 0x1D00..=0x1D25
            | 0x1E00..=0x1EFF
            | 0x2C60..=0x2C7F
            | 0xA720..=0xA7FF
            | 0xAB30..=0xAB6F
            | 0xFB00..=0xFB06
            | 0xFF21..=0xFF3A
            | 0xFF41..=0xFF5A
            | 0x10780..=0x107BF
            | 0x1DF00..=0x1DFFF
    )
}

pub fn is_latin(text: &str) -> bool {
    let normalized: String = text.nfkc().collect();
    normalized
        .chars()
        .all(|ch| !ch.is_alphabetic() || is_latin_char(ch))
}

pub fn normalize_place(text: &str) -> String {
    let normalized: String = text.nfkc().collect();
    let folded = casefold(&normalized);
    let mut out = String::with_capacity(folded.len());
    for ch in folded.chars() {
        if is_latin_char(ch) {
            let decomposed: String = ch.to_string().nfd().collect();
            for part in decomposed.chars() {
                if part.is_alphanumeric() {
                    out.push(part);
                }
            }
        } else if ch.is_alphanumeric() {
            out.push(ch);
        }
    }
    out
}

pub fn host_of(url: &str) -> String {
    if let Ok(parsed) = url::Url::parse(url)
        && let Some(host) = parsed.host_str()
    {
        return host.to_lowercase();
    }
    String::new()
}

pub fn domain_of(url: &str) -> String {
    let host = host_of(url);
    host.strip_prefix("www.").unwrap_or(&host).to_string()
}

pub fn in_domains(url: &str, domains: &[String]) -> bool {
    let domain = domain_of(url);
    domains
        .iter()
        .any(|suffix| domain == *suffix || domain.ends_with(&format!(".{suffix}")))
}

pub fn strip_combining_nfd(text: &str) -> String {
    strip_combining(text.nfd())
}

pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset;

    #[test]
    fn folding_and_coverage_match_python() {
        assert_eq!(
            fold("Gabriel García Márquez, Straße, º"),
            "gabriel garcia marquez, strasse, o"
        );
        assert_eq!(fold_pattern("S256|º|Straße"), "s256|o|straße");
        assert_eq!(fold_pattern("gather\\(|TaskGroup"), "gather\\(|taskgroup");
        assert_eq!(
            coverage(
                &["garcia marquez".into(), "soledad".into()],
                "Gabriel García Márquez, Soledad"
            ),
            1.0
        );
        assert_eq!(coverage(&["1989".into(), "berlin".into()], "Berlin"), 0.5);
        assert_eq!(fold("İstanbul"), "istanbul");
        assert_eq!(fold("日本語"), "日本語");
    }

    #[test]
    fn every_dataset_evidence_pattern_compiles_and_does_not_match_its_query() {
        for suite in [dataset::agents_suite(), dataset::multilingual_suite()] {
            for query in suite.queries {
                for group in &query.evidence {
                    let pattern = fold_pattern(group);
                    Regex::new(&pattern).unwrap_or_else(|e| panic!("{}: {pattern}: {e}", query.id));
                }
                assert!(
                    coverage(&query.evidence, &query.query) < 1.0,
                    "{} passes on its own query",
                    query.id
                );
            }
        }
    }

    #[test]
    fn places_normalization_keeps_kana_and_strips_latin_accents() {
        assert_eq!(
            normalize_place("Palol d'Onyar, Straße が か\u{3099} ﬁ ㍿"),
            "paloldonyarstrasseががfi株式会社"
        );
        assert!(is_latin("Castell de Palol d'Onyar"));
        assert!(!is_latin("日本語"));
        assert!(!is_latin("Москва"));
        assert_eq!(
            domain_of("https://www.docs.python.org/3"),
            "docs.python.org"
        );
        assert!(in_domains(
            "https://www.docs.python.org/3",
            &["python.org".into()]
        ));
        assert!(!in_domains("https://notpython.org", &["python.org".into()]));
        assert_eq!(percent_decode("a%20b%C3%A9"), "a bé");
    }
}
