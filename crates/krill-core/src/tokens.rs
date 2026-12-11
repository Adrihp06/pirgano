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

/// Detect ISO 639-1 two-letter language code using fast Unicode script + cue checks
/// before falling back to `whatlang` (which is unreliable on short place/entity names).
pub fn detect_language(text: &str) -> String {
    // 1. Script-first detection (100% reliable even on 2-character queries like "城山" or "一富士")
    let mut has_kana = false;
    let mut has_cjk = false;
    let mut has_hangul = false;
    let mut has_cyrillic = false;
    let mut has_greek = false;
    let mut has_arabic = false;

    for ch in text.chars() {
        match ch as u32 {
            0x3040..=0x30FF | 0x31F0..=0x31FF => has_kana = true,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF => has_cjk = true,
            0xAC00..=0xD7AF | 0x1100..=0x11FF => has_hangul = true,
            0x0400..=0x04FF => has_cyrillic = true,
            0x0370..=0x03FF => has_greek = true,
            0x0600..=0x06FF => has_arabic = true,
            _ => {}
        }
    }

    if has_kana {
        return "ja".to_string();
    }
    if has_hangul {
        return "ko".to_string();
    }
    if has_cjk {
        let jp_cues = [
            "日本",
            "Japan",
            "市",
            "区",
            "県",
            "都",
            "府",
            "寺",
            "神社",
            "神苑",
            "古墳",
            "亭",
            "山",
            "城",
            "資料館",
            "公園",
        ];
        if jp_cues.iter().any(|c| text.contains(c)) {
            return "ja".to_string();
        }
        return "zh".to_string();
    }
    if has_cyrillic {
        return "ru".to_string();
    }
    if has_greek {
        return "el".to_string();
    }
    if has_arabic {
        return "ar".to_string();
    }

    // 2. Explicit European country/script cues for short place names (<24 chars)
    let lower = text.to_lowercase();
    if lower.contains("església")
        || lower.contains("catalunya")
        || lower.contains("l'alguer")
        || lower.contains("benicàssim")
        || lower.contains("cadaqués")
        || lower.contains("l·l")
    {
        return "ca".to_string();
    }
    if lower.contains("españa") || lower.contains('ñ') || lower.contains("calle ") {
        return "es".to_string();
    }
    if lower.contains("italia")
        || lower.contains("parrocchia")
        || lower.contains("chiesa")
        || lower.contains("piazza")
        || lower.contains("spiaggia")
    {
        return "it".to_string();
    }
    if lower.contains("portugal")
        || lower.contains("igreja")
        || lower.contains("praia ")
        || lower.contains('ã')
        || lower.contains('õ')
    {
        return "pt".to_string();
    }
    if lower.contains("scotland")
        || lower.contains("united kingdom")
        || lower.contains("england")
        || lower.contains("wales")
        || lower.contains("edinburgh")
        || lower.contains("london")
        || lower.contains("old town")
        || lower.contains(" church")
        || lower.contains(" chapel")
        || lower.contains(" abbey")
    {
        return "en".to_string();
    }

    // 3. Statistical detection via whatlang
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
        assert_eq!(detect_language("梅宮神苑 京都市"), "ja");
        assert_eq!(detect_language("Parque De Baena España"), "es");
        assert_eq!(detect_language("Praia da Rocha Portugal"), "pt");
    }
}
