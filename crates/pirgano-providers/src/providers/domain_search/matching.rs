//! Score only the index evidence supplied with a link. Never fetch the profile.
use super::routes::{candidate, exact_handle, on, slug};
use super::{Kind, Kind::*, RawHit};
use crate::engine::fold_basic;
use crate::general_rank::is_stopword;
use std::borrow::Cow;
use std::collections::HashSet;
use url::Url;

pub(super) fn compact(text: &str) -> String {
    fold_basic(text)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn percent_decode(raw: &str) -> Cow<'_, str> {
    percent_encoding::percent_decode_str(raw).decode_utf8_lossy()
}

fn split_tokens(folded: &str) -> Vec<&str> {
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect()
}

fn take_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xAC00..=0xD7AF
    )
}

const EXTRA_STOPWORDS: &[&str] = &[
    "out", "all", "any", "our", "but", "has", "had", "have", "will", "would", "should", "could",
    "sobre", "entre", "desde", "hasta", "todo", "toda", "todos", "todas", "tambien", "muy", "eso",
    "esta", "este", "estos", "estas",
];

const GENERIC_FILLERS: &[&str] = &[
    "best",
    "top",
    "good",
    "great",
    "guide",
    "guia",
    "day",
    "days",
    "dia",
    "dias",
    "trip",
    "trips",
    "planner",
    "planners",
    "tips",
    "tip",
    "consejos",
    "online",
    "free",
    "gratis",
    "help",
    "ayuda",
    "question",
    "questions",
    "pregunta",
    "preguntas",
    "advice",
    "review",
    "reviews",
    "new",
    "latest",
    "recent",
    "things",
    "tool",
    "tools",
];

const QUERY_OPENERS: &[&str] = &[
    "find",
    "finding",
    "search",
    "searching",
    "looking",
    "plan",
    "planning",
    "planificar",
    "planificando",
    "buscar",
    "buscando",
    "compare",
    "comparing",
    "learn",
    "learning",
    "using",
    "getting",
    "building",
    "making",
    "creating",
    "working",
    "running",
    "writing",
    "reading",
    "travel",
    "traveling",
    "travelling",
    "viaje",
    "viajes",
    "viajar",
    "open",
    "cheap",
    "local",
    "public",
    "official",
    "simple",
    "quick",
    "easy",
    "complete",
    "full",
    "ultimate",
];

fn is_query_stopword(w: &str) -> bool {
    is_stopword(w) || EXTRA_STOPWORDS.contains(&w)
}

fn is_generic_filler(w: &str) -> bool {
    GENERIC_FILLERS.contains(&w)
}

fn is_common_query_opener(w: &str) -> bool {
    QUERY_OPENERS.contains(&w)
}

fn is_conjunction(w: &str) -> bool {
    matches!(w, "and" | "or" | "y" | "o" | "e" | "et" | "und" | "vs")
}

fn host_labels(host: &str) -> HashSet<String> {
    let mut parts: Vec<&str> = host.split('.').collect();
    if parts.len() > 1 {
        parts.pop();
    }
    let mut labels = HashSet::new();
    for part in parts {
        for sub in part.split('-') {
            if sub.chars().count() >= 3
                && !matches!(sub, "www" | "old" | "com" | "org" | "net" | "gov" | "edu")
            {
                labels.insert(fold_basic(sub));
            }
        }
    }
    labels
}

fn doubled_consonant_base(term: &str) -> Option<&str> {
    let stem = term
        .strip_suffix("ing")
        .or_else(|| term.strip_suffix("ers"))
        .or_else(|| term.strip_suffix("er"))
        .or_else(|| term.strip_suffix("ed"))?;
    let bytes = stem.as_bytes();
    if bytes.len() >= 4
        && bytes[bytes.len() - 1].is_ascii_alphabetic()
        && bytes[bytes.len() - 1] == bytes[bytes.len() - 2]
    {
        Some(&stem[..stem.len() - 1])
    } else {
        None
    }
}

fn term_in_tokens(term: &str, tokens: &[&str], raw_folded: &str) -> bool {
    if term.chars().any(is_cjk_char) {
        return raw_folded.contains(term);
    }
    let len = term.chars().count();
    if len <= 2 {
        return tokens.contains(&term);
    }
    if len == 3 {
        return tokens
            .iter()
            .any(|&w| w == term || (!term.ends_with('s') && w.strip_suffix('s') == Some(term)));
    }
    if len == 4 {
        return tokens.iter().any(|&w| {
            w == term || w.strip_suffix('s') == Some(term) || term.strip_suffix('s') == Some(w)
        });
    }
    let keep = (len - 3).clamp(5, 7);
    let prefix = take_chars(term, keep);
    let doubled_base = doubled_consonant_base(term);
    tokens.iter().any(|&w| {
        w == term
            || w.starts_with(prefix)
            || doubled_base.is_some_and(|base| w == base || w.strip_suffix('s') == Some(base))
    })
}

fn term_in_slug(term: &str, slug_tokens: &[&str], slug_folded: &str, slug_compact: &str) -> bool {
    if term_in_tokens(term, slug_tokens, slug_folded) {
        return true;
    }
    let len = term.chars().count();
    if len < 4 {
        return slug_compact == term;
    }
    if len == 4 {
        return slug_compact.starts_with(term);
    }
    let keep = (len - 3).clamp(5, 7);
    let prefix = take_chars(term, keep);
    slug_compact.contains(prefix)
        || doubled_consonant_base(term).is_some_and(|base| slug_compact.starts_with(base))
}

fn split_quoted(terms: &str) -> (String, Vec<String>, Vec<String>) {
    let mut positive_text = String::with_capacity(terms.len());
    let mut phrases = Vec::new();
    let mut excluded_phrases = Vec::new();
    let mut rest = terms;
    while let Some(start) = rest.find('"') {
        let excluded = start > 0 && rest.as_bytes()[start - 1] == b'-';
        let before = if excluded {
            &rest[..start - 1]
        } else {
            &rest[..start]
        };
        positive_text.push_str(before);
        let after_start = &rest[start + 1..];
        let Some(end) = after_start.find('"') else {
            positive_text.push_str(&rest[start..]);
            return (positive_text, phrases, excluded_phrases);
        };
        let raw = &after_start[..end];
        let folded = fold_basic(raw);
        let joined = split_tokens(&folded).join(" ");
        if !joined.is_empty() {
            if excluded {
                if !excluded_phrases.contains(&joined) {
                    excluded_phrases.push(joined);
                }
            } else {
                if !phrases.contains(&joined) {
                    phrases.push(joined);
                }
                positive_text.push(' ');
                positive_text.push_str(raw);
                positive_text.push(' ');
            }
        }
        rest = &after_start[end + 1..];
    }
    positive_text.push_str(rest);
    (positive_text, phrases, excluded_phrases)
}

struct QuerySpec {
    compact_query: String,
    content_terms: Vec<String>,
    non_host_terms: Vec<String>,
    specific_terms: Vec<String>,
    anchors: Vec<String>,
    mandatory: Vec<String>,
    phrases: Vec<String>,
    excluded_terms: Vec<String>,
    excluded_phrases: Vec<String>,
}

impl QuerySpec {
    fn parse(terms: &str, host: &str) -> Self {
        let (positive_text, phrases, excluded_phrases) = split_quoted(terms);
        let host_words = host_labels(host);
        let raw_tokens: Vec<&str> = positive_text.split_whitespace().collect();

        let mut excluded_terms = Vec::new();
        let mut positive_raw: Vec<(usize, bool, &str)> = Vec::new();
        for raw in &raw_tokens {
            if *raw == "OR" || *raw == "AND" {
                continue;
            }
            if let Some(neg) = raw.strip_prefix('-') {
                let folded = fold_basic(neg);
                for tok in split_tokens(&folded) {
                    let s = tok.to_string();
                    if !excluded_terms.contains(&s) {
                        excluded_terms.push(s);
                    }
                }
                continue;
            }
            let forced = raw.starts_with('+');
            let clean = raw.trim_matches(|c: char| !c.is_alphanumeric());
            if !clean.is_empty() {
                positive_raw.push((positive_raw.len(), forced, clean));
            }
        }

        let mixed_case = positive_raw
            .iter()
            .any(|(_, _, w)| w.chars().next().is_some_and(char::is_lowercase));
        let next_is_conjunction = positive_raw
            .get(1)
            .is_some_and(|(_, _, w)| is_conjunction(&fold_basic(w)));

        let mut content_terms = Vec::new();
        let mut fallback_terms = Vec::new();
        let mut candidate_anchors = Vec::new();
        let mut mandatory = Vec::new();

        for (pos, forced, clean) in &positive_raw {
            let clean_chars = clean.chars().count();
            let is_all_caps = clean_chars >= 2
                && clean.chars().any(char::is_alphabetic)
                && clean
                    .chars()
                    .all(|c| !c.is_alphabetic() || c.is_uppercase());
            let has_upper_mid = !is_all_caps && clean.chars().skip(1).any(char::is_uppercase);
            let has_alpha_digit =
                clean.chars().any(|c| c.is_ascii_digit()) && clean.chars().any(char::is_alphabetic);
            let starts_upper = clean.chars().next().is_some_and(char::is_uppercase);

            let folded = fold_basic(clean);
            for sub in split_tokens(&folded) {
                let sub_str = sub.to_string();
                if !fallback_terms.contains(&sub_str) {
                    fallback_terms.push(sub_str.clone());
                }
                let sub_len = sub.chars().count();
                let is_cjk = sub.chars().any(is_cjk_char);
                let is_num = sub.chars().all(|c| c.is_ascii_digit());
                if !*forced
                    && !is_cjk
                    && (is_query_stopword(sub)
                        || (sub_len < 3 && !is_num && !(sub_len == 2 && is_all_caps)))
                {
                    continue;
                }
                if !content_terms.contains(&sub_str) {
                    content_terms.push(sub_str.clone());
                }
                if *forced {
                    mandatory.push(sub_str);
                    continue;
                }
                if host_words.contains(&sub_str) {
                    continue;
                }
                let anchor_word = ((is_all_caps || has_upper_mid || has_alpha_digit)
                    && sub_len >= 2
                    && sub.chars().any(char::is_alphabetic)
                    && !is_query_stopword(sub))
                    || (mixed_case
                        && starts_upper
                        && !is_query_stopword(sub)
                        && !is_generic_filler(sub)
                        && (*pos > 0 || (!is_common_query_opener(sub) && !next_is_conjunction)));
                if anchor_word && !candidate_anchors.contains(&sub_str) {
                    candidate_anchors.push(sub_str);
                }
            }
        }

        if content_terms.is_empty() {
            content_terms = fallback_terms;
        }
        let non_host_terms: Vec<String> = content_terms
            .iter()
            .filter(|w| !host_words.contains(w.as_str()))
            .cloned()
            .collect();
        let specific_terms: Vec<String> = non_host_terms
            .iter()
            .filter(|w| !is_generic_filler(w))
            .cloned()
            .collect();
        let anchors =
            if non_host_terms.len() >= 2 || positive_raw.iter().any(|(_, forced, _)| *forced) {
                candidate_anchors
            } else {
                Vec::new()
            };

        let compact_query = compact(
            &positive_raw
                .iter()
                .map(|(_, _, w)| *w)
                .collect::<Vec<_>>()
                .join(" "),
        );

        Self {
            compact_query,
            content_terms,
            non_host_terms,
            specific_terms,
            anchors,
            mandatory,
            phrases,
            excluded_terms,
            excluded_phrases,
        }
    }
}

pub(super) struct Match<'a> {
    host: &'a str,
    deny: &'a [String],
    kind: Kind,
    pub(super) terms: &'a str,
    spec: QuerySpec,
}

impl<'a> Match<'a> {
    pub(super) fn new(host: &'a str, deny: &'a [String], kind: Kind, terms: &'a str) -> Self {
        Self {
            host,
            deny,
            kind,
            terms,
            spec: QuerySpec::parse(terms, host),
        }
    }

    pub(super) fn url(&self, hit: &RawHit) -> Option<Url> {
        self.evaluate(hit).map(|(url, _)| url)
    }

    pub(super) fn evaluate(&self, hit: &RawHit) -> Option<(Url, u32)> {
        let url = candidate(hit, self.host, self.deny, self.kind)?;
        if let Some(handle) = exact_handle(self.kind, self.terms) {
            // A channel ID or legacy custom URL is not the channel's handle.
            if on(url.host_str()?, "youtube.com") && !url.path().starts_with("/@") {
                return None;
            }
            return percent_decode(slug(&url))
                .eq_ignore_ascii_case(handle)
                .then_some((url, 1_000));
        }
        if self.terms.is_empty() {
            return Some((url, 0));
        }

        let decoded_path = percent_decode(url.path());
        let slug_decoded = percent_decode(slug(&url));
        let title_folded = fold_basic(&hit.title);
        let url_folded = fold_basic(&decoded_path);
        let snippet_folded = fold_basic(&hit.snippet);
        let slug_folded = fold_basic(&slug_decoded);
        let slug_compact = compact(&slug_decoded);

        let title_tokens = split_tokens(&title_folded);
        let url_tokens = split_tokens(&url_folded);
        let snippet_tokens = split_tokens(&snippet_folded);
        let slug_tokens = split_tokens(&slug_folded);

        if self.spec.excluded_terms.iter().any(|term| {
            term_in_tokens(term, &title_tokens, &title_folded)
                || term_in_tokens(term, &url_tokens, &url_folded)
                || term_in_tokens(term, &snippet_tokens, &snippet_folded)
        }) {
            return None;
        }

        let joined_space =
            if !self.spec.phrases.is_empty() || !self.spec.excluded_phrases.is_empty() {
                format!(
                    " {} | {} | {} ",
                    title_tokens.join(" "),
                    url_tokens.join(" "),
                    snippet_tokens.join(" ")
                )
            } else {
                String::new()
            };

        if self
            .spec
            .excluded_phrases
            .iter()
            .any(|phrase| joined_space.contains(&format!(" {phrase} ")))
        {
            return None;
        }

        let phrase_matches = self
            .spec
            .phrases
            .iter()
            .filter(|phrase| {
                joined_space.contains(&format!(" {phrase} "))
                    || (self.kind == People && slug_compact.contains(&compact(phrase)))
            })
            .count();
        if !self.spec.phrases.is_empty() && phrase_matches < self.spec.phrases.len() {
            return None;
        }

        let match_term = |term: &str| -> (bool, bool, bool) {
            let in_slug = self.kind == People
                && term_in_slug(term, &slug_tokens, &slug_folded, &slug_compact);
            let in_title_or_url = term_in_tokens(term, &title_tokens, &title_folded)
                || (self.kind != People && term_in_tokens(term, &url_tokens, &url_folded));
            let in_snippet = term_in_tokens(term, &snippet_tokens, &snippet_folded);
            (in_slug, in_title_or_url, in_snippet)
        };

        if self
            .spec
            .mandatory
            .iter()
            .any(|term| match_term(term) == (false, false, false))
        {
            return None;
        }
        let required_pool = if !self.spec.non_host_terms.is_empty() {
            &self.spec.non_host_terms
        } else {
            &self.spec.content_terms
        };

        let mut matched_required = 0usize;
        let mut matched_specific = 0usize;
        let mut matched_anchors = 0usize;
        let mut score = (phrase_matches as u32) * 60;

        for term in required_pool {
            let (in_slug, in_title_or_url, in_snippet) = match_term(term);
            if in_slug || in_title_or_url || in_snippet {
                matched_required += 1;
                let is_specific = self.spec.specific_terms.iter().any(|s| s == term);
                if is_specific {
                    matched_specific += 1;
                }
                if self.kind == People {
                    if in_slug {
                        score += 45;
                    }
                    if in_title_or_url {
                        score += 30;
                    } else if in_snippet {
                        score += 12;
                    }
                } else if is_specific {
                    score += if in_title_or_url { 35 } else { 15 };
                } else {
                    score += if in_title_or_url { 15 } else { 5 };
                }
            }
        }

        for anchor in &self.spec.anchors {
            let (in_slug, in_title_or_url, in_snippet) = match_term(anchor);
            if in_slug || in_title_or_url || in_snippet {
                matched_anchors += 1;
                score += if in_slug || in_title_or_url { 80 } else { 40 };
            }
        }

        if required_pool.len() >= 2 && matched_required == required_pool.len() {
            score += 50;
        }

        if self.kind == People {
            // A lone common word from a longer description is weak evidence.
            if self.spec.specific_terms.len() >= 3
                && matched_specific < 2
                && !self.terms.split_whitespace().any(|w| w == "OR")
            {
                return None;
            }
            let exact_compact =
                !self.spec.compact_query.is_empty() && slug_compact == self.spec.compact_query;
            let contains_compact = self.spec.compact_query.chars().count() >= 5
                && slug_compact.contains(&self.spec.compact_query);
            if exact_compact {
                score += 1_000;
            } else if contains_compact {
                score += 400;
            }
            if !required_pool.is_empty() && matched_required == 0 && !contains_compact {
                return None;
            }
            if !self.spec.specific_terms.is_empty() && matched_specific == 0 && !contains_compact {
                return None;
            }
            if !self.spec.anchors.is_empty() && matched_anchors == 0 && !contains_compact {
                return None;
            }
        } else if self.kind == Discussions {
            if !required_pool.is_empty() && matched_required == 0 {
                return None;
            }
            if !self.spec.specific_terms.is_empty() && matched_specific == 0 {
                return None;
            }
            if !self.spec.anchors.is_empty() && matched_anchors == 0 {
                return None;
            }
        } else if !self.spec.anchors.is_empty() && matched_anchors == 0 {
            return None;
        }

        Some((url, score))
    }
}
