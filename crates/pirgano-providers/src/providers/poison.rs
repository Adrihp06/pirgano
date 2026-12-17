//! Detects "poisoned" result pages: a flagged client gets HTTP 200 with real-looking results
//! that have nothing to do with the query (seen on Bing: "Kyoto temples free entry" answered
//! with Walmart and HBO Max). Such a page parses fine, so without this check the engine is never
//! put in cooldown and the junk reaches the fusion.
//!
//! Rule: take the query's distinctive Latin-script terms (stopwords dropped). A hit is related
//! when its title + URL + snippet (accent-folded, matched on a 5-character stem) contains a term
//! of 4+ letters, or at least half of all the terms. If none of the top `TOP` hits is related,
//! the page is poisoned. One shared real word is enough to pass, so the check only catches pages
//! that ignore the query outright; short words ("ver" in "Netflix: ver series") don't count alone. Queries without Latin terms are never flagged,
//! so CJK or Cyrillic queries cannot trip it.
//!
//! A mismatch is only evidence when the inspected hit text is mostly in the query's script: a
//! romanised shop name can legitimately return titles and descriptions written only in Japanese.

use crate::providers::RawHit;

/// Consecutive relevance-mismatched pages that put an engine in cooldown.
pub(crate) const POISON_STRIKES: u32 = 3;

/// Hits inspected; a real page always has a relevant result near the top.
const TOP: usize = 5;
/// Fewer hits than this is too little evidence to call it poisoned.
const MIN_HITS: usize = 3;
/// A term this long (in letters) is distinctive enough that one match makes a hit related.
const LONG_TERM_CHARS: usize = 4;
/// Stem length used for matching, so "temples" matches "temple" and "días" matches "dia".
const STEM_CHARS: usize = 5;

/// Function words in the languages Pirgano is queried in most. Content words stay, even common
/// ones, because a poisoned page tends to share only those ("ver" in "Netflix: ver series").
const STOPWORDS: &[&str] = &[
    // en
    "the", "and", "for", "with", "from", "into", "how", "what", "why", "when", "where", "who",
    "which", "does", "are", "was", "were", "this", "that", "best", "top", "near", "about", "can",
    "you", "your", "not", "vs", "its", // es / pt / it / fr / de
    "que", "qué", "como", "cómo", "los", "las", "del", "una", "uno", "por", "para", "con", "sin",
    "sus", "mas", "más", "mejores", "mejor", "dónde", "donde", "cuál", "cual", "cuando", "cuándo",
    "das", "dos", "uma", "nos", "nas", "não", "com", "para", "della", "delle", "degli", "nel",
    "per", "che", "les", "des", "une", "pour", "avec", "dans", "sur", "der", "die", "und", "mit",
    "von", "für", "den", "ist", "wie", "was",
];

/// True when the page looks like unrelated results served to a flagged client.
pub(crate) fn looks_poisoned(query: &str, hits: &[RawHit]) -> bool {
    if hits.len() < MIN_HITS {
        return false;
    }
    let scoped = query.split_whitespace().any(site_operator);
    let terms = query_terms(query);
    if terms.is_empty() || !query_is_mostly_latin(query) {
        return false;
    }
    let top = &hits[..hits.len().min(TOP)];
    // A page written in another script than the Latin query is not evidence of poisoning:
    // romanised names often find shops whose titles and descriptions are only local-script.
    let other_script = top
        .iter()
        .filter(|h| {
            let (latin, non_latin) = letter_scripts(&format!("{} {}", h.title, h.snippet));
            non_latin > latin
        })
        .count();
    if other_script * 2 > top.len() {
        return false;
    }
    let related = |h: &RawHit| {
        // An index can obey the host constraint while ignoring the topic.
        // Preserve the path as evidence for slugs and exact handles.
        let link = if scoped {
            h.url
                .split_once("://")
                .and_then(|(_, s)| s.split_once('/'))
                .map_or("", |(_, path)| path)
        } else {
            &h.url
        };
        let text = fold(&format!("{} {} {}", h.title, link, h.snippet));
        let matched: Vec<&String> = terms.iter().filter(|t| text.contains(t.as_str())).collect();
        matched.iter().any(|t| t.chars().count() >= LONG_TERM_CHARS)
            || matched.len() * 2 >= terms.len()
    };
    !top.iter().any(related)
}

fn query_is_mostly_latin(query: &str) -> bool {
    let (latin, non_latin) = letter_scripts(query);
    latin > 0 && latin >= non_latin
}

fn letter_scripts(text: &str) -> (usize, usize) {
    let mut latin = 0;
    let mut non_latin = 0;
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        if is_latin(c) {
            latin += 1;
        } else {
            non_latin += 1;
        }
    }
    (latin, non_latin)
}

fn site_operator(token: &str) -> bool {
    token
        .trim_start_matches(['(', '+', '-', '"'])
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("site:"))
}

/// Distinctive Latin-script terms of the query, accent-folded and cut to their stem.
fn query_terms(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in query
        .split_whitespace()
        .filter(|token| !site_operator(token))
        .flat_map(|token| token.split(|c: char| !c.is_alphanumeric()))
    {
        if raw.chars().count() < 3 || !raw.chars().all(is_latin) {
            continue;
        }
        let word = fold(raw);
        if STOPWORDS.iter().any(|s| fold(s) == word) {
            continue;
        }
        let stem: String = word.chars().take(STEM_CHARS).collect();
        if !out.contains(&stem) {
            out.push(stem);
        }
    }
    out
}

fn is_latin(c: char) -> bool {
    c.is_ascii_alphanumeric() || ('\u{00C0}'..='\u{024F}').contains(&c)
}

/// Lowercase and strip the common Latin diacritics.
pub(crate) fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hits(rows: &[(&str, &str)]) -> Vec<RawHit> {
        rows.iter()
            .map(|(title, url)| {
                RawHit::simple(url.to_string(), title.to_string(), String::new(), None)
            })
            .collect()
    }

    #[test]
    fn unrelated_results_are_poisoned() {
        // Real Bing answer to a flagged client (2026-12-10).
        let page = hits(&[
            (
                "Walmart | Save Money. Live Better.",
                "https://www.walmart.com/",
            ),
            (
                "HBO Max | Stream Series and Movies",
                "https://www.hbomax.com/",
            ),
            (
                "Amazon.com. Spend less. Smile more.",
                "https://www.amazon.com/",
            ),
            ("Weather forecast", "https://weather.com/"),
        ]);
        assert!(looks_poisoned("Kyoto temples free entry", &page));
    }

    #[test]
    fn a_shared_common_word_does_not_save_a_poisoned_page() {
        // "ver" is the only overlap: 1 of 4 terms.
        let page = hits(&[
            (
                "Netflix España - Ver series en línea, ver películas en línea",
                "https://www.netflix.com/es/",
            ),
            ("YouTube", "https://www.youtube.com/"),
            ("Google Maps", "https://maps.google.com/"),
        ]);
        assert!(looks_poisoned("qué ver en Oporto en dos días", &page));
    }

    #[test]
    fn real_results_are_not_poisoned() {
        let page = hits(&[
            ("Kyoto - Wikipedia", "https://en.wikipedia.org/wiki/Kyoto"),
            ("Kioto - Wikipedia", "https://es.wikipedia.org/wiki/Kioto"),
            (
                "Kyoto City Official Travel Guide",
                "https://kyoto.travel/en/",
            ),
        ]);
        assert!(!looks_poisoned("Kyoto temples free entry", &page));
        let page = hits(&[
            (
                "Ottoman Empire - Wikipedia",
                "https://en.wikipedia.org/wiki/Ottoman_Empire",
            ),
            (
                "Ottoman Empire | Facts, History, & Map | Britannica",
                "https://www.britannica.com/place/Ottoman-Empire",
            ),
            ("History", "https://example.com/"),
        ]);
        assert!(!looks_poisoned("history of the Ottoman empire", &page));
    }

    #[test]
    fn stems_and_accents_match() {
        let page = hits(&[
            ("Oporto en 2 dias: itinerario", "https://example.com/oporto"),
            ("Guía", "https://example.com/a"),
            ("Otra", "https://example.com/b"),
        ]);
        assert!(!looks_poisoned("qué ver en Oporto en dos días", &page));
    }

    #[test]
    fn non_latin_queries_and_thin_pages_are_never_flagged() {
        let junk = hits(&[
            ("Walmart", "https://www.walmart.com/"),
            ("HBO Max", "https://www.hbomax.com/"),
            ("Amazon", "https://www.amazon.com/"),
        ]);
        assert!(!looks_poisoned("京都 寺院 無料", &junk));
        assert!(!looks_poisoned("Kyoto temples", &junk[..2]));
    }

    #[test]
    fn romanised_query_with_local_script_titles_is_not_flagged() {
        let page = hits(&[
            ("麺屋 K 奈良店", "https://example.jp/shop/1"),
            ("奈良 ラーメン 麺屋 K", "https://example.jp/shop/2"),
            ("麺屋 K 近鉄奈良", "https://example.jp/shop/3"),
        ]);
        assert!(!looks_poisoned("Menya K Nara", &page));
        // One local-script title among mostly Latin unrelated results still flags.
        let mixed = hits(&[
            ("麺屋 K 奈良店", "https://example.jp/shop/1"),
            ("Walmart", "https://www.walmart.com/"),
            ("HBO Max", "https://www.hbomax.com/"),
        ]);
        assert!(looks_poisoned("Menya K Nara", &mixed));
    }
    #[test]
    fn host_and_site_operator_are_not_topic_evidence() {
        let page = hits(&[
            ("About this website", "https://travel.example.org/users/1"),
            ("Welcome", "https://travel.example.org/users/2"),
            ("FAQs", "https://travel.example.org/users/3"),
        ]);
        assert!(looks_poisoned(
            "site:travel.example.org/users/ travel planning",
            &page
        ));
        assert!(looks_poisoned(
            "Kyoto (SITE:travel.example.org OR site:other.org)",
            &page
        ));
        assert!(!looks_poisoned("京都 site:travel.example.org", &page));
        assert!(!looks_poisoned("site:travel.example.org users", &page));
        assert_eq!(query_terms("website: rust"), ["websi", "rust"]);
    }
}
