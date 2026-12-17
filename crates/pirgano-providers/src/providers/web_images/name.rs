//! Whole-word name matching for web image engines.

use percent_encoding::percent_decode_str;
use std::collections::HashSet;

const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "best", "by", "can", "de", "del", "des", "di", "da",
    "das", "der", "die", "do", "does", "el", "en", "for", "from", "gli", "il", "in", "into", "is",
    "la", "las", "le", "les", "lo", "los", "mit", "near", "of", "on", "or", "para", "per", "por",
    "pour", "que", "sur", "that", "the", "this", "to", "top", "una", "und", "une", "uno", "von",
    "was", "were", "what", "when", "where", "which", "who", "why", "with", "y", "you", "your",
];

/// The subject appears in title, alt or a percent-decoded URL as whole word(s).
pub(super) fn subject_matches(
    subject: &str,
    title: &str,
    alt: Option<&str>,
    page_url: &str,
    image_url: &str,
) -> bool {
    let subject = fold_name(subject.trim());
    if subject.is_empty() {
        return false;
    }
    let page = percent_decode_str(page_url).decode_utf8_lossy();
    let image = percent_decode_str(image_url).decode_utf8_lossy();
    let fields = [title, alt.unwrap_or(""), page.as_ref(), image.as_ref()];
    if contains_cjk(&subject) {
        let needle: String = subject.chars().filter(|c| !c.is_whitespace()).collect();
        if needle.is_empty() {
            return false;
        }
        return fields.iter().any(|field| {
            let haystack: String = fold_name(field)
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            haystack.contains(&needle)
        });
    }
    let needle = words(&subject);
    if needle.is_empty() {
        return false;
    }
    let needle = format!(" {needle} ");
    fields.iter().any(|field| {
        let haystack = words(&fold_name(field));
        !haystack.is_empty() && format!(" {haystack} ").contains(&needle)
    })
}

/// Distinctive query terms in order, folded and lowercased.
pub(super) fn query_distinctive_terms(query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut terms = Vec::new();
    for raw in fold_name(query).split(|c: char| !c.is_alphanumeric()) {
        if raw.is_empty() {
            continue;
        }
        if !contains_cjk(raw) && STOPWORDS.contains(&raw) {
            continue;
        }
        if seen.insert(raw.to_owned()) {
            terms.push(raw.to_owned());
        }
    }
    terms
}

/// At least half of the query terms match, including the first one.
pub(super) fn query_terms_match(
    terms: &[String],
    title: &str,
    alt: Option<&str>,
    page_url: &str,
    image_url: &str,
) -> bool {
    if terms.is_empty() {
        return true;
    }
    let matched = terms
        .iter()
        .filter(|term| subject_matches(term, title, alt, page_url, image_url))
        .count();
    subject_matches(&terms[0], title, alt, page_url, image_url)
        && matched.saturating_mul(2) >= terms.len()
}

fn words(folded: &str) -> String {
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn fold_name(raw: &str) -> String {
    crate::providers::poison::fold(raw)
        .chars()
        .map(|c| match c {
            'ý' | 'ÿ' => 'y',
            'č' | 'ć' => 'c',
            'đ' => 'd',
            'ğ' => 'g',
            'ł' => 'l',
            'ń' => 'n',
            'ř' => 'r',
            'ś' => 's',
            'š' => 's',
            'ş' => 's',
            'ž' | 'ź' | 'ż' => 'z',
            'ı' => 'i',
            'ø' => 'o',
            c => c,
        })
        .collect()
}

fn contains_cjk(raw: &str) -> bool {
    raw.chars().any(|c| {
        matches!(c as u32,
            0x1100..=0x11FF
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3130..=0x318F
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_words_and_separators() {
        assert!(subject_matches(
            "Menton",
            "Menton - Things to do",
            None,
            "https://example.org/menton",
            "https://img.example.org/a.jpg"
        ));
        assert!(!subject_matches(
            "Menton",
            "Mentoan Nara",
            None,
            "https://example.org/mentoan",
            "https://img.example.org/mentoan.jpg"
        ));
        assert!(subject_matches(
            "Mentoan",
            "Mentoan Nara",
            None,
            "https://example.org/x",
            "https://img.example.org/x.jpg"
        ));
        assert!(!subject_matches(
            "Mentoan",
            "Menton",
            None,
            "https://example.org/menton",
            "https://img.example.org/menton.jpg"
        ));
        for title in ["Roque Nublo", "Roque-Nublo", "Roque_Nublo"] {
            assert!(subject_matches(
                "Roque Nublo",
                title,
                None,
                "https://example.org/x",
                "https://img.example.org/x.jpg"
            ));
        }
        assert!(!subject_matches(
            "Roque Nublo",
            "RoqueNublo",
            None,
            "https://example.org/x",
            "https://img.example.org/x.jpg"
        ));
    }

    #[test]
    fn folds_accents_and_case_for_latin() {
        assert!(subject_matches(
            "Pérez Galdós",
            "TEATRO PEREZ GALDOS",
            None,
            "https://example.org/x",
            "https://img.example.org/x.jpg"
        ));
        assert!(!subject_matches(
            "Pérez",
            "Pereza",
            None,
            "https://example.org/x",
            "https://img.example.org/x.jpg"
        ));
        assert!(subject_matches(
            "Łódź",
            "LODZ",
            None,
            "https://example.org/x",
            "https://img.example.org/x.jpg"
        ));
    }

    #[test]
    fn spaced_cjk_and_voicing_marks() {
        assert!(subject_matches(
            "麺闘庵",
            "麺 闘 庵 奈良",
            None,
            "https://example.jp/x",
            "https://img.example.jp/x.jpg"
        ));
        assert!(subject_matches(
            "麺闘庵 奈良",
            "麺 闘 庵 奈良",
            None,
            "https://example.jp/x",
            "https://img.example.jp/x.jpg"
        ));
        assert!(!subject_matches(
            "麺闘庵",
            "麺 闘 東京",
            None,
            "https://example.jp/x",
            "https://img.example.jp/x.jpg"
        ));
        assert!(!subject_matches(
            "かき",
            "がき",
            None,
            "https://example.jp/x",
            "https://img.example.jp/x.jpg"
        ));
        assert!(!subject_matches(
            "かき",
            "か ぎ",
            None,
            "https://example.jp/x",
            "https://img.example.jp/x.jpg"
        ));
        assert!(subject_matches(
            "がき",
            "が き",
            None,
            "https://example.jp/x",
            "https://img.example.jp/x.jpg"
        ));
    }

    #[test]
    fn percent_decoded_urls_and_alt() {
        assert!(subject_matches(
            "Roque Nublo",
            "Gran Canaria",
            Some("Roque Nublo rock"),
            "https://example.org/x",
            "https://img.example.org/x.jpg"
        ));
        assert!(subject_matches(
            "Roque Nublo",
            "Gran Canaria",
            None,
            "https://example.org/Roque%20Nublo",
            "https://img.example.org/x.jpg"
        ));
        assert!(subject_matches(
            "麺闘庵",
            "Nara",
            None,
            "https://example.jp/x",
            "https://img.example.jp/%E9%BA%BA%E9%97%98%E5%BA%B5.jpg"
        ));
    }

    #[test]
    fn query_terms_require_first_and_half() {
        let terms = query_distinctive_terms("Mentoan Nara");
        assert_eq!(terms, ["mentoan", "nara"]);
        assert!(!query_terms_match(
            &terms,
            "Menton in France",
            None,
            "https://example.org/menton",
            "https://img.example.org/a.jpg"
        ));
        assert!(query_terms_match(
            &terms,
            "Mentoan Nara ramen",
            None,
            "https://example.org/x",
            "https://img.example.org/a.jpg"
        ));
        let terms = query_distinctive_terms("Roque Nublo Gran Canaria");
        assert_eq!(terms[0], "roque");
        assert!(!query_terms_match(
            &terms,
            "Roque only",
            None,
            "https://example.org/x",
            "https://img.example.org/a.jpg"
        ));
        assert!(query_terms_match(
            &terms,
            "Roque Nublo Gran Canaria",
            None,
            "https://example.org/x",
            "https://img.example.org/a.jpg"
        ));
    }
}
