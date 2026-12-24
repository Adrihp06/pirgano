mod lang;
pub use lang::{detect_language, page_language};

/// Shared folding table for search fusion and passage retrieval. Use the
/// original spelling in source excerpts and entity identifiers.
pub fn fold_letter(c: char) -> char {
    match c.to_lowercase().next().unwrap_or(c) {
        'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        'ñ' => 'n',
        'ç' | 'ć' | 'č' => 'c',
        'ø' => 'o',
        'ł' => 'l',
        'đ' => 'd',
        'å' => 'a',
        'ź' | 'ż' | 'ž' => 'z',
        'š' | 'ś' => 's',
        other => other,
    }
}

/// Fast, zero-dependency token estimator calibrated for multilingual prose + code/markdown.
/// Approximates cl100k_base / o200k_base within ~10% without loading heavy BPE tables.
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    estimate_counts(text.chars().count(), text.split_whitespace().count())
}

fn estimate_counts(chars: usize, words: usize) -> usize {
    chars.div_ceil(4).max((words * 13).div_ceil(10))
}

/// Truncate text to at most `max_tokens` cleanly on paragraph or line/word boundaries.
pub fn truncate_to_tokens(text: &str, max_tokens: usize) -> String {
    if max_tokens == 0 || text.is_empty() {
        return String::new();
    }
    if estimate_tokens(text) <= max_tokens {
        return text.to_string();
    }

    // Whitespace separators preserve word boundaries. Count only the new
    // fragment instead of allocating and rescanning the entire prefix.
    let mut out = String::new();
    let (mut chars, mut words) = (0, 0);
    for para in text.split("\n\n") {
        let next_chars = chars + if out.is_empty() { 0 } else { 2 } + para.chars().count();
        let next_words = words + para.split_whitespace().count();
        if estimate_counts(next_chars, next_words) <= max_tokens {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(para);
            chars = next_chars;
            words = next_words;
            continue;
        }
        if out.is_empty() {
            for (i, word) in para.split_whitespace().enumerate() {
                chars += usize::from(i > 0) + word.chars().count();
                if estimate_counts(chars, i + 1) > max_tokens {
                    break;
                }
                if i > 0 {
                    out.push(' ');
                }
                out.push_str(word);
            }
        }
        break;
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
    fn truncate_preserves_separators_and_unicode() {
        assert_eq!(truncate_to_tokens("α   β\tγ δ ε", 4), "α β γ");
        assert_eq!(
            truncate_to_tokens("一二\n\n三四\n\nlong paragraph here", 3),
            "一二\n\n三四"
        );
        assert_eq!(truncate_to_tokens("a\n\n\n\nbcd more words", 2), "a\n\n");
        assert_eq!(truncate_to_tokens("oversized", 1), "");
        assert_eq!(truncate_to_tokens("", 0), "");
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
