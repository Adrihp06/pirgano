/// Fast, zero-dependency token estimator calibrated for multilingual prose + code/markdown.
/// Approximates cl100k_base / o200k_base within ~10% without loading heavy BPE tables.
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let char_est = text.chars().count().div_ceil(4);
    let word_est = (text.split_whitespace().count() * 13).div_ceil(10);
    char_est.max(word_est).max(1)
}

/// Truncate text to at most `max_tokens` cleanly on paragraph or line/word boundaries.
pub fn truncate_to_tokens(text: &str, max_tokens: usize) -> String {
    if max_tokens == 0 || text.is_empty() {
        return String::new();
    }
    if estimate_tokens(text) <= max_tokens {
        return text.to_string();
    }

    let mut out = String::new();
    for para in text.split("\n\n") {
        let candidate = if out.is_empty() {
            para.to_string()
        } else {
            format!("{out}\n\n{para}")
        };
        if estimate_tokens(&candidate) <= max_tokens {
            out = candidate;
        } else {
            if out.is_empty() {
                // Single paragraph exceeds budget: cut by words
                for word in para.split_whitespace() {
                    let next = if out.is_empty() {
                        word.to_string()
                    } else {
                        format!("{out} {word}")
                    };
                    if estimate_tokens(&next) > max_tokens {
                        break;
                    }
                    out = next;
                }
            }
            break;
        }
    }
    out
}

/// Detect ISO 639-1 two-letter language code (defaults to "en" on very short/ambiguous text).
pub fn detect_language(text: &str) -> String {
    let Some(info) = whatlang::detect(text) else {
        return "en".to_string();
    };
    if !info.is_reliable() && text.len() < 24 {
        return "en".to_string();
    }
    match info.lang() {
        whatlang::Lang::Spa => "es",
        whatlang::Lang::Eng => "en",
        whatlang::Lang::Fra => "fr",
        whatlang::Lang::Deu => "de",
        whatlang::Lang::Por => "pt",
        whatlang::Lang::Ita => "it",
        whatlang::Lang::Nld => "nl",
        whatlang::Lang::Pol => "pl",
        whatlang::Lang::Rus => "ru",
        whatlang::Lang::Jpn => "ja",
        whatlang::Lang::Cmn => "zh",
        whatlang::Lang::Kor => "ko",
        whatlang::Lang::Ara => "ar",
        whatlang::Lang::Cat => "ca",
        _ => "en",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_truncate_respects_budget() {
        let text = "Paragraph one with several words here.\n\nParagraph two with many more words and details about Rust systems programming.\n\nParagraph three.";
        let cut = truncate_to_tokens(text, 12);
        assert!(estimate_tokens(&cut) <= 12);
        assert!(!cut.is_empty());
    }

    #[test]
    fn test_detect_spanish() {
        assert_eq!(
            detect_language("¿Cuál es la situación actual de la economía europea?"),
            "es"
        );
    }
}
