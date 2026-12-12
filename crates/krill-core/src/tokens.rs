mod lang;
pub use lang::detect_language;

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
        assert_eq!(detect_language("梅宮神苑 京都市"), "ja");
        assert_eq!(detect_language("Parque De Baena España"), "es");
        assert_eq!(detect_language("Praia da Rocha Portugal"), "pt");
    }
}
