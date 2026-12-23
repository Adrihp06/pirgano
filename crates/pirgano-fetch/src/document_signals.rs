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

/// "located in", "se encuentra en": the words before a stated place.
const CUES: &[(&[&str], &str)] = &[
    (&["located", "situated", "based", "stands", "lies"], "in"),
    (
        &[
            "situado",
            "situada",
            "ubicado",
            "ubicada",
            "encuentra",
            "localizado",
            "localizada",
        ],
        "en",
    ),
    (&["situe", "situee", "trouve"], "a"),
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
const STREETS: &[&str] = &[
    "street",
    "road",
    "avenue",
    "lane",
    "square",
    "place",
    "gardens",
    "park",
    "drive",
    "calle",
    "plaza",
    "avenida",
    "paseo",
    "parque",
    "barrio",
    "rue",
    "boulevard",
    "quai",
    "parc",
];
const MOVED: &[&str] = &[
    "relocated",
    "relocating",
    "relocation",
    "demolished",
    "defunct",
    "desaparecido",
    "desaparecida",
    "extinto",
    "extinta",
    "transfert",
    "traslado",
    "trasladado",
    "trasladada",
    "traslada",
    "trasladara",
    "trasladaron",
    "mudo",
    "mudado",
    "derribado",
    "derribada",
    "demolido",
    "demolida",
    "clausurado",
    "clausurada",
    "demenage",
    "demenagement",
    "transfere",
    "transferee",
    "demoli",
    "demolie",
];
const CLOSED: &[&str] = &[
    "closed",
    "closure",
    "cerrado",
    "cerrada",
    "cerro",
    "cierre",
    "ferme",
    "fermee",
    "fermeture",
];
/// Words that make "closed" an opening hour instead of the end of a venue.
const SCHEDULE: &[&str] = &[
    "monday",
    "mondays",
    "tuesday",
    "tuesdays",
    "wednesday",
    "wednesdays",
    "thursday",
    "thursdays",
    "friday",
    "fridays",
    "saturday",
    "saturdays",
    "sunday",
    "sundays",
    "weekends",
    "holidays",
    "christmas",
    "easter",
    "daily",
    "pm",
    "am",
    "lunes",
    "martes",
    "miercoles",
    "jueves",
    "viernes",
    "sabado",
    "sabados",
    "domingo",
    "domingos",
    "festivos",
    "navidad",
    "horas",
    "lundi",
    "lundis",
    "mardi",
    "mardis",
    "mercredi",
    "jeudi",
    "vendredi",
    "samedi",
    "dimanche",
    "dimanches",
    "feries",
    "january",
    "december",
    "enero",
    "diciembre",
    "janvier",
    "decembre",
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

fn is_year(word: &str) -> bool {
    word.len() == 4 && matches!(word.parse::<u16>(), Ok(1500..=2099))
}

/// The sentence around `from..to`, cut at word boundaries. Always a slice.
fn quote(line: &str, from: usize, to: usize) -> String {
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

/// Whether `words[i]` says that something moved, closed or ended.
fn reports_change(words: &[Word], i: usize) -> bool {
    let word = words[i].fold.as_str();
    let next = |n: usize| words.get(i + n).map(|w| w.fold.as_str());
    if MOVED.contains(&word) {
        return true;
    }
    match word {
        "moved" | "moves" | "moving" => {
            return matches!(next(1), Some("to" | "from" | "into" | "out"));
        }
        // An end date only matters after a statement of place.
        "until" | "hasta" | "jusqu" => {
            return (1..=3).any(|n| next(n).is_some_and(is_year))
                && words[i.saturating_sub(10)..i].iter().any(|w| {
                    CUES.iter()
                        .any(|(verbs, _)| verbs.contains(&w.fold.as_str()))
                });
        }
        _ => {}
    }
    // "Closed" alone in a timetable cell says nothing about the venue.
    CLOSED.contains(&word) && words.len() >= 3 && {
        let near = &words[i.saturating_sub(4)..(i + 7).min(words.len())];
        near.iter().any(|w| is_year(&w.fold))
            || !near
                .iter()
                .any(|w| SCHEDULE.contains(&w.fold.as_str()) || w.fold.parse::<u8>().is_ok())
    }
}

/// The capitalized words after position `i`, if they directly name a place.
fn stated_place<'a>(line: &str, words: &'a [Word], i: usize) -> &'a [Word] {
    let mut end = i;
    while end < words.len()
        && end < i + 4
        && words[end].capital
        && words[end].fold.chars().all(char::is_alphabetic)
        && (end == i || matches!(&line[words[end - 1].end..words[end].start], " " | "-"))
    {
        end += 1;
    }
    let place = &words[i..end];
    if place.iter().any(|w| STREETS.contains(&w.fold.as_str())) {
        &words[i..i]
    } else {
        place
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
    let mut other: Vec<(u8, String)> = Vec::new();
    let mut change: Vec<(u8, String)> = Vec::new();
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
        let mut cells = line.trim_matches('|').split('|').map(str::trim);
        let label = line.starts_with('|')
            && cells
                .next()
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
                    CUES.iter()
                        .any(|(verbs, _)| verbs.contains(&w.fold.as_str()))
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
            if reports_change(&words, i) {
                keep(
                    &mut change,
                    u8::from(named),
                    quote(&line, word.start, word.end),
                );
            }
            let cued = i >= 2
                && CUES.iter().any(|(verbs, link)| {
                    words[i - 1].fold == *link && verbs.contains(&words[i - 2].fold.as_str())
                });
            let postcode = i >= 1
                && words[i - 1].fold.len() == 5
                && words[i - 1].fold.bytes().all(|b| b.is_ascii_digit())
                && &line[words[i - 1].end..word.start] == " ";
            if cued || postcode {
                let place = stated_place(&line, &words, i);
                if let (Some(first), Some(last)) = (place.first(), place.last()) {
                    let from = if postcode {
                        words[i - 1].start
                    } else {
                        first.start
                    };
                    let text = quote(&line, from, last.end);
                    // "in the old quarter, Kenton" still ends in the town.
                    let after = i + place.len();
                    let reaches_town = (i..after + 4)
                        .any(|n| words.get(n..).is_some_and(|rest| starts(rest, &city)));
                    // An American ZIP follows its town: "Kenton, MN 55101 Downtown".
                    let zip_after_town = postcode && normalize(&text).contains(&city.join(" "));
                    if !reaches_town && !zip_after_town {
                        keep(&mut other, 1 + u8::from(named), text);
                    }
                }
            }
        }
        if label
            && let Some(value) = cells.next()
            && value.starts_with(char::is_uppercase)
            && !value.chars().any(|c| c.is_ascii_digit())
            && !normalize(value).split(' ').any(|w| STREETS.contains(&w))
            // Cells can lose the space of a line break: "High StreetKenton".
            && !normalize(value).contains(&city.join(" "))
        {
            keep(&mut other, 3, line.chars().take(120).collect());
        }
    }
    let texts = |list: Vec<(u8, String)>| list.into_iter().map(|(_, text)| text).collect();
    out.locality_text = texts(local);
    out.other_place_text = texts(other);
    out.change_text = texts(change);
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
        assert!(s.other_place_text.is_empty() && s.change_text.is_empty());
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
    fn another_place_is_quoted_only_where_a_place_is_stated() {
        for (text, expected) in [
            (
                "The library is located in Dover.",
                Some("The library is located in Dover."),
            ),
            (
                "| Location | Dover, Kent |",
                Some("| Location | Dover, Kent |"),
            ),
            (
                "C/ de la Cuesta 24, 31486 Alzuza",
                Some("C/ de la Cuesta 24, 31486 Alzuza"),
            ),
            (
                "Le musée est situé à Arles.",
                Some("Le musée est situé à Arles."),
            ),
            ("| Location | 12 High Street |", None),
            ("| Location | Market HallKentonEngland |", None),
            ("It is located in Market Square.", None),
            ("It is located in the old town.", None),
            ("Visitors come from Dover and Leeds.", None),
            ("It is located in South Hill, Kenton.", None),
            ("Kenton, MN 55101 Downtown", None),
            (
                "Once based in Kenton, it is now located in Dover.",
                Some("Once based in Kenton, it is now located in Dover."),
            ),
        ] {
            assert_eq!(
                signals(text).other_place_text.first().map(String::as_str),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn a_change_is_quoted_and_an_opening_hour_is_not() {
        for text in [
            "In 2015 it moved to Dover.",
            "En 2015 se trasladó a Elche.",
            "The building closed in 2010.",
            "Cerrado por obras.",
            "Musée fermé depuis 2010.",
            "It is located in Kenton until 2010.",
            "It was demolished.",
        ] {
            assert_eq!(signals(text).change_text, [text]);
        }
        for text in [
            "Closed on Mondays.",
            "Cerrado los lunes y festivos.",
            "Fermé le mardi.",
            "Closed 25 December.",
            "| Closed |",
            "The story moved visitors.",
            "Open until 18:00.",
        ] {
            assert!(signals(text).change_text.is_empty(), "{text}");
        }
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
            for q in s
                .locality_text
                .iter()
                .chain(&s.other_place_text)
                .chain(&s.change_text)
            {
                assert!(
                    shown.iter().any(|line| line.contains(q.as_str())),
                    "{q:?} {text:?}"
                );
                assert!(q.chars().count() <= 2 * REACH + 90, "{q}");
            }
        }
    }
}
