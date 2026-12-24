//! Literal observations about a page for a reader who has to judge it. Each
//! one is a comparison of names or a quote; none of them verifies a claim.
use pirgano_core::document_geography::{Locality, normalize};
use pirgano_core::tokens::fold_letter;
use pirgano_core::{NameMatch, PlaceSignals};
use regex::Regex;
use std::sync::OnceLock;

const QUOTES: usize = 2;
/// Characters kept on each side of the words that caused a quote.
const REACH: usize = 60;

/// Words before a stated place: "located in", "se encuentra en".
const CUES: &[&str] = &[
    "located",
    "situated",
    "based",
    "stands",
    "lies",
    "situado",
    "situada",
    "ubicado",
    "ubicada",
    "encuentra",
    "localizado",
    "localizada",
    "situe",
    "situee",
    "trouve",
];
const PLACE_LABELS: &[&str] = &[
    "location",
    "city",
    "town",
    "ubicacion",
    "localizacion",
    "localidad",
    "ciudad",
    "municipio",
    "localisation",
    "ville",
    "commune",
];

struct Word {
    start: usize,
    end: usize,
    fold: String,
    capital: bool,
}

fn words(line: &str) -> Vec<Word> {
    let mut out: Vec<Word> = Vec::new();
    let mut open = false;
    for (i, c) in line.char_indices() {
        if !c.is_alphanumeric() {
            open = false;
            continue;
        }
        if !open {
            out.push(Word {
                start: i,
                end: i,
                fold: String::new(),
                capital: c.is_uppercase(),
            });
            open = true;
        }
        if let Some(word) = out.last_mut() {
            word.end = i + c.len_utf8();
            word.fold.push(fold_letter(c));
        }
    }
    out
}

/// Extracted text without link targets, emphasis or escapes.
fn visible(line: &str) -> String {
    static LINK: OnceLock<Regex> = OnceLock::new();
    static MARK: OnceLock<Regex> = OnceLock::new();
    let link = LINK.get_or_init(|| {
        Regex::new(r"!?\[((?:\\.|[^\[\]\\])*)\]\((?:[^()\s]|\([^()\s]*\))*\)").unwrap()
    });
    let mark = MARK.get_or_init(|| Regex::new(r"\*+|__+|\\").unwrap());
    let line = link.replace_all(line, "$1");
    mark.replace_all(&line, "")
        .trim_start_matches(['#', '-', ' '])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The sentence around `from..to`, cut at word boundaries. Always a slice.
fn quote(line: &str, from: usize, to: usize) -> String {
    // Look only where the quote can reach: a line can be a whole page.
    let low = line[..from]
        .char_indices()
        .rev()
        .nth(REACH + 1)
        .map_or(0, |(i, _)| i);
    let high = line[to..]
        .char_indices()
        .nth(REACH + 2)
        .map_or(line.len(), |(i, _)| to + i);
    let (line, from, to) = (&line[low..high], from - low, to - low);
    let head = &line[..from];
    let sentence = head
        .rmatch_indices(['.', '!', '?', ';'])
        .map(|(i, mark)| i + mark.len())
        .find(|i| line[*i..].starts_with(' '))
        .unwrap_or(0);
    let mut start = head
        .char_indices()
        .rev()
        .nth(REACH - 1)
        .map_or(0, |(i, _)| i)
        .max(sentence);
    if start > sentence {
        start = line[start..from]
            .find(' ')
            .map_or(from, |space| start + space + 1);
    }
    let tail = &line[to..];
    let stop = tail
        .match_indices(['.', '!', '?', ';'])
        .map(|(i, mark)| i + mark.len())
        .find(|i| tail[*i..].is_empty() || tail[*i..].starts_with(' '))
        .unwrap_or(tail.len());
    let mut end = tail
        .char_indices()
        .nth(REACH)
        .map_or(tail.len(), |(i, _)| i)
        .min(stop);
    if end < stop {
        end = tail[..end].rfind(' ').unwrap_or(0);
    }
    line[start..to + end].trim().to_owned()
}

fn name_match(text: &str, names: &[String]) -> NameMatch {
    let bare = |s: &str| {
        let s = normalize(s);
        ["the ", "el ", "la ", "los ", "las ", "le ", "les "]
            .iter()
            .find_map(|article| s.strip_prefix(article).map(str::to_owned))
            .unwrap_or(s)
    };
    let names: Vec<_> = names.iter().map(|n| bare(n)).collect();
    if text
        .replace(" - ", "|")
        .split(['|', '—', '–', ':'])
        .any(|part| names.contains(&bare(part)))
    {
        return NameMatch::Exact;
    }
    let text = format!(" {} ", normalize(text));
    if names
        .iter()
        .any(|name| !name.is_empty() && text.contains(&format!(" {name} ")))
    {
        NameMatch::Contained
    } else {
        NameMatch::Absent
    }
}

pub(crate) fn place_signals(
    title: Option<&str>,
    h1: Option<&str>,
    content: &str,
    query: &str,
    locality: &str,
) -> PlaceSignals {
    let city = Locality::parse(locality).map_or_else(
        || normalize(locality),
        |place| place.municipality().to_owned(),
    );
    let city: Vec<&str> = city.split(' ').filter(|w| !w.is_empty()).collect();
    let name = normalize(query);
    let mut names = vec![name.clone()];
    if let Some(short) = name.strip_suffix(&format!(" {}", city.join(" ")))
        && short.contains(' ')
    {
        names.push(short.to_owned());
    }
    let name_in_h1 = h1.map(|text| name_match(text, &names));
    let mut out = PlaceSignals {
        name_in_title: title.map(|text| name_match(text, &names)),
        name_in_h1,
        h1: h1
            .filter(|_| name_in_h1 != Some(NameMatch::Exact))
            .map(|text| text.chars().take(160).collect()),
        ..Default::default()
    };
    // (rank, quote): higher ranks first, then reading order.
    let mut local: Vec<(u8, String)> = Vec::new();
    let keep = |list: &mut Vec<(u8, String)>, rank: u8, text: String| {
        if !text.is_empty()
            && !list.iter().any(|(_, t)| *t == text)
            && list.iter().filter(|(r, _)| *r >= rank).count() < QUOTES
        {
            let at = list.partition_point(|(r, _)| *r >= rank);
            list.insert(at, (rank, text));
            list.truncate(QUOTES);
        }
    };
    let name_words: Vec<&str> = names.last().map_or(Vec::new(), |n| n.split(' ').collect());
    let starts = |words: &[Word], phrase: &[&str]| {
        !phrase.is_empty()
            && words.len() >= phrase.len()
            && words.iter().zip(phrase).all(|(w, p)| w.fold == *p)
    };
    for raw in content.lines() {
        let line = visible(raw);
        let words = words(&line);
        let label = line
            .strip_prefix('|')
            .and_then(|row| row.split('|').next())
            .is_some_and(|cell| PLACE_LABELS.contains(&normalize(cell).as_str()));
        let named = (0..words.len()).any(|i| starts(&words[i..], &name_words));
        let mut in_name = 0;
        for i in 0..words.len() {
            if starts(&words[i..], &name_words) {
                in_name = in_name.max(i + name_words.len());
            }
            let word = &words[i];
            if word.capital && starts(&words[i..], &city) {
                let cue = words[i.saturating_sub(8)..i].iter().any(|w| {
                    CUES.contains(&w.fold.as_str())
                        || w.fold.len() == 5 && w.fold.parse::<u32>().is_ok()
                });
                let rank = if label || cue {
                    3
                } else if i < in_name {
                    0
                } else {
                    1 + u8::from(named)
                };
                // One incidental mention is enough to show the wording.
                if rank == 3 || local.is_empty() || local[0].0 < rank {
                    let text = quote(&line, word.start, words[i + city.len() - 1].end);
                    keep(&mut local, rank, text);
                }
            }
        }
    }
    out.locality_text = local.into_iter().map(|(_, text)| text).collect();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signals(content: &str) -> PlaceSignals {
        place_signals(
            Some("Orchid Library | Visit"),
            Some("Welcome to the Orchid Library"),
            content,
            "Orchid Library",
            "Kenton, UK",
        )
    }

    #[test]
    fn names_are_compared_and_never_guessed() {
        let s = signals("");
        assert_eq!(s.name_in_title, Some(NameMatch::Exact));
        assert_eq!(s.name_in_h1, Some(NameMatch::Contained));
        assert_eq!(s.h1.as_deref(), Some("Welcome to the Orchid Library"));
        let film = place_signals(Some("La Piscine (film)"), None, "", "La Piscine", "Roubaix");
        assert_eq!(film.name_in_title, Some(NameMatch::Contained));
        let none = place_signals(Some("Rose Library"), None, "", "Orchid Library", "Kenton");
        assert_eq!(none.name_in_title, Some(NameMatch::Absent));
    }

    #[test]
    fn quotes_are_slices_of_the_visible_text() {
        let s = signals(
            "Opened in 1901. The **Orchid Library** is a library in [Kenton](https://x.test/a_(b)), Kent. It has a café.\nIt is located in Kenton.",
        );
        assert_eq!(s.locality_text[0], "It is located in Kenton.");
        let s = signals("# News from Kenton\nThe Orchid Library opened in Kenton in 1901.");
        assert_eq!(
            s.locality_text[0],
            "The Orchid Library opened in Kenton in 1901."
        );
        let s = signals("The Orchid Library is a library in [Kenton](https://x.test/a_(b)), Kent.");
        assert_eq!(
            s.locality_text,
            ["The Orchid Library is a library in Kenton, Kent."]
        );
    }

    #[test]
    fn arbitrary_text_stays_bounded_and_does_not_panic() {
        let pieces = [
            "Kenton",
            "Orchid Library",
            " ",
            " in ",
            "located",
            "31486",
            "[a](",
            "](",
            "**",
            "\\",
            "É",
            "ß",
            "日本",
            "İ",
            ". ",
            ";",
            "\n",
            "|",
            "| Location |",
            "moved to",
            "closed",
            "2010",
            "\u{301}",
            "…",
        ];
        let mut seed = 7u64;
        for _ in 0..4000 {
            let mut text = String::new();
            for _ in 0..24 {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                text.push_str(pieces[(seed >> 33) as usize % pieces.len()]);
            }
            let s = signals(&text);
            let shown: Vec<_> = text.lines().map(visible).collect();
            for q in &s.locality_text {
                assert!(
                    shown.iter().any(|line| line.contains(q.as_str())),
                    "{q:?} {text:?}"
                );
                assert!(q.chars().count() <= 2 * REACH + 90, "{q}");
            }
        }
    }
}
