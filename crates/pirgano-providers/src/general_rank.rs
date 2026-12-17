//! Ranking score for general (and auto) searches.
//!
//! The places scoring (`compute_entity_match`) weighs every query word the same, counts question
//! words ("how", "does", "qué") as topic words, drops one-letter words ("vitamin D") and matches
//! substrings ("art" in "start"). For general queries that let "10 Best Hiking Trails in the
//! World" outrank Dolomites pages, and "Vitamin B deficiency" score a perfect match for "symptoms
//! of vitamin D deficiency".
//!
//! This score is a weighted sum fitted offline (`pirgano replay` over 80 recorded queries graded by
//! an LLM judge, dev/test split): query terms found in the title, terms found only in the snippet
//! or URL, the share of title words that come from the query (a page *about* the topic), and the
//! RRF fusion score. It raised DCG@10 from 4.54 to 4.73 on both halves. `entity_match` is still
//! computed the old way for the filters that read it.

const W_TITLE: f64 = 1.0;
const W_BODY: f64 = 0.6;
const W_PRECISION: f64 = 0.4;
const W_RRF: f64 = 0.6;

/// Function words in the languages Pirgano sees most; they say nothing about the topic.
const STOPWORDS: &[&str] = &[
    // one-letter articles and conjunctions ("a", "y", "e", "o"), never a "vitamin d" pair
    "a", "e", "i", "o", "u", "y", // en
    "the", "and", "for", "with", "from", "into", "how", "what", "why", "when", "where", "who",
    "which", "does", "did", "are", "was", "were", "this", "that", "best", "top", "near", "about",
    "can", "you", "your", "not", "its", "vs", // es
    "que", "como", "cual", "cuales", "donde", "cuando", "quien", "los", "las", "del", "una", "uno",
    "unos", "unas", "por", "para", "con", "sin", "sus", "mas", "mejor", "mejores", "hacer", "ver",
    // pt
    "das", "dos", "uma", "com", "nos", "nas", "nao", "melhor", "melhores", // fr
    "les", "des", "une", "pour", "avec", "dans", "sur", "est", "qui", "quoi", "aux", "voir",
    // de
    "der", "die", "das", "und", "mit", "von", "fur", "den", "ist", "wie", "beste", "besten",
    // it
    "per", "che", "gli", "della", "delle",
];

/// Query terms of a general search: folded words of 3+ characters (or numbers) that are not
/// stopwords, plus "word x" pairs for a trailing one-letter word ("vitamin d", "plan b").
pub(crate) struct GeneralTerms {
    terms: Vec<String>,
    /// Every query word, for the title precision.
    words: Vec<String>,
    exact: std::collections::HashSet<String>,
    technical: bool,
}

impl GeneralTerms {
    pub(crate) fn new(query: &str, fold: impl Fn(&str) -> String) -> Self {
        let folded = fold(query);
        let words = tokens(&folded);
        let mut terms: Vec<String> = Vec::new();
        for (i, w) in words.iter().enumerate() {
            if STOPWORDS.contains(w) {
                continue;
            }
            let term = if w.chars().count() == 1 && i > 0 && w.chars().all(char::is_alphabetic) {
                format!("{} {w}", words[i - 1])
            } else if w.chars().count() < 3 && !w.chars().all(|c| c.is_ascii_digit()) {
                continue;
            } else {
                w.to_string()
            };
            if !terms.contains(&term) {
                terms.push(term);
            }
        }
        let words = words
            .into_iter()
            .filter(|w| w.chars().count() >= 3 && !STOPWORDS.contains(w))
            .map(str::to_string)
            .collect();
        // A prefix coincidence on a name or protocol must not count as evidence
        // ("Rediscover" for Redis). Keep the existing stemmer for ordinary words.
        // Capitalisation alone does not distinguish proper nouns in title
        // case or a sequence of German nouns. Require some lower-case prose.
        let mixed = query
            .split_whitespace()
            .any(|w| w.starts_with(char::is_lowercase));
        let exact = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .enumerate()
            .filter(|(index, s)| {
                s.chars().any(|c| c.is_ascii_digit())
                    || s.chars().skip(1).any(char::is_uppercase)
                    || (mixed && *index > 0 && s.starts_with(char::is_uppercase))
                    || crate::query_focus::technical(s)
            })
            .map(|(_, s)| fold(s))
            .filter(|s| terms.contains(s))
            .collect();
        Self {
            terms,
            words,
            exact,
            technical: crate::query_focus::technical(query),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Score of one fused hit. `title` and `body` (snippet + URL) are already folded; `rrf` is
    /// the hit's fusion score and `k` the RRF constant, so `rrf * k` is ~1 for a top-1 hit.
    pub(crate) fn score(&self, title: &str, body: &str, rrf: f64, k: f64) -> f64 {
        let title_words = tokens(title);
        let body_words = tokens(body);
        let n = self.terms.len() as f64;
        let (mut in_title, mut in_body) = (0usize, 0usize);
        let mut missing = 0;
        for t in &self.terms {
            let exact = self.exact.contains(t);
            let alias = self
                .technical
                .then(|| crate::query_focus::technical_alias(t))
                .flatten();
            let present = |words: &[&str]| {
                if exact {
                    words.contains(&t.as_str())
                } else {
                    term_in(t, words) || alias.is_some_and(|a| words.contains(&a))
                }
            };
            if present(&title_words) {
                in_title += 1;
            } else if present(&body_words) {
                in_body += 1;
            } else if exact {
                missing += 1;
            }
        }
        let precision = if title_words.is_empty() {
            0.0
        } else {
            let from_query = title_words
                .iter()
                .filter(|w| {
                    self.words.iter().any(|q| {
                        if self.exact.contains(q) {
                            **w == q
                        } else {
                            w.starts_with(stem(q))
                                || (self.technical
                                    && crate::query_focus::technical_alias(q) == Some(**w))
                        }
                    })
                })
                .count();
            // A one-word glossary entry often repeats only the product or
            // protocol. Don't give it full title precision for a multi-term
            // technical task when an actual guide covers more of the request.
            if self.technical && title_words.len() == 1 && self.terms.len() >= 3 {
                from_query as f64 * (in_title + in_body) as f64 / n
            } else {
                from_query as f64 / title_words.len() as f64
            }
        };
        W_TITLE * in_title as f64 / n
            + W_BODY * in_body as f64 / n
            + W_PRECISION * precision
            + W_RRF * rrf * k
            - 0.35 * missing as f64 / self.exact.len().max(1) as f64
    }
}

/// True for a folded function word ("how", "que", "der"...).
pub(crate) fn is_stopword(folded: &str) -> bool {
    STOPWORDS.contains(&folded)
}

fn tokens(folded: &str) -> Vec<&str> {
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect()
}

/// First 5 characters (whole word if shorter): "temples" and "temple" share "templ".
fn stem(w: &str) -> &str {
    match w.char_indices().nth(5) {
        Some((i, _)) => &w[..i],
        None => w,
    }
}

/// Whole-word match, or for words over 4 characters a word starting with the term minus its last
/// two characters (at least 5): "trails" matches "trail", "funciona" matches "funcionan".
fn term_in(term: &str, words: &[&str]) -> bool {
    if term.contains(' ') {
        let joined = format!(" {} ", words.join(" "));
        return joined.contains(&format!(" {term} "));
    }
    let len = term.chars().count();
    if len <= 4 {
        return words.contains(&term);
    }
    let keep = (len - 2).max(5);
    let prefix: String = term.chars().take(keep).collect();
    words.iter().any(|&w| w == term || w.starts_with(&prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fold(s: &str) -> String {
        s.to_lowercase()
    }

    #[test]
    fn technical_guides_outrank_one_word_glossaries() {
        let terms = GeneralTerms::new("CSS align items with grid", fold);
        let guide = terms.score("align an element", "grid layout in css", 0.015, 60.0);
        let glossary = terms.score("grid", "layout in css", 0.016, 60.0);
        assert!(guide > glossary);
        assert!(terms.score("grid", "how to align items in css", 0.016, 60.0) > guide);
        let terms = GeneralTerms::new("TypeScript union type guard", fold);
        assert!(
            terms.score("union type · typescript", "guards", 0.016, 60.0)
                > terms.score("typescript", "programming language", 0.016, 60.0)
        );
        let terms = GeneralTerms::new("JavaScript", fold);
        assert!(
            terms.score("javascript", "", 0.016, 60.0)
                > terms.score("guide to javascript", "", 0.016, 60.0)
        );
    }

    #[test]
    fn protocol_and_identifier_need_exact_support() {
        let terms = GeneralTerms::new("puerto por defecto de Redis", fold);
        assert!(
            terms.score("redis default port", "", 0.01, 60.0)
                > terms.score("puerto por defecto", "rediscover puerto rico", 0.017, 60.0)
        );
        let terms = GeneralTerms::new("HTTP 304 cache", fold);
        assert!(
            terms.score("http 304", "cache", 0.01, 60.0)
                > terms.score("http 3040 cache", "", 0.015, 60.0)
        );
    }

    #[test]
    fn title_case_is_not_a_sequence_of_identifiers() {
        let terms = GeneralTerms::new("Historische Burgen Tickets", fold);
        assert!(terms.exact.is_empty());
        let terms = GeneralTerms::new("HTTP Cache 304", fold);
        assert!(terms.exact.contains("http") && terms.exact.contains("304"));
    }

    #[test]
    fn stopwords_drop_and_one_letter_words_pair_up() {
        let t = GeneralTerms::new("symptoms of vitamin D deficiency", fold);
        assert_eq!(t.terms, ["symptoms", "vitamin", "vitamin d", "deficiency"]);
        let t = GeneralTerms::new("how does a heat pump work", fold);
        assert_eq!(t.terms, ["heat", "pump", "work"]);
    }

    #[test]
    fn the_right_vitamin_outranks_the_wrong_one() {
        let t = GeneralTerms::new("symptoms of vitamin D deficiency", fold);
        let right = t.score(&fold("Vitamin D deficiency"), "", 0.01, 60.0);
        let wrong = t.score(
            &fold("Vitamin B deficiency: symptoms and treatment"),
            "",
            0.01,
            60.0,
        );
        assert!(right > wrong, "{right} <= {wrong}");
    }

    #[test]
    fn whole_words_only_for_short_terms() {
        assert!(!term_in("art", &tokens("start here")));
        assert!(term_in("trails", &tokens("best trail in town")));
        assert!(!term_in("card", &tokens("cardiff city")));
    }

    #[test]
    fn a_page_about_the_topic_beats_a_generic_list_with_the_same_rank() {
        let t = GeneralTerms::new("best hiking trails in the Dolomites", fold);
        let on_topic = t.score(&fold("Dolomites hiking trails"), "", 0.01, 60.0);
        let generic = t.score(
            &fold("10 Best Hiking Trails in the World - BootsnAll"),
            "",
            0.01,
            60.0,
        );
        assert!(on_topic > generic);
    }
}
