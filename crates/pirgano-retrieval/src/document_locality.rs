//! Bind quotes to the requested venue and municipality, keeping unproved
//! passages separate. Flattened headings and bare place mentions are not proof.
use crate::lexical::tokenize;
use pirgano_core::document_geography::{Locality, LocalityMatch, normalize};
use pirgano_core::{DocumentPage, DocumentReason, UnverifiedDocumentExcerpt, tokens::fold_letter};

/// Read only the words a visitor sees. Markdown link targets, images,
/// emphasis markers and numeric footnotes are never locality text: a URL
/// such as `(https://example.org/wiki/Bilbao)` must not become a town name.
pub(crate) fn visible_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(['[', '*', '\\', '_']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if let Some(escaped) = tail.strip_prefix('\\') {
            match escaped.chars().next() {
                Some(c) if c.is_ascii_punctuation() => {
                    out.push(c);
                    rest = &escaped[c.len_utf8()..];
                }
                _ => {
                    out.push('\\');
                    rest = escaped;
                }
            }
            continue;
        }
        if tail.starts_with("**") || tail.starts_with("__") {
            rest = &tail[2..];
            continue;
        }
        if let Some(plain) = tail.strip_prefix('*') {
            rest = plain;
            continue;
        }
        if let Some(plain) = tail.strip_prefix('_') {
            // Keep snake_case words; drop only emphasis at a word edge.
            let before = out.chars().next_back();
            let after = plain.chars().next();
            if before.is_some_and(char::is_alphanumeric) && after.is_some_and(char::is_alphanumeric)
            {
                out.push('_');
            }
            rest = plain;
            continue;
        }
        // `[label](target)`, with an optional leading `!` already copied.
        let Some(close) = link_label_end(tail) else {
            out.push('[');
            rest = &tail[1..];
            continue;
        };
        let label = &tail[1..close];
        let after = &tail[close + 1..];
        let (consumed, linked) = match after.strip_prefix('(').and_then(link_target_end) {
            Some(end) if !after[1..end + 1].contains(char::is_whitespace) => {
                (close + 2 + end + 1, true)
            }
            _ => (close + 1, false),
        };
        let image = out.ends_with('!');
        if image {
            out.pop();
        }
        let inner = visible_text(label);
        let footnote = inner
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .chars()
            .all(|c| c.is_ascii_digit() || c == ' ')
            || inner.trim().starts_with("[note")
            || inner.trim().starts_with("[nota");
        if !(image || footnote && (linked || !inner.trim().is_empty())) {
            out.push_str(&inner);
        }
        rest = &tail[consumed..];
    }
    out.push_str(rest);
    out
}

// Link targets may contain balanced parentheses, e.g. `/wiki/York_(city)`.
fn link_target_end(target: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in target.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(i),
            ')' => depth -= 1,
            '\n' => return None,
            _ => {}
        }
    }
    None
}

fn link_label_end(tail: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut escaped = false;
    for (i, c) in tail.char_indices() {
        if i > 600 || c == '\n' {
            return None;
        }
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' => depth += 1,
            ']' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn named_subject(subject: &str, entity: &[String]) -> bool {
    let words = tokenize(subject);
    words == entity
        || words
            .split_first()
            .is_some_and(|(prefix, rest)| venue_kind(prefix) && rest == entity)
}

fn venue_kind(word: &str) -> bool {
    matches!(
        word,
        "museum"
            | "museo"
            | "musee"
            | "library"
            | "biblioteca"
            | "bibliotheque"
            | "gallery"
            | "galeria"
            | "theatre"
            | "teatro"
    )
}

// Generic heads of a classification such as "is an art museum in ...".
// They only gate the shape of the sentence and never identify a venue.
const PLACE_KINDS: &[&str] = &[
    "museum",
    "museo",
    "musee",
    "gallery",
    "galeria",
    "galerie",
    "library",
    "biblioteca",
    "bibliotheque",
    "theatre",
    "theater",
    "teatro",
    "opera",
    "hall",
    "auditorium",
    "auditorio",
    "garden",
    "gardens",
    "jardin",
    "jardines",
    "park",
    "parque",
    "parc",
    "cathedral",
    "catedral",
    "cathedrale",
    "church",
    "iglesia",
    "eglise",
    "basilica",
    "chapel",
    "capilla",
    "abbey",
    "abadia",
    "monastery",
    "monasterio",
    "convent",
    "convento",
    "castle",
    "castillo",
    "chateau",
    "palace",
    "palacio",
    "palais",
    "bridge",
    "puente",
    "pont",
    "market",
    "mercado",
    "marche",
    "plaza",
    "square",
    "tower",
    "torre",
    "zoo",
    "aquarium",
    "acuario",
    "stadium",
    "estadio",
    "station",
    "estacion",
    "temple",
    "templo",
    "mosque",
    "mezquita",
    "synagogue",
    "sinagoga",
    "monument",
    "monumento",
    "venue",
    "arena",
    "centre",
    "center",
    "centro",
    "house",
    "mansion",
    "building",
    "edificio",
    "lighthouse",
    "faro",
    "fort",
    "fortress",
    "fortaleza",
    "alcazar",
    "shrine",
    "santuario",
    "observatory",
    "observatorio",
    "pavilion",
    "pabellon",
    "cemetery",
    "cementerio",
    "landmark",
    "institucion",
    "institution",
];

pub(crate) fn is_place_kind(word: &str) -> bool {
    PLACE_KINDS.contains(&word)
}

// Words that may stand between the kind and its place: "museum of modern
// art in", "teatro de ópera de". Any other topic ("museum of mining in
// Leeds") can own the place name, so it does not qualify.
const KIND_DESCRIPTORS: &[&str] = &[
    "art",
    "arts",
    "arte",
    "artes",
    "modern",
    "moderno",
    "contemporary",
    "contemporaneo",
    "fine",
    "bellas",
    "decorative",
    "decorativas",
    "opera",
    "mercado",
    "abastos",
    "ciencias",
    "and",
    "y",
];

// A noun phrase that reaches one of these before its kind is about another
// object: "a model of the hall in", "a hotel opposite the museum in".
const PHRASE_BREAKS: &[&str] = &[
    "of", "de", "del", "in", "en", "to", "from", "the", "la", "el", "los", "las", "that", "which",
    "by", "por", "para", "for", "opposite", "beside", "behind", "inside", "outside", "near",
    "next", "about", "with", "con", "not", "no", "que",
];
// These have no fixed position, or no position at all.
const NOT_FIXED: &[&str] = &[
    "fictional",
    "fictitious",
    "imaginary",
    "virtual",
    "online",
    "digital",
    "travelling",
    "traveling",
    "touring",
    "mobile",
    "proposed",
    "planned",
    "ficticio",
    "ficticia",
    "imaginario",
    "imaginaria",
    "itinerante",
    "movil",
    "miniature",
    "miniatura",
    "replica",
];

const LOCATED: &[&str] = &[
    " is located ",
    " is situated ",
    " is based ",
    " se encuentra ",
    " se ubica ",
    " se situa ",
    " esta situado ",
    " esta situada ",
    " esta ubicado ",
    " esta ubicada ",
    " est situe ",
    " est situee ",
    " fica ",
    " esta localizado ",
    " esta localizada ",
];
const PARTICIPLES: &[&str] = &[
    "located",
    "situated",
    "situado",
    "situada",
    "ubicado",
    "ubicada",
    "localizado",
    "localizada",
    "situe",
    "situee",
];
const RELATIVE: &[&str] = &[
    " que se encuentra ",
    " que se ubica ",
    " que se situa ",
    " que esta situado ",
    " que esta situada ",
    " que esta ubicado ",
    " que esta ubicada ",
    " that is located ",
    " that is situated ",
    " which is located ",
    " which is situated ",
];
const COPULAS: &[&str] = &[" is ", " es ", " est "];

// A complement with one of these names a spot, never a town. They only
// stop the spot from being read as a competing town.
const STREET_WORDS: &[&str] = &[
    "street",
    "st",
    "road",
    "rd",
    "avenue",
    "lane",
    "square",
    "place",
    "drive",
    "boulevard",
    "row",
    "terrace",
    "way",
    "close",
    "embankment",
    "quay",
    "calle",
    "c",
    "avenida",
    "av",
    "avda",
    "plaza",
    "paseo",
    "carrera",
    "camino",
    "ronda",
    "travesia",
    "glorieta",
    "rue",
    "rua",
    "via",
    "carrer",
    "passeig",
    "placa",
    "corner",
    "end",
    "edge",
    "bank",
    "banks",
    "orillas",
    "margen",
    "ribera",
];

// The end of a location complement: a new predicate, a relative clause or
// a date. Whatever follows is not part of the place name.
const CHAIN_STOPS: &[&str] = &[
    " founded",
    " fundad",
    " inaugurad",
    " opened",
    " built",
    " construid",
    " dedicated",
    " dedicad",
    " that ",
    " which ",
    " who ",
    " que ",
    " donde ",
    " where ",
    " and ",
    " y ",
    " with ",
    " con ",
    " since ",
    " desde ",
    " for ",
    " para ",
    " from ",
    " between ",
    " entre ",
    " opposite ",
    " near ",
    " cerca ",
    " junto ",
    " frente ",
    " during ",
    " durante ",
    " until ",
    " hasta ",
    " but ",
    " pero ",
    " as ",
    " como ",
    " known ",
    " conocid",
    " home ",
    " it ",
    " its ",
    " is ",
    " was ",
    " es ",
    " fue ",
    " has ",
    " ha ",
    " designed",
    " disenad",
    " owned",
    " run ",
    " managed",
    " gestionad",
];

// Lower-case descriptive prefixes of a town. A capitalised word may be part
// of a different town's name (North Berwick, West Bromwich), and "western
// New York" is a region, so only plain compass nouns are listed.
const TOWN_MODIFIERS: &[&str] = &[
    "the city of ",
    "the town of ",
    "the village of ",
    "the heart of ",
    "the centre of ",
    "the center of ",
    "the city centre of ",
    "the historic centre of ",
    "the historic center of ",
    "downtown ",
    "central ",
    "northeast ",
    "northwest ",
    "southeast ",
    "southwest ",
    "north ",
    "south ",
    "east ",
    "west ",
    "la ciudad espanola de ",
    "la ciudad de ",
    "la localidad de ",
    "el municipio de ",
    "la villa de ",
    "el centro historico de ",
    "el centro de ",
    "el corazon de ",
    "pleno centro de ",
];

/// Folded text next to a copy of equal byte length in which `#` marks each
/// capital, so any slice of one can be checked for proper nouns in the other.
struct Cased {
    folded: String,
    marked: String,
}

impl Cased {
    fn new(text: &str) -> Self {
        let mut folded = String::with_capacity(text.len());
        let mut marked = String::with_capacity(text.len());
        for c in text.chars() {
            let low = fold_letter(c);
            folded.push(low);
            marked.push(if c.is_uppercase() && low.len_utf8() == 1 {
                '#'
            } else {
                low
            });
        }
        Self { folded, marked }
    }

    /// Prefix both copies with the same lower-case text.
    fn prefixed(&self, prefix: &str, skip: usize) -> Self {
        Self {
            folded: format!("{prefix}{}", &self.folded[skip..]),
            marked: format!("{prefix}{}", &self.marked[skip..]),
        }
    }
}

// "National Example Museum (NEM)": the aside repeats the name before it.
// "York (UK)" does not, and stays a qualifier.
fn spells_initials(before: &str, aside: &str) -> bool {
    aside.len() >= 2
        && aside.chars().all(char::is_uppercase)
        && before
            .split_whitespace()
            .filter_map(|word| word.chars().next())
            .filter(|c| c.is_uppercase())
            .collect::<String>()
            .ends_with(aside)
}

fn strip_parentheticals(text: &str) -> String {
    // Keep a short qualifier such as "(Spain)" as a comma part, and any
    // aside that can end or move the venue. Drop the other long asides
    // (former names, other languages) so they cannot hide a subject.
    const CHANGES: &[&str] = &[
        "moved",
        "moving",
        "relocat",
        "closed",
        "demolish",
        "until",
        "now ",
        "traslad",
        "mudad",
        "cerrad",
        "derrib",
        "demolid",
        "hasta",
        "ahora",
        "previously",
        "anteriormente",
    ];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('(') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find(')') else {
            rest = &rest[open..];
            break;
        };
        let inner = &rest[open + 1..open + close];
        let folded: String = inner.chars().map(fold_letter).collect();
        let short = !inner.contains(['(', ';', ':'])
            && inner.split_whitespace().count() <= 3
            && !inner.chars().any(|c| c.is_ascii_digit())
            && !inner.trim().is_empty();
        if spells_initials(&out, inner) {
            out.push(' ');
        } else if short || CHANGES.iter().any(|word| folded.contains(word)) {
            out.push_str(", ");
            out.push_str(inner.trim());
            out.push_str(", ");
        } else {
            out.push(' ');
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(" ,", ",")
        .replace(",,", ",")
}

// A street, a public garden or a number in front of the town. "Carmona,
// Sevilla" and "Buffalo, New York" have the same shape as "South
// Kensington, London", and without a gazetteer the first part may be the
// town and the second its province, so nothing else is skipped.
fn spot_in_town(part: &str) -> bool {
    let words: Vec<&str> = part
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !matches!(*w, "the" | "la" | "el"))
        .collect();
    let [first, .., last] = words.as_slice() else {
        return false;
    };
    matches!(
        *first,
        "calle"
            | "avenida"
            | "avda"
            | "plaza"
            | "paseo"
            | "rue"
            | "rua"
            | "carrer"
            | "passeig"
            | "placa"
            | "barrio"
    ) || matches!(
        *last,
        "street"
            | "road"
            | "avenue"
            | "lane"
            | "square"
            | "boulevard"
            | "gardens"
            | "neighbourhood"
            | "neighborhood"
    )
}

// Split a location complement into comma parts and compare them with the
// requested municipality; later short parts are its qualifiers.
fn chain_locality(
    chain: &str,
    marked: &str,
    target: &Locality,
    explicit: bool,
) -> Option<Locality> {
    let stop = CHAIN_STOPS
        .iter()
        .filter_map(|stop| chain.find(stop).map(|i| (i, *stop)))
        .min();
    let end = stop.map_or(chain.len(), |(i, _)| i);
    // "in York and Leeds" names two towns; do not choose the favorable one.
    if let Some((i, word @ (" and " | " y "))) = stop
        && marked[i + word.len()..].starts_with('#')
    {
        return None;
    }
    let mut parts = Vec::new();
    let mut at = 0;
    for raw in chain[..end].split(',') {
        let mut from = at + (raw.len() - raw.trim_start().len());
        let to = at + raw.trim_end().len();
        at += raw.len() + 1;
        for modifier in TOWN_MODIFIERS {
            if from < to
                && chain[from..to].starts_with(modifier)
                && !marked[from..from + modifier.len()].contains('#')
            {
                from += modifier.len();
            }
        }
        if from < to && parts.len() < 8 {
            parts.push((&chain[from..to], &marked[from..to]));
        }
    }
    let first = parts.iter().position(|(part, _)| !spot_in_town(part))?;
    let (town, written) = parts[first];
    if normalize(town) == target.municipality() {
        let qualifiers = parts[first + 1..]
            .iter()
            .map(|(q, _)| *q)
            .take_while(|q| {
                q.split_whitespace().count() <= 4 && !q.chars().any(|c| c.is_ascii_digit())
            })
            .take(3);
        let text = std::iter::once(town)
            .chain(qualifiers)
            .collect::<Vec<_>>()
            .join(", ");
        return Locality::parse(&text);
    }
    // An explicit location verb with another town is a competing claim;
    // a classification that does not name the town proves nothing, and
    // neither does a street ("on Trumpington Street", "en la calle Ribera").
    let street = town
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| STREET_WORDS.contains(&word));
    // "in the former hospital" describes a building, not another town.
    let described = town.split(' ').next().is_some_and(|word| {
        matches!(
            word,
            "the" | "a" | "an" | "its" | "el" | "la" | "un" | "una" | "su"
        ) && !written.starts_with('#')
    });
    let described = described && !TOWN_NOUNS.iter().any(|noun| town.contains(noun));
    (explicit && !street && !described && (first == 0 || written.starts_with('#')))
        .then(|| Locality::parse(town))
        .flatten()
}

// Finite verbs that make "<venue> in <town>" a subject, e.g. "The Example
// Hall in London has cancelled ...". Conjunctions and titles never qualify.
const SUBJECT_VERBS: &[&str] = &[
    "is",
    "was",
    "has",
    "had",
    "will",
    "hosts",
    "holds",
    "offers",
    "opens",
    "opened",
    "reopened",
    "closed",
    "houses",
    "features",
    "presents",
    "welcomes",
    "remains",
    "stands",
    "lies",
    "attracts",
    "displays",
    "includes",
    "contains",
    "es",
    "fue",
    "ha",
    "habia",
    "sera",
    "abre",
    "abrio",
    "acoge",
    "alberga",
    "cuenta",
    "tiene",
    "ofrece",
    "celebra",
    "esta",
    "permanece",
    "reabre",
    "reabrio",
    "cerro",
    "cierra",
    "expone",
    "muestra",
    "recibe",
];

// Distances, directions and comparisons mention towns the venue is not in.
const ELSEWHERE: &[&str] = &[
    "those",
    "like",
    "than",
    "style",
    "near",
    "from",
    "to",
    "between",
    "outside",
    "away",
    "minutes",
    "minute",
    "miles",
    "mile",
    "km",
    "hour",
    "hours",
    "towards",
    "direction",
    "minutos",
    "kilometros",
    "horas",
    "hora",
    "cerca",
    "fuera",
    "estilo",
    "carretera",
    "hacia",
    "direccion",
    "similar",
    "entre",
    "desde",
    "afueras",
    "outskirts",
    "overlooking",
    "facing",
    "view",
    "views",
    "vistas",
    "vista",
    "mirador",
    "salida",
    "vecino",
    "vecina",
    "proximo",
    "proxima",
    "alrededores",
    "inmediaciones",
    "road",
    "border",
    "frontera",
    "limite",
    "beyond",
];

const TOWN_NOUNS: &[&str] = &[
    "city",
    "town",
    "village",
    "ciudad",
    "localidad",
    "municipio",
    "villa",
];

// The span of "the city of", "the English city of", "la ciudad de" or "la
// ciudad andaluza de", with the surrounding spaces.
fn town_marker(text: &str) -> Option<(usize, usize)> {
    let mut words = Vec::new();
    let mut at = 0;
    for word in text.split(' ') {
        words.push((at, word));
        at += word.len() + 1;
    }
    words.windows(4).enumerate().find_map(|(i, four)| {
        let word = |n: usize| four[n].1;
        let twin = |w: &str| matches!(w, "twin" | "sister" | "hermana");
        let count = match (word(0), word(1), word(2), word(3)) {
            ("the", noun, "of", _) | ("la" | "el", noun, "de", _) if TOWN_NOUNS.contains(&noun) => {
                3
            }
            ("the", kind, noun, "of") if TOWN_NOUNS.contains(&noun) && !twin(kind) => 4,
            ("la" | "el", noun, kind, "de") if TOWN_NOUNS.contains(&noun) && !twin(kind) => 4,
            _ => return None,
        };
        let start = words[i].0.checked_sub(1)?;
        let (last, tail) = words[i + count - 1];
        let end = last + tail.len() + 1;
        (end <= text.len()).then_some((start, end - start))
    })
}

// "in the city of X" and "en la ciudad de X" name the municipality wherever
// they stand in the complement ("on a hill in the city of X").
fn marked_town(predicate: &str, marked: &str, target: &Locality) -> Option<Locality> {
    if ![" in ", " on ", " at ", " en ", " sobre "]
        .iter()
        .any(|s| predicate.starts_with(s))
    {
        return None;
    }
    let end = CHAIN_STOPS
        .iter()
        .filter_map(|stop| predicate.find(stop))
        .min()
        .unwrap_or(predicate.len());
    let (at, len) = town_marker(&predicate[..end])?;
    let before = &predicate[..at];
    // "the City of York Estate" is a proper name; "the English city of" is not.
    if !marked[at..at + len]
        .split(' ')
        .any(|word| TOWN_NOUNS.contains(&word))
        || before.contains(',')
        || before.split_whitespace().count() > 9
        || before.split_whitespace().any(|w| ELSEWHERE.contains(&w))
    {
        return None;
    }
    let rest = &predicate[at + len..end];
    let name = [",", " in ", " en "]
        .iter()
        .filter_map(|b| rest.find(b))
        .min()
        .map_or(rest, |i| &rest[..i]);
    // "the city of York and Leeds" is not a single town.
    if name.len() == rest.len()
        && [" and ", " y "]
            .iter()
            .any(|w| predicate[end..].starts_with(w) && marked[end + w.len()..].starts_with('#'))
    {
        return None;
    }
    // Keep the qualifiers of "the city of York, England" for the comparison.
    let from = at + len;
    if normalize(name) == target.municipality() && rest[name.len()..].starts_with(',') {
        return chain_locality(&predicate[from..end], &marked[from..end], target, false);
    }
    Locality::parse(name)
}

// The town after a locative preposition: the last "in" before the first
// comma, so that a street or building ("on X Street ... in central Y") can
// precede it. Returns the offset of the town in the predicate.
fn located_complement(predicate: &str) -> Option<usize> {
    let start = [" in ", " on ", " at ", " en ", " em ", " within "]
        .iter()
        .find(|s| predicate.starts_with(*s))?
        .len();
    // "in southwest London founded in 1759": a new predicate ends the place.
    let end = CHAIN_STOPS
        .iter()
        .filter(|stop| **stop != " opposite ")
        .filter_map(|stop| predicate.find(stop))
        .chain(predicate.find(','))
        .min()
        .unwrap_or(predicate.len());
    let head = &predicate[..end];
    let offset = [" in ", " en ", " em "]
        .iter()
        .filter_map(|c| head.rfind(c).map(|i| i + c.len()))
        .max()
        .map_or(start, |i| i.max(start));
    let skipped = head.get(start..offset).unwrap_or_default();
    (!skipped.split_whitespace().any(|w| ELSEWHERE.contains(&w))).then_some(offset)
}

// "is a|the [adjectives] <kind>": returns the words with their offsets and
// the index after the kind. The venue itself must be the thing classified.
fn classified_kind(predicate: &str) -> Option<(Vec<(usize, &str)>, usize)> {
    let head = predicate.split(',').next().unwrap_or(predicate);
    let mut words = Vec::new();
    let mut at = 0;
    for word in head.split(' ') {
        if !word.is_empty() {
            words.push((at, word));
        }
        at += word.len() + 1;
    }
    let article = words.first()?.1;
    if !matches!(
        article,
        "a" | "an" | "the" | "un" | "una" | "el" | "la" | "le" | "une"
    ) {
        return None;
    }
    let mut kind = words
        .iter()
        .skip(1)
        .take(7)
        .position(|(_, w)| PLACE_KINDS.contains(w))?
        + 1;
    if words[1..kind]
        .iter()
        .any(|(_, w)| PHRASE_BREAKS.contains(w) || NOT_FIXED.contains(w))
    {
        return None;
    }
    while words
        .get(kind + 1)
        .is_some_and(|(_, w)| PLACE_KINDS.contains(w))
    {
        kind += 1;
    }
    // "an art gallery and concert hall in"
    if words
        .get(kind + 1)
        .is_some_and(|(_, w)| matches!(*w, "and" | "y"))
        && let Some(extra) = words[kind + 2..]
            .iter()
            .take(4)
            .take_while(|(_, w)| {
                !PHRASE_BREAKS.contains(w)
                    && !NOT_FIXED.contains(w)
                    && !matches!(*w, "a" | "an" | "un" | "una" | "its" | "su")
            })
            .enumerate()
            .filter(|(_, (_, w))| PLACE_KINDS.contains(w))
            .map(|(i, _)| i)
            .last()
    {
        kind += 2 + extra;
    }
    Some((words, kind + 1))
}

fn classification(predicate: &str, marked: &str, target: &Locality) -> Option<Locality> {
    let (words, mut next) = classified_kind(predicate)?;
    // Spanish and French adjectives follow the noun ("museo municipal en").
    if matches!(words[0].1, "un" | "una" | "el" | "la" | "le" | "une") {
        for _ in 0..3 {
            let (_, word) = words.get(next)?;
            if NOT_FIXED.contains(word) {
                return None;
            }
            if PHRASE_BREAKS.contains(word)
                || PARTICIPLES.contains(word)
                || ["ando", "endo", "ado", "ada", "ido", "ida"]
                    .iter()
                    .any(|end| word.ends_with(end))
            {
                break;
            }
            next += 1;
        }
    }
    let mut claim = None;
    loop {
        let &(offset, word) = words.get(next)?;
        // "un teatro que se encuentra en", "a museum that is located in"
        if let Some((0, len)) = first_of(&predicate[offset - 1..], RELATIVE) {
            let from = offset - 1 + len - 1;
            return marked_town(&predicate[from..], &marked[from..], target).or_else(|| {
                let from = from + located_complement(&predicate[from..])?;
                chain_locality(&predicate[from..], &marked[from..], target, true)
            });
        }
        let tail = offset + word.len();
        let place = if PARTICIPLES.contains(&word) {
            tail
        } else {
            offset - 1
        };
        if !matches!(word, "of" | "de")
            && let Some(town) = marked_town(&predicate[place..], &marked[place..], target)
        {
            return Some(town);
        }
        if PARTICIPLES.contains(&word) {
            if word.starts_with("situe") && predicate[tail..].starts_with(" a ") {
                let from = tail + " a ".len();
                return chain_locality(&predicate[from..], &marked[from..], target, true);
            }
            let from = tail + located_complement(&predicate[tail..])?;
            return chain_locality(&predicate[from..], &marked[from..], target, true);
        }
        if matches!(word, "in" | "en" | "em" | "at" | "on" | "within") {
            let from = offset - 1 + located_complement(&predicate[offset - 1..])?;
            return chain_locality(&predicate[from..], &marked[from..], target, false);
        }
        if !matches!(word, "of" | "de") {
            return claim;
        }
        claim = chain_locality(
            predicate.get(tail + 1..)?,
            marked.get(tail + 1..)?,
            target,
            false,
        );
        if claim.is_some() {
            return claim;
        }
        next += 1;
        let topic = next;
        while words
            .get(next)
            .is_some_and(|(_, w)| KIND_DESCRIPTORS.contains(w))
        {
            next += 1;
        }
        if topic == next {
            return None;
        }
    }
}

fn first_of(text: &str, phrases: &[&str]) -> Option<(usize, usize)> {
    phrases
        .iter()
        .filter_map(|p| text.find(p).map(|i| (i, p.len())))
        .min()
}

// The venue as the subject, with an optional aside between commas: "X, now
// known as Y, is ...". A phrase such as "Near X, a hotel, is" is not X.
fn subject_named(subject: &str, entity: &[String]) -> bool {
    let subject = subject.trim().trim_end_matches(',').trim();
    if named_subject(subject, entity) {
        return true;
    }
    subject.split_once(',').is_some_and(|(name, _)| {
        named_subject(name, entity)
            && name
                .split_whitespace()
                .find(|w| !matches!(*w, "the" | "el" | "la" | "los" | "las" | "le" | "les"))
                .is_some_and(|first| {
                    entity.first().is_some_and(|word| word == first) || venue_kind(first)
                })
    })
}

fn placement(
    clause: &str,
    entity: &[String],
    target: &Locality,
    continued: bool,
) -> Option<Locality> {
    if entity.is_empty() {
        return None;
    }
    let text = Cased::new(&strip_parentheticals(clause));
    // A pronoun or a null subject continues only a sentence that defined
    // the venue (see `assertions`), and only with an explicit location verb.
    let body = if !continued {
        text.prefixed(" ", 0)
    } else if text.folded.starts_with("it ") {
        text.prefixed(" x", 2)
    } else if text.folded.starts_with("se ") || text.folded.starts_with("esta ") {
        text.prefixed(" x ", 0)
    } else {
        return None;
    };
    let (folded, marked) = (body.folded.as_str(), body.marked.as_str());
    // A physical-location predicate attached to the venue as subject, not a
    // travel direction, an event's location or an audience's residence.
    let located = first_of(folded, LOCATED);
    let copula = first_of(folded, COPULAS);
    if let Some((at, len)) = located
        && copula.is_none_or(|(other, _)| at <= other)
        && (continued || subject_named(&folded[..at], entity))
    {
        let from = at + len - 1;
        if let Some(town) = marked_town(&folded[from..], &marked[from..], target) {
            return Some(town);
        }
        let verb = &folded[at..at + len];
        let offset = if verb.contains(" situe") && folded[from..].starts_with(" a ") {
            " a ".len()
        } else {
            located_complement(&folded[from..])?
        };
        return chain_locality(
            &folded[from + offset..],
            &marked[from + offset..],
            target,
            true,
        );
    }
    if continued {
        return None;
    }
    if let Some((at, len)) = copula
        && subject_named(&folded[..at], entity)
    {
        return classification(&folded[at + len..], &marked[at + len..], target);
    }
    // "The Example Hall in London has ...": the town qualifies the subject,
    // which must govern a finite verb. A title or a list does not.
    [" in ", " en "].iter().find_map(|connector| {
        let at = folded.find(connector)?;
        if !subject_named(&folded[..at], entity) {
            return None;
        }
        let from = at + connector.len();
        let place = chain_locality(&folded[from..], &marked[from..], target, false)?;
        let after = normalize(&folded[from..]);
        let end = first_of(&folded[from..], CHAIN_STOPS).map_or(folded.len(), |(i, _)| from + i);
        let qualifiers: Vec<String> = folded[from..end]
            .split(',')
            .skip(1)
            .take(3)
            .map(normalize)
            .collect();
        after
            .strip_prefix(place.municipality())?
            .split_whitespace()
            .find(|w| {
                !qualifiers
                    .iter()
                    .any(|q| q.split_whitespace().any(|x| x == *w))
            })
            .is_some_and(|verb| SUBJECT_VERBS.contains(&verb))
            .then_some(place)
    })
}

// Split prose into sentences without breaking inside parentheses or
// decimal numbers and domain names.
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    let bytes = text.as_bytes();
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '\n' => {
                depth = 0;
                out.push(&text[start..i]);
                start = i + 1;
            }
            '.' | ';' | '!' | '?' if depth == 0 => {
                let next = bytes.get(i + 1).copied();
                if next.is_none_or(|b| b.is_ascii_whitespace()) || c != '.' {
                    out.push(&text[start..i]);
                    start = i + 1;
                }
            }
            _ => {}
        }
        if out.len() >= 1024 {
            return out;
        }
    }
    out.push(&text[start..]);
    out
}

// The previous sentence located or classified the venue and mentioned no
// other place, so "it" in the next one can only be the venue.
fn defines_venue(clause: &str, entity: &[String]) -> bool {
    let folded = format!(
        " {}",
        strip_parentheticals(clause)
            .chars()
            .map(fold_letter)
            .collect::<String>()
    );
    let kinds = |text: &str| {
        text.split(|c: char| !c.is_alphanumeric())
            .any(|w| PLACE_KINDS.contains(&w))
    };
    let located = first_of(&folded, LOCATED);
    let copula = first_of(&folded, COPULAS);
    if let Some((at, len)) = located
        && copula.is_none_or(|(other, _)| at <= other)
    {
        return subject_named(&folded[..at], entity) && !kinds(&folded[at + len..]);
    }
    let Some((at, len)) = copula else {
        return false;
    };
    let predicate = &folded[at + len..];
    subject_named(&folded[..at], entity)
        && classified_kind(predicate).is_some_and(|(words, next)| {
            words
                .get(next)
                .is_none_or(|(offset, _)| !kinds(&predicate[*offset..]))
                && !predicate
                    .split_once(',')
                    .is_some_and(|(_, rest)| kinds(rest))
        })
}

fn assertions<'a>(
    text: &'a str,
    entity: &'a [String],
    target: &'a Locality,
) -> impl Iterator<Item = (Locality, &'a str)> + 'a {
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let mut previous: Option<&str> = None;
        for clause in sentences(raw).into_iter().map(str::trim) {
            if clause.is_empty() {
                continue;
            }
            // A question asserts nothing.
            let end = clause.as_ptr() as usize + clause.len() - raw.as_ptr() as usize;
            if clause.starts_with('¿') || raw[end..].trim_start().starts_with('?') {
                previous = None;
                continue;
            }
            let continued = previous.is_some_and(|p| defines_venue(p, entity));
            if let Some(locality) = placement(clause, entity, target, false).or_else(|| {
                continued
                    .then(|| placement(clause, entity, target, true))
                    .flatten()
            }) {
                out.push((locality, clause));
            }
            previous = Some(clause);
        }
    }
    out.into_iter()
}

fn heading_locality(heading: &str, entity: &[String], target: &Locality) -> Option<Locality> {
    if entity.is_empty() {
        return None;
    }
    if let Some((locality, _)) = assertions(heading, entity, target).next() {
        return Some(locality);
    }
    let folded: String = heading.chars().map(fold_letter).collect();
    for connector in [" in ", " en ", " em "] {
        if let Some((name, town)) = folded.split_once(connector)
            && named_subject(name, entity)
        {
            return Locality::parse(town);
        }
    }
    // A narrowly shaped, entity-named heading, e.g. "Welcome to X's historic Y".
    for possessive in ["'s ", "’s "] {
        if let Some((town, name)) = folded.split_once(possessive) {
            let town = town
                .trim()
                .strip_prefix("welcome to ")
                .unwrap_or(town.trim());
            let name = name
                .strip_prefix("historic ")
                .or_else(|| name.strip_prefix("historical "))
                .unwrap_or(name);
            if named_subject(name, entity) {
                return Locality::parse(town);
            }
        }
    }
    None
}

fn matching_passage(excerpt: &str, paragraph: &str) -> bool {
    let quote = normalize(excerpt);
    !quote.is_empty() && format!(" {} ", normalize(paragraph)).contains(&format!(" {quote} "))
}

const VENUE_VERBS: &[&str] = &[
    " is ", " was ", " has ", " opens ", " holds ", " esta ", " es ", " abre ", " est ",
];

fn subject_end(text: &str) -> Option<usize> {
    VENUE_VERBS.iter().filter_map(|verb| text.find(verb)).min()
}

fn para_subject(paragraph: &str, entity: &[String], target: &Locality) -> bool {
    if entity.is_empty() {
        return false;
    }
    let Cased { folded, marked } = Cased::new(&strip_parentheticals(paragraph));
    let Some(end) = subject_end(&folded) else {
        return folded
            .split_once(',')
            .is_some_and(|(subject, _)| named_subject(subject, entity));
    };
    let (subject, predicate) = folded.split_at(end);
    let mut name = subject;
    if let Some((prefix, aside)) = subject.split_once(',')
        && named_subject(prefix, entity)
    {
        // A bare appositive can itself name a city ("Library, York, is ...").
        // Prepositional phrases are checked separately by scope_switch.
        let aside = aside.trim_end_matches([',', ' ']).trim();
        // A lower-case description ("now known as Y") names no place.
        let described = marked[prefix.len() + 1..]
            .trim_start()
            .starts_with(char::is_lowercase);
        if !described
            && ![" in ", " en ", " em "]
                .iter()
                .any(|link| aside.contains(link))
            && !Locality::parse(aside)
                .is_some_and(|place| target.compare(&place) == LocalityMatch::Match)
        {
            return false;
        }
        name = prefix;
    }
    for connector in [" in ", " en ", " em "] {
        if let Some((prefix, place)) = name.split_once(connector) {
            if !Locality::parse(place.trim_end_matches([',', ' ']))
                .is_some_and(|place| target.compare(&place) == LocalityMatch::Match)
            {
                return false;
            }
            name = prefix;
            break;
        }
    }
    let words = tokenize(name);
    let same_venue = named_subject(name, entity)
        || (words.len() == 1 && venue_kind(&words[0]) && entity.contains(&words[0]));
    same_venue
        && !assertions(&format!("{name}{predicate}"), &words, target)
            .any(|(place, _)| target.compare(&place) != LocalityMatch::Match)
}

// A bare street number is not a time. Require a clock, a meridiem or a
// bounded hour followed by the end of the phrase.
fn temporal(connector: &str, phrase: &str) -> bool {
    if matches!(connector, " in " | " en " | " em ") && calendar_phrase(phrase) {
        return true;
    }
    // Match the complete complement. A season or a clock prefix can also
    // be part of an address.
    if matches!(connector, " in " | " en " | " em ")
        && matches!(
            phrase,
            "summer"
                | "winter"
                | "spring"
                | "autumn"
                | "fall"
                | "verano"
                | "invierno"
                | "primavera"
                | "otono"
                | "the morning"
                | "the afternoon"
                | "the evening"
        )
    {
        return true;
    }
    if connector != " at " {
        return false;
    }
    if matches!(phrase, "noon" | "midnight") {
        return true;
    }
    let time = phrase
        .strip_suffix("am")
        .or_else(|| phrase.strip_suffix("pm"))
        .unwrap_or(phrase)
        .trim_end();
    let (hour, minutes) = time.split_once(':').unwrap_or((time, "00"));
    hour.parse::<u8>().is_ok_and(|h| h < 24)
        && minutes.len() == 2
        && minutes.parse::<u8>().is_ok_and(|m| m < 60)
}

// A year, a month with its year, a decade or a century ("in 1856",
// "in May 2016", "in the 1990s", "en el siglo XIX") is a time, not a place.
// The whole complement must be the date: "in 1856 Calle Mayor" is not.
fn calendar_phrase(phrase: &str) -> bool {
    const MONTHS: &[&str] = &[
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
        "enero",
        "febrero",
        "marzo",
        "abril",
        "mayo",
        "junio",
        "julio",
        "agosto",
        "septiembre",
        "octubre",
        "noviembre",
        "diciembre",
    ];
    let year = |w: &str| w.len() == 4 && w.parse::<u16>().is_ok_and(|y| (1000..=2099).contains(&y));
    let words: Vec<&str> = phrase
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .collect();
    let month = |w: &str| MONTHS.contains(&w);
    let day = |w: &str| w.parse::<u8>().is_ok_and(|d| (1..=31).contains(&d));
    match words.as_slice() {
        [y] => year(y),
        [m, y] => {
            month(m) && year(y)
                || matches!(*m, "the" | "los") && y.strip_suffix('s').is_some_and(year)
        }
        [a, b, c] => {
            day(a) && month(b) && year(c)
                || month(a) && *b == "de" && year(c)
                || *a == "the" && matches!(*c, "century" | "centuries")
                || *a == "el" && *b == "siglo"
        }
        [d, de, m, de2, y] => day(d) && *de == "de" && month(m) && *de2 == "de" && year(y),
        _ => false,
    }
}

// A year that opens a longer complement ("in 1816 under the will of") is
// still a date. A capital right after the number may be a street or
// a town; later locative phrases are checked on their own.
fn opens_with_year(connector: &str, phrase: &str, written: &str) -> bool {
    matches!(connector, " in " | " en " | " em ")
        && phrase.split_once(' ').is_some_and(|(year, rest)| {
            let year = year.trim_end_matches(',');
            year.len() == 4
                && year
                    .parse::<u16>()
                    .is_ok_and(|y| (1000..=2099).contains(&y))
                && !written[written.len() - rest.len()..].starts_with('#')
                && !rest.split_whitespace().any(|w| STREET_WORDS.contains(&w))
        })
}

// A country, a continent or a described area without a proper noun ("en el
// norte de España", "in western Europe", "at the end of the street") cannot
// compete with the requested town. "in the Leeds depot" can.
fn wider_than_town(place: &str, written: &str, target: &Locality) -> bool {
    const CONTINENTS: &[&str] = &[
        "europe",
        "asia",
        "africa",
        "america",
        "the americas",
        "north america",
        "south america",
        "latin america",
        "oceania",
        "the world",
        "europa",
        "el mundo",
        "america latina",
        "latinoamerica",
        "norteamerica",
        "sudamerica",
    ];
    const ARTICLES: &[&str] = &[
        "the", "el", "la", "los", "las", "le", "les", "a", "an", "un", "una", "its", "his", "her",
        "their", "our", "my", "your", "su", "sus", "this", "these", "that", "those", "este",
        "esta", "estos", "estas", "ese", "esa", "nuestro", "nuestra", "nuestros", "nuestras",
        "some", "each", "every", "all", "cada", "todo", "toda", "todos", "todas",
    ];
    const AREAS: &[&str] = &[
        "western ",
        "eastern ",
        "northern ",
        "southern ",
        "central ",
        "the north of ",
        "the south of ",
        "the east of ",
        "the west of ",
        "el norte de ",
        "el sur de ",
        "el este de ",
        "el oeste de ",
    ];
    let wide = |phrase: &str| {
        CONTINENTS.contains(&phrase)
            || !phrase.contains(',')
                && Locality::parse(&format!("x, {phrase}"))
                    .as_ref()
                    .and_then(Locality::country_code)
                    .is_some_and(|code| target.country_code().is_none_or(|own| own == code))
    };
    if wide(place)
        || AREAS
            .iter()
            .any(|area| place.strip_prefix(area).is_some_and(wide))
    {
        return true;
    }
    !written.contains('#')
        && !place.contains("capital")
        && place
            .split_whitespace()
            .next()
            .is_some_and(|word| ARTICLES.contains(&word))
}

// "Bilbao, capital de Vizcaya, en el País Vasco": a phrase that continues
// the requested town without a new predicate is its region.
fn follows_town(before: &str, target: &Locality) -> bool {
    let text = format!("{before} ");
    let town = target.municipality();
    text.rmatch_indices(town).next().is_some_and(|(at, _)| {
        let gap = &text[at + town.len()..];
        [" in ", " en ", " de ", " of "]
            .iter()
            .any(|link| text[..at].ends_with(link))
            && gap.starts_with([',', ' '])
            && !CHAIN_STOPS.iter().any(|stop| gap.contains(stop))
            && gap.split_whitespace().count() <= 12
    })
}

fn names_other_country(place: &str, target: &Locality) -> bool {
    let code = Locality::parse(&format!("x, {}", place.rsplit(',').next().unwrap_or(place)));
    code.as_ref()
        .and_then(Locality::country_code)
        .zip(target.country_code())
        .is_some_and(|(a, b)| a != b)
}

fn non_geographic_usage(before: &str, connector: &str, after: &str) -> bool {
    if temporal(connector, after) {
        return true;
    }
    const LANGUAGES: &[&str] = &[
        "english",
        "spanish",
        "french",
        "german",
        "italian",
        "portuguese",
        "ingles",
        "espanol",
        "frances",
        "aleman",
        "italiano",
        "portugues",
    ];
    const ACTIVITIES: &[&str] = &[
        "tour", "tours", "visits", "guides", "talks", "visitas", "visita", "guias", "charlas",
    ];
    if matches!(connector, " in " | " en ")
        && LANGUAGES.contains(&after)
        && before
            .split_whitespace()
            .rev()
            .take_while(|w| !matches!(*w, "and" | "y"))
            .any(|w| ACTIVITIES.contains(&w))
    {
        return true;
    }
    if connector != " in " {
        return false;
    }
    if before.is_empty() {
        return matches!(
            after.split_whitespace().next(),
            Some("his" | "her" | "their" | "its")
        );
    }
    // A comparison such as "the oldest ... library in Scotland".
    let Some((_, description)) = before.rsplit_once(',') else {
        return false;
    };
    let mut words = description.split_whitespace();
    words.next() == Some("the")
        && matches!(
            words.next(),
            Some("oldest" | "largest" | "smallest" | "newest")
        )
        && words.next_back().is_some_and(venue_kind)
}

// Bind negation to a location predicate, not an earlier fee or booking rule.
fn denies_place(before: &str) -> bool {
    let words = normalize(before);
    for word in words.split_whitespace().rev() {
        match word {
            "not" | "no" | "never" | "nao" | "pas" | "nunca" | "t" => return true,
            "based" | "located" | "situated" | "longer" | "currently" | "now" | "still"
            | "open" | "esta" | "ha" | "estado" | "se" | "encuentra" | "situado" | "situada"
            | "ubicado" | "ubicada" | "abre" | "ya" | "mas" | "aqui" => (),
            _ => break,
        }
    }
    false
}

fn venue_move(clause: &str, target: &Locality) -> bool {
    const MOVEMENT: &[&str] = &[
        "move",
        "moves",
        "moved",
        "moving",
        "relocate",
        "relocates",
        "relocated",
        "relocating",
        "transfer",
        "transferring",
        "transferred",
        "traslado",
        "trasladado",
        "trasladada",
        "trasladarse",
        "mudado",
        "mudo",
        "mudarse",
        "muda",
    ];
    const OBJECTS: &[&str] = &[
        "collection",
        "books",
        "exhibits",
        "coleccion",
        "libros",
        "obras",
    ];
    const INTERIOR: &[&str] = &[
        "shelf", "shelves", "floor", "room", "piso", "planta", "sala", "estante",
    ];
    let mut previous = "";
    let mut words = clause.split_whitespace();
    while let Some(word) = words.next() {
        if MOVEMENT.contains(&word) {
            // Require both an exhibit as the object and an internal destination.
            let object = OBJECTS.contains(&previous)
                || words
                    .clone()
                    .find(|w| !matches!(*w, "the" | "its" | "de" | "la" | "los" | "su"))
                    .is_some_and(|w| OBJECTS.contains(&w));
            let mut destination = words.clone();
            if !destination.any(|w| matches!(w, "to" | "a" | "al")) {
                return true;
            }
            if object && destination.clone().any(|w| INTERIOR.contains(&w)) {
                previous = word;
                continue;
            }
            // An explicit move back to the requested town is compatible.
            let place = destination.collect::<Vec<_>>().join(" ");
            if !Locality::parse(&place).is_some_and(|p| target.compare(&p) == LocalityMatch::Match)
            {
                return true;
            }
        }
        previous = word;
    }
    false
}

// A notice can change the location of visitor services without naming
// the venue. Treat a labelled address separately from a prose destination.
fn conflicting_notice(clause: &str, target: &Locality) -> bool {
    if let Some((label, address)) = clause.split_once(':')
        && label.split_whitespace().any(|word| {
            matches!(
                word,
                "address" | "location" | "direccion" | "ubicacion" | "sede"
            )
        })
    {
        let town = address.split_once(',').map_or(address, |(_, town)| town);
        return !Locality::parse(town).is_some_and(|p| target.compare(&p) == LocalityMatch::Match);
    }
    const SUBJECTS: &[&str] = &[
        "service",
        "services",
        "building",
        "premises",
        "venue",
        "site",
        "office",
        "offices",
        "operations",
        "operation",
        "operaciones",
        "base",
        "headquarters",
        "address",
        "location",
        "servicio",
        "servicios",
        "edificio",
        "sede",
        "oficina",
        "oficinas",
        "instalaciones",
    ];
    let mut subject = clause.starts_with("la entrada ") || clause.starts_with("the entrance ");
    let mut words = clause.split_whitespace();
    while let Some(word) = words.next() {
        if subject
            && matches!(
                word,
                "from" | "to" | "in" | "at" | "desde" | "a" | "al" | "en"
            )
        {
            let place = words.collect::<Vec<_>>().join(" ");
            return !temporal(&format!(" {word} "), &place)
                && !Locality::parse(&place)
                    .is_some_and(|p| target.compare(&p) == LocalityMatch::Match);
        }
        subject |= SUBJECTS.contains(&word);
    }
    false
}

// Without punctuation accept only a numbered street with a bounded name
// and an explicit street designator. Compare the entire remaining town,
// never a suffix of an otherwise unknown address.
fn address_town(place: &str) -> Option<&str> {
    if !place.starts_with(|c: char| c.is_ascii_digit()) {
        return Some(place);
    }
    if let Some((_, town)) = place.split_once(',') {
        return Some(town);
    }
    let mut words = place.splitn(4, ' ');
    let number = words.next()?;
    let first = words.next()?;
    let second = words.next()?;
    if !number.chars().all(|c| c.is_ascii_digit())
        || !(matches!(first, "calle" | "avenida" | "plaza" | "paseo")
            || matches!(
                second,
                "street" | "road" | "avenue" | "lane" | "drive" | "square"
            ))
    {
        return None;
    }
    words.next()
}

// A heading cannot resolve a competing place in an appositive, opening
// hours or a later sentence. Check these independently of subject parsing:
// even a pronoun or a verbless clause can change the scope.
fn incompatible_context(
    clause: &str,
    marked: &str,
    target: &Locality,
    check_phrases: bool,
) -> bool {
    if clause
        .split(" and ")
        .flat_map(|part| part.split(" y "))
        .any(|part| venue_move(part, target) || conflicting_notice(part, target))
    {
        return true;
    }
    // `clause` comes from `strip_parentheticals`, so single spaces already.
    let folded = format!(" {clause} ");
    let marked = format!(" {marked} ");
    for connector in [
        " in ",
        " en ",
        " em ",
        " near ",
        " at ",
        " situe a ",
        " situee a ",
    ] {
        for (index, _) in folded.match_indices(connector) {
            let before = &folded[..index];
            let from = index + connector.len();
            let after = folded[from..].trim_end();
            let end = [
                " and ", " is ", " was ", " opens ", " holds ", " y ", " esta ", " abre ",
                " from ", " to ", " for ", " para ",
            ]
            .iter()
            .filter_map(|separator| after.find(separator))
            .min()
            .unwrap_or(after.len());
            let place = after[..end].trim_end_matches([',', ' ']);
            let written = &marked[from..from + place.len()];
            if non_geographic_usage(before, connector, place)
                || opens_with_year(connector, place, written)
            {
                continue;
            }
            if !denies_place(before)
                && (wider_than_town(place, written, target)
                    || marked_town(&folded[index..], &marked[index..], target)
                        .is_some_and(|town| target.compare(&town) == LocalityMatch::Match)
                    || matches!(connector, " in " | " en ")
                        && follows_town(before, target)
                        && !names_other_country(place, target))
            {
                continue;
            }
            if denies_place(before) {
                return true;
            }
            // An incidental preposition in a notice cannot establish a
            // location. Only let it end the section for a venue claim.
            let placement = before.split_whitespace().next_back().is_some_and(|word| {
                matches!(
                    word,
                    "located"
                        | "based"
                        | "situated"
                        | "now"
                        | "currently"
                        | "ahora"
                        | "ubicado"
                        | "ubicada"
                        | "situada"
                        | "situado"
                        | "sede"
                        | "headquarters"
                ) || venue_kind(word)
            });
            if !check_phrases
                && !placement
                && !before.is_empty()
                && !place.chars().any(|c| c.is_ascii_digit())
            {
                continue;
            }
            if !address_town(place)
                .and_then(Locality::parse)
                .is_some_and(|place| target.compare(&place) == LocalityMatch::Match)
                && !chain_locality(place, written, target, false)
                    .is_some_and(|place| target.compare(&place) == LocalityMatch::Match)
            {
                return true;
            }
        }
    }
    false
}

fn scope_switch(text: &str, entity: &[String], target: &Locality, attributed: bool) -> bool {
    let boundary = format!(" {} ", normalize(text));
    [
        " annex ",
        " anexo ",
        " another venue ",
        " new location ",
        " nueva sede ",
        " branch ",
        " affiliate ",
        " campus ",
        " sister venue ",
        " other location ",
        " filial ",
        " sucursal ",
        " otra sede ",
        " venue in ",
        " visitors from ",
        " readers from ",
        " audience ",
        " readers ",
        " seguidores ",
        " audiencia ",
        " nos siguen ",
        " nuestras instalaciones en ",
    ]
    .iter()
    .any(|marker| boundary.contains(marker))
        || sentences(text).into_iter().any(|clause| {
            let Cased { folded, marked } = Cased::new(&strip_parentheticals(clause));
            // A new venue subject (also in a later sentence) may not borrow the anchor.
            let predicate = subject_end(&folded);
            incompatible_context(&folded, &marked, target, attributed || predicate.is_some())
                || predicate.is_some_and(|end| {
                    tokenize(&folded[..end]).iter().any(|word| venue_kind(word))
                        && !para_subject(clause, entity, target)
                })
        })
}

pub(crate) fn preserve_unverified(page: &mut DocumentPage, reason: DocumentReason) {
    page.unverified_excerpts.extend(
        page.evidence
            .drain(..)
            .map(|excerpt| UnverifiedDocumentExcerpt { excerpt, reason }),
    );
    page.structured_data.clear();
    page.reason = Some(reason);
}

// A paragraph that also reports a move, a closure or a denial cannot give
// up only its favorable sentence.
fn reports_change(paragraph: &str, target: &Locality) -> bool {
    const SIGNALS: &[&str] = &[
        " no longer ",
        " is not ",
        " not in ",
        " closed ",
        " closure ",
        " demolished ",
        " relocat",
        " moved ",
        " moving ",
        " new home ",
        " former home ",
        " former site ",
        " former location ",
        " formerly in ",
        " formerly located ",
        " was located ",
        " temporarily ",
        " ya no ",
        " no se ",
        " no esta ",
        " cerrado ",
        " cerrada ",
        " cerro sus ",
        " traslad",
        " antigua sede ",
        " antigua ubicacion ",
        " derribado ",
        " demolido ",
        " nueva sede ",
        " temporalmente ",
        " se encontraba ",
        " estaba situad",
    ];
    let folded = format!(" {} ", normalize(paragraph));
    SIGNALS.iter().any(|signal| folded.contains(signal)) || venue_move(&folded, target)
}

// The one sentence of the visible text that places the venue in the town,
// as a literal span of the publisher's Markdown. The sentence has to pass
// every check on its own; a pronoun is not enough.
fn location_sentence(
    content: &str,
    entity: &[String],
    target: &Locality,
) -> Option<(String, String)> {
    content.lines().take(2048).find_map(|line| {
        if line.trim_start().starts_with('|') {
            return None;
        }
        let visible = visible_text(line);
        let (_, claim) = assertions(&visible, entity, target).find(|(place, claim)| {
            target.compare(place) == LocalityMatch::Match
                && placement(claim, entity, target, false).is_some()
                && !scope_switch(claim, entity, place, true)
        })?;
        if reports_change(&visible, target) {
            return None;
        }
        let ends = |c: char| matches!(c, '.' | ';' | '!');
        let starts = std::iter::once(0).chain(
            line.match_indices(char::is_whitespace)
                .map(|(i, c)| i + c.len())
                .filter(|i| line[..*i].trim_end().ends_with([')', '.', ';', '!', '?'])),
        );
        for from in starts.take(24) {
            let stops = line[from..]
                .match_indices(ends)
                .map(|(i, c)| from + i + c.len())
                .chain(std::iter::once(line.len()));
            for to in stops.take(48) {
                let quote = line[from..to].trim();
                if visible_text(quote).trim_end_matches(ends).trim() == claim {
                    return Some((quote.to_owned(), claim.to_owned()));
                }
            }
        }
        None
    })
}

pub(crate) fn require_local_evidence(page: &mut DocumentPage, entity: &[String], locality: &str) {
    let Some(target) = Locality::parse(locality) else {
        preserve_unverified(page, DocumentReason::LocalityUnconfirmed);
        return;
    };
    let mut observed = Vec::<Locality>::new();
    let content = page.content.as_deref().map(visible_text);
    let excerpts: Vec<String> = page
        .evidence
        .iter()
        .map(|e| visible_text(&e.excerpt))
        .collect();
    for text in content
        .iter()
        .chain(page.metadata.title.iter())
        .map(String::as_str)
        .chain(excerpts.iter().map(String::as_str))
        .chain(
            page.local_blocks
                .iter()
                .flat_map(|b| b.paragraphs.iter().map(String::as_str)),
        )
    {
        for (claim, _) in assertions(text, entity, &target) {
            if !observed.contains(&claim) {
                observed.push(claim);
            }
        }
    }
    for heading in page
        .local_blocks
        .iter()
        .filter_map(|block| block.heading.as_deref())
    {
        if let Some(claim) = heading_locality(heading, entity, &target)
            && !observed.contains(&claim)
        {
            observed.push(claim);
        }
    }
    for quote in page.evidence.iter().filter(|quote| quote.contact_block) {
        if let Some(claim) = quote
            .excerpt
            .lines()
            .last()
            .and_then(|line| line.split_once(char::is_whitespace))
            .and_then(|(_, town)| Locality::parse(town.trim()))
            && !observed.contains(&claim)
        {
            observed.push(claim);
        }
    }
    let conflict = observed.iter().enumerate().any(|(i, claim)| {
        target.compare(claim) == LocalityMatch::Conflict
            || observed[..i]
                .iter()
                .any(|other| other.conflicts_with(claim))
    });
    if conflict {
        preserve_unverified(page, DocumentReason::LocalityConflict);
        return;
    }
    if observed.iter().enumerate().any(|(i, claim)| {
        observed[..i]
            .iter()
            .any(|other| other.ambiguous_with(claim))
    }) {
        preserve_unverified(page, DocumentReason::LocalityUnconfirmed);
        return;
    }
    let attribute = |visible: &str| -> Option<String> {
        // Table rows are unverified observations, never evidence.
        if visible.trim_start().starts_with('|') {
            return None;
        }
        let direct = assertions(visible, entity, &target)
            .find(|(claim, _)| target.compare(claim) == LocalityMatch::Match)
            .filter(|(claim, _)| !scope_switch(visible, entity, claim, true))
            .map(|(_, anchor)| anchor.to_owned());
        let contextual = || {
            let mut found = None;
            for block in &page.local_blocks {
                let mut heading = block.heading.as_deref().and_then(|heading| {
                    let place = heading_locality(heading, entity, &target)?;
                    (target.compare(&place) == LocalityMatch::Match).then_some((heading, place))
                });
                for para in &block.paragraphs {
                    let scope = heading.as_ref().map_or(&target, |(_, place)| place);
                    // Eligibility belongs to this paragraph. Only evidence
                    // of a different scope invalidates the section heading.
                    let subject = para_subject(para, entity, scope);
                    let switched = scope_switch(para, entity, scope, subject);
                    if switched {
                        heading = None;
                    }
                    if !matching_passage(visible, para) {
                        continue;
                    }
                    // A second occurrence outside the confirmed scope makes a
                    // flattened excerpt ambiguous; don't pick the favorable one.
                    let anchor = (!switched)
                        .then(|| {
                            assertions(para, entity, &target)
                                .find(|(claim, _)| target.compare(claim) == LocalityMatch::Match)
                                .map(|(_, anchor)| anchor)
                                .or_else(|| {
                                    heading.as_ref().filter(|_| subject).map(|(text, _)| *text)
                                })
                        })
                        .flatten()?;
                    if found.is_some_and(|previous| previous != anchor) {
                        return None;
                    }
                    found = Some(anchor);
                }
            }
            found.map(str::to_owned)
        };
        direct.or_else(contextual)
    };
    let mut evidence = Vec::new();
    let mut unverified = Vec::new();
    for (mut quote, visible) in std::mem::take(&mut page.evidence).into_iter().zip(excerpts) {
        if quote.contact_block && !entity.is_empty() {
            evidence.push(quote);
            continue;
        }
        if let Some(anchor) = attribute(&visible) {
            quote.scope_anchor = Some(anchor);
            evidence.push(quote);
            continue;
        }
        if quote.facet == "locality"
            && let Some((excerpt, anchor)) = page
                .content
                .as_deref()
                .and_then(|content| location_sentence(content, entity, &target))
        {
            quote.excerpt = excerpt;
            quote.heading = None;
            quote.scope_anchor = Some(anchor);
            evidence.push(quote);
        } else {
            unverified.push(UnverifiedDocumentExcerpt {
                excerpt: quote,
                reason: DocumentReason::LocalityUnconfirmed,
            });
        }
    }
    page.unverified_excerpts.extend(unverified);
    page.evidence = evidence;
    if page.evidence.is_empty() {
        page.structured_data.clear();
        page.reason = Some(DocumentReason::LocalityUnconfirmed);
    }
}

// Require a temporal construction and validate complete calendar dates.
// A standalone four-digit quantity may count seats or objects.
pub(crate) fn event_year<'a>(phrase: &[&'a str]) -> Option<&'a str> {
    let (year, calendar) = match *phrase {
        ["in" | "en", year] => (year, None),
        ["on", day, month, year] if day.parse::<u32>().is_ok() => (year, Some((day, month))),
        ["on", month, day, year] => (year, Some((day, month))),
        ["el", day, "de", month, "de", year] => (year, Some((day, month))),
        _ => return None,
    };
    let y: i32 = year.parse().ok()?;
    if year.len() != 4 || !(1000..=2099).contains(&y) {
        return None;
    }
    if let Some((day, month)) = calendar {
        let m = [
            ["january", "enero"],
            ["february", "febrero"],
            ["march", "marzo"],
            ["april", "abril"],
            ["may", "mayo"],
            ["june", "junio"],
            ["july", "julio"],
            ["august", "agosto"],
            ["september", "septiembre"],
            ["october", "octubre"],
            ["november", "noviembre"],
            ["december", "diciembre"],
        ]
        .iter()
        .position(|names| names.contains(&month))?;
        chrono::NaiveDate::from_ymd_opt(y, m as u32 + 1, day.parse().ok()?)?;
    }
    Some(year)
}

// Run only after verification. Retain one descriptive or historical lead with its own
// named subject, never a date inferred from adjacent text or a page title.
pub(crate) fn retain_subject_lead(page: &mut DocumentPage, query: &str, budget: usize) {
    use pirgano_core::tokens::{estimate_tokens, truncate_to_tokens};
    // Search tokenization drops negations and particles. Keep those here.
    let words = |s: &str| {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| w.chars().map(fold_letter).collect::<String>())
            .collect::<Vec<_>>()
    };
    fn subject(words: &[String]) -> &[String] {
        match words {
            [article, rest @ ..]
                if matches!(article.as_str(), "the" | "el" | "la" | "los" | "las") =>
            {
                rest
            }
            _ => words,
        }
    }
    let tokens = words(query);
    let name = subject(&tokens);
    if name.is_empty() || page.reason != Some(DocumentReason::LocalityUnconfirmed) {
        return;
    }
    let Some(url) = page.final_url.clone() else {
        return;
    };
    let year = |s: &str| s.len() == 4 && s.parse::<u16>().is_ok_and(|y| (1000..=2099).contains(&y));
    let event = |s: &str| {
        matches!(
            s,
            "opened"
                | "established"
                | "founded"
                | "built"
                | "constructed"
                | "inaugurated"
                | "fundado"
                | "fundada"
                | "inaugurado"
                | "inaugurada"
                | "construido"
                | "construida"
                | "abrio"
                | "inauguro"
                | "fundo"
        )
    };
    let sentences = page
        .local_blocks
        .iter()
        .flat_map(|b| &b.paragraphs)
        .chain(page.content.iter())
        .flat_map(|p| p.split_inclusive(['.', '!', '?', ';', '\n']))
        .take(1024)
        .map(str::trim)
        .filter(|s| s.len() <= 360 && !s.contains(['|', '[', ']', '?']));
    let paragraph = sentences
        .clone()
        .find(|s| {
            let sentence = words(s);
            if sentence.iter().any(|w| {
                matches!(
                    w.as_str(),
                    "not" | "no" | "never" | "nunca" | "neither" | "ni"
                )
            }) {
                return false;
            }
            let (prefix, body) = match sentence.as_slice() {
                [prep, date, rest @ ..] if matches!(prep.as_str(), "in" | "en") && year(date) => {
                    (true, rest)
                }
                rest => (false, rest),
            };
            let Some(tail) = subject(body).strip_prefix(name) else {
                return false;
            };
            // Keep the predicate attached to its subject. Allow short
            // adverbial modifiers, never arbitrary intervening nouns.
            let modifier = |word: &str| word.ends_with("ly") || word.ends_with("mente");
            let mut predicate = tail.iter().map(String::as_str).peekable();
            predicate.next_if(|w| modifier(w));
            predicate.next_if(|w| matches!(*w, "was" | "fue" | "se"));
            predicate.next_if(|w| modifier(w));
            if !predicate.next().is_some_and(event) {
                return false;
            }
            predicate.next_if(|w| modifier(w));
            if prefix {
                return predicate.next().is_none();
            }
            // A bare number can count seats or objects. Require a temporal
            // preposition and a closed date phrase, including for ranges
            // that could otherwise be truncated to their first number.
            let rest: Vec<_> = predicate.collect();
            let Some((adjunct, date)) = (0..rest.len().min(6))
                .find_map(|i| event_year(&rest[i..]).map(|year| (&rest[..i], year)))
            else {
                return false;
            };
            // A short prepositional complement can separate the event
            // from its date. Reject another predicate or numeric phrase.
            let attached = adjunct.is_empty()
                || matches!(adjunct,
                ["by" | "to" | "por" | "al" | "para", _, ..] if adjunct.len() <= 5
                    && adjunct.iter().all(|w| w.chars().all(char::is_alphabetic)
                        && !event(w) && !matches!(*w, "and" | "y" | "was" | "fue" | "se")));
            attached
                && s.trim_end_matches(['.', '!', ';'])
                    .trim_end()
                    .ends_with(date)
        })
        .map(|s| (None, s.to_owned()));
    let row = || {
        page.captioned_rows
            .iter()
            .find_map(|(caption, label, value)| {
                if subject(&words(caption)) != name || !year(value.trim()) {
                    return None;
                }
                let key = label
                    .trim_end_matches(':')
                    .trim()
                    .chars()
                    .map(fold_letter)
                    .collect::<String>();
                (event(&key)
                    || matches!(
                        key.as_str(),
                        "date opened"
                            | "opening year"
                            | "fundacion"
                            | "inauguracion"
                            | "apertura"
                            | "ano de apertura"
                    ))
                .then(|| (Some(caption.clone()), format!("{label}\n{value}")))
            })
    };
    // A definition must name its own subject. Never inherit a heading
    // from an adjacent block or the query's municipality.
    let (facet, heading, excerpt) = if let Some((heading, excerpt)) = paragraph.or_else(row) {
        ("history", heading, excerpt)
    } else {
        let mut sentences = sentences;
        let Some(definition) = sentences.find(|s| {
            let tokens = words(s);
            matches!(subject(&tokens).strip_prefix(name),
                Some([verb, article, _, ..]) if matches!(verb.as_str(), "is" | "es")
                && matches!(article.as_str(), "a" | "an" | "un" | "una"))
        }) else {
            return;
        };
        ("identity", None, definition.to_owned())
    };
    let mut left = budget;
    for prior in &page.unverified_excerpts {
        if matching_passage(&excerpt, &prior.excerpt.excerpt) {
            return;
        }
        left = left.saturating_sub(estimate_tokens(&prior.excerpt.excerpt));
    }
    let cost = estimate_tokens(&excerpt);
    if left < cost + 24 {
        return;
    }
    if let Some(content) = page.content.as_mut()
        && estimate_tokens(content) > left - cost
    {
        *content = truncate_to_tokens(content, left - cost);
        page.truncated = true;
    }
    page.unverified_excerpts.push(UnverifiedDocumentExcerpt {
        excerpt: pirgano_core::DocumentEvidence {
            facet: facet.into(),
            url,
            excerpt,
            heading,
            contact_block: false,
            scope_anchor: None,
            page: None,
        },
        reason: DocumentReason::LocalityUnconfirmed,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use pirgano_core::{DocumentEvidence, DocumentLocalBlock};

    fn page(excerpt: &str, heading: Option<&str>, contact_block: bool) -> DocumentPage {
        let mut page = DocumentPage::empty("https://museum.example/");
        page.metadata.title = Some("Example Museum".into());
        page.evidence.push(DocumentEvidence {
            facet: "locality".into(),
            url: page.original_url.clone(),
            excerpt: excerpt.into(),
            heading: heading.map(str::to_owned),
            contact_block,
            scope_anchor: None,
            page: None,
        });
        page
    }

    #[test]
    fn audience_and_flattened_heading_do_not_create_local_evidence() {
        for (text, heading) in [
            (
                "Quienes nos siguen desde Madrid pueden leer la nota completa en nuestra revista digital.",
                "Programa en Ecuador",
            ),
            (
                "The Example Museum invites visitors from Madrid to join a talk.",
                "Example Museum in Madrid",
            ),
            (
                "The Example Museum collection opens at nine.",
                "Example Museum in Madrid",
            ),
        ] {
            let mut item = page(text, Some(heading), false);
            require_local_evidence(&mut item, &tokenize("Example Museum"), "Madrid");
            assert_eq!(item.reason, Some(DocumentReason::LocalityUnconfirmed));
            assert!(item.evidence.is_empty());
            assert_eq!(item.unverified_excerpts[0].excerpt.excerpt, text);
        }
    }

    #[test]
    fn bounded_context_attributes_facts_but_not_sibling_branches_or_audiences() {
        for (text, should_verify) in [
            ("The museum is not in Madrid. It is open daily.", false),
            ("The museum isn't in Madrid anymore.", false),
            (
                "The museum is open at 12:45 and does not charge admission.",
                true,
            ),
            ("The museum is open at 12 Market Lane, Madrid, Spain.", true),
            ("The museum is open at 12 Market Lane, Lisbon.", false),
            ("The museum is open at 12 Market Lane.", false),
            (
                "The museum is open after relocating to Madrid, Spain.",
                true,
            ),
            ("The museum is open after relocating to Lisbon.", false),
            (
                "The museum is open after moving its books to the second floor.",
                true,
            ),
            (
                "The museum is open after moving its offices to a room in Lisbon.",
                false,
            ),
            (
                "The museum is open in winter and offers tours in French.",
                true,
            ),
            (
                "The museum is open in winter and is not located in Madrid, Spain.",
                false,
            ),
            (
                "Example Museum abre en otoño y ofrece visitas en inglés.",
                true,
            ),
            ("Example Museum abre tras trasladarse a Lisboa.", false),
            (
                "Example Museum abre sin reserva en 8 Calle Mayor, Madrid, España.",
                true,
            ),
            ("Example Museum abre en 8 Calle Mayor, Lisboa.", false),
            (
                "Example Museum abre tras el traslado de los libros a otra sala.",
                true,
            ),
            ("Example Museum, Quito, is open daily.", false),
            ("Example Museum, Madrid, Spain, is open daily.", true),
            (
                "Example Museum, formerly based in Quito, opens daily.",
                false,
            ),
            (
                "Example Museum, located in Madrid, Spain, is open daily.",
                true,
            ),
            (
                "The museum is open every day in Quito and offers free admission.",
                false,
            ),
            (
                "Example Museum is now located in Quito and is open daily.",
                false,
            ),
            ("The museum is open daily. It has moved to Quito.", false),
            ("The museum is open daily. It is now in Quito.", false),
            ("El museo no está en Madrid y abre a diario.", false),
            ("Example Museum, en Quito, abre los domingos.", false),
            ("The museum opens at noon and closes in the evening.", true),
            (
                "The Example Museum is open Monday to Saturday from nine in the morning.",
                true,
            ),
            (
                "The museum was founded on a collection of books and manuscripts.",
                true,
            ),
            (
                "The museum is located in Quito and contains an archive.",
                false,
            ),
            ("The museum in Madrid, Colombia is open this week.", false),
            (
                "The Example Museum is open daily. The Quito Museum opens at noon.",
                false,
            ),
            ("The Example Museum Annex is open this week.", false),
            (
                "The Example Museum branch in Quito holds exhibitions for the community.",
                false,
            ),
            (
                "The museum in Quito holds exhibitions for the community.",
                false,
            ),
            (
                "The Example Museum invites readers from Madrid to join us.",
                false,
            ),
        ] {
            let mut item = page(text, None, false);
            item.local_blocks.push(DocumentLocalBlock {
                heading: Some("Example Museum in Madrid, Spain".into()),
                paragraphs: vec![text.into()],
            });
            require_local_evidence(&mut item, &tokenize("Example Museum"), "Madrid");
            assert_eq!(item.evidence.len(), usize::from(should_verify), "{text}");
            assert_eq!(item.unverified_excerpts.len(), usize::from(!should_verify));
        }
    }

    #[test]
    fn intermediate_text_is_neither_a_quote_subject_nor_necessarily_a_new_venue() {
        let quote = "The library is open every day and holds an archive of rare books.";
        for (middle, same_section) in [
            ("Honorary president: Dr Jane Smith.", true),
            (
                "For private groups at other times, please get in touch.",
                true,
            ),
            ("Información de contacto para grupos y visitas.", true),
            ("Now based in Durham.", false),
            (
                "All public services now operate exclusively from Glasgow.",
                false,
            ),
            (
                "All visitor services have permanently switched to Perth.",
                false,
            ),
            ("Current address: High Street, Glasgow.", false),
            (
                "Our only public building can now be found in Glasgow.",
                false,
            ),
            ("Dirección actual: Calle Real, Burgos.", false),
            ("Los servicios se prestan desde Valencia.", false),
            ("La entrada principal se encuentra en Salamanca.", false),
            ("Current address: Market Lane, York.", true),
            ("All services operate from York.", true),
            ("The city museum is open every morning.", false),
            ("The library has moved its offices to Durham.", false),
            ("La biblioteca abre tras llevar su sede a Valencia.", false),
        ] {
            let mut item = page(quote, None, false);
            item.local_blocks.push(DocumentLocalBlock {
                heading: Some("Example Library in York".into()),
                paragraphs: vec![middle.into(), quote.into()],
            });
            require_local_evidence(&mut item, &tokenize("Example Library"), "York");
            assert_eq!(item.evidence.len(), usize::from(same_section), "{middle}");
        }
        let notice = "For private groups at other times, please get in touch.";
        let mut item = page(notice, None, false);
        item.local_blocks.push(DocumentLocalBlock {
            heading: Some("Example Library in York".into()),
            paragraphs: vec![notice.into()],
        });
        require_local_evidence(&mut item, &tokenize("Example Library"), "York");
        assert!(item.evidence.is_empty());
    }

    #[test]
    fn destination_and_complete_time_phrases_bound_the_claim() {
        let town = Locality::parse("York").unwrap();
        for (text, conflict) in [
            (
                "The library is open after establishing its base in York.",
                false,
            ),
            (
                "The library is open after shifting its headquarters to York.",
                false,
            ),
            (
                "The library is open after taking its headquarters to Leeds.",
                true,
            ),
            ("The library is open in winter for local groups.", false),
            ("The library is open in Winter Gardens Leeds.", true),
            ("The library is open at Noon Lane Leeds.", true),
            ("The library is open at 25 Birch Lane York.", false),
            ("The library is open at 25 Birch Lane New York.", true),
            ("The library is open at 25 Unknown York.", true),
            ("La biblioteca abre en 3 Plaza Mayor York.", false),
            ("La biblioteca abre en 3 Plaza Mayor Barcelona.", true),
            ("La biblioteca abre en otoño para grupos.", false),
            ("La biblioteca abre en Otoño 8 Salamanca.", true),
            ("La biblioteca abre tras llevar su sede a Salamanca.", true),
        ] {
            let folded = text.chars().map(fold_letter).collect::<String>();
            assert_eq!(
                incompatible_context(&folded, &Cased::new(text).marked, &town, true),
                conflict,
                "{text}"
            );
        }
    }

    #[test]
    fn a_denial_ends_inheritance_for_following_paragraphs() {
        let quote = "The library is open daily and holds a large collection of books.";
        let mut item = page(quote, None, false);
        item.local_blocks.push(DocumentLocalBlock {
            heading: Some("Example Library in York".into()),
            paragraphs: vec!["The library is no longer in York.".into(), quote.into()],
        });
        require_local_evidence(&mut item, &tokenize("Example Library"), "York");
        assert!(item.evidence.is_empty());
        assert_eq!(item.unverified_excerpts[0].excerpt.excerpt, quote);
    }

    #[test]
    fn compatible_country_is_not_conflict_but_incompatible_and_competing_countries_are() {
        let mut correct = page(
            "The Example Museum is located in Madrid, España.",
            None,
            false,
        );
        require_local_evidence(&mut correct, &tokenize("Example Museum"), "Madrid, Spain");
        assert_eq!(correct.evidence.len(), 1);
        assert!(
            correct.evidence[0]
                .scope_anchor
                .as_ref()
                .unwrap()
                .ends_with("España")
        );
        let mut wrong = page(
            "The Example Museum is located in Madrid, Colombia.",
            None,
            false,
        );
        require_local_evidence(&mut wrong, &tokenize("Example Museum"), "Madrid, Spain");
        assert_eq!(wrong.reason, Some(DocumentReason::LocalityConflict));
        assert!(wrong.evidence.is_empty());
        let mut both = page(
            "The Example Museum is located in Madrid, Colombia.",
            None,
            false,
        );
        both.content = Some("The Example Museum is located in Madrid, Spain.".into());
        require_local_evidence(&mut both, &tokenize("Example Museum"), "Madrid");
        assert_eq!(both.reason, Some(DocumentReason::LocalityConflict));
    }

    #[test]
    fn preserves_contact_and_rejects_competing_municipalities() {
        let mut contact = page("Example Museum\nCalle Mayor 3\n28007 Madrid", None, true);
        require_local_evidence(&mut contact, &tokenize("Example Museum"), "Madrid");
        assert_eq!(contact.evidence.len(), 1);
        let mut item = page("The Example Museum is located in Madrid.", None, false);
        item.content = Some(
            "The Example Museum is located in Quito. The Example Museum is located in Madrid."
                .into(),
        );
        require_local_evidence(&mut item, &tokenize("Example Museum"), "Madrid");
        assert_eq!(item.reason, Some(DocumentReason::LocalityConflict));
        assert!(item.evidence.is_empty());
        assert_eq!(item.unverified_excerpts.len(), 1);
    }

    fn verify(text: &str, entity: &str, town: &str) -> DocumentPage {
        let mut item = page(text, None, false);
        item.content = Some(text.into());
        require_local_evidence(&mut item, &tokenize(entity), town);
        item
    }

    #[test]
    fn visible_text_drops_link_targets_and_footnotes() {
        assert_eq!(
            visible_text(
                "El **Mercado** es una [plaza](https://x.org/wiki/Plaza) situada en [Bilbao](https://es.wikipedia.org/wiki/Bilbao).[\\[3\\]](#cite_note-3)"
            ),
            "El Mercado es una plaza situada en Bilbao."
        );
        assert_eq!(
            visible_text("![logo](https://x.org/a.png)Text [5] and [Oxford]"),
            "Text  and Oxford"
        );
        assert_eq!(visible_text("snake_case stays"), "snake_case stays");
    }

    #[test]
    fn publisher_phrasings_of_the_venue_location_verify() {
        for (text, entity, town) in [
            (
                "El **Mercado de la Ribera** es una [plaza de mercado](https://es.wikipedia.org/wiki/Plaza_de_mercado) situada en [Bilbao](https://es.wikipedia.org/wiki/Bilbao), capital de la provincia de Vizcaya.",
                "Mercado de la Ribera",
                "Bilbao",
            ),
            (
                "The **Art Gallery of Ontario** (**AGO**; French: *Musée des beaux-arts de l'Ontario*) is an art museum in [Toronto](https://en.wikipedia.org/wiki/Toronto), Ontario, Canada.",
                "Art Gallery of Ontario",
                "Toronto",
            ),
            (
                "The **Holburne Museum** (formerly known as the **Holburne of Menstrie Museum**) is located in Sydney Pleasure Gardens, [Bath](https://en.wikipedia.org/wiki/Bath), Somerset, England.",
                "Holburne Museum",
                "Bath",
            ),
            (
                "El Teatro de la Zarzuela es un teatro de Madrid (España), inaugurado en 1856.",
                "Teatro de la Zarzuela",
                "Madrid",
            ),
            (
                "El **Teatro Campoamor** es el [teatro de ópera](https://es.wikipedia.org/wiki/Teatro_de_%C3%B3pera) de [Oviedo](https://es.wikipedia.org/wiki/Oviedo), fundado en 1892.",
                "Teatro Campoamor",
                "Oviedo",
            ),
            (
                "Kew Gardens is a botanic garden in southwest London founded in 1759.",
                "Kew Gardens",
                "London",
            ),
            (
                "The Fitzwilliam Museum is the art and antiquities museum of the University of Cambridge. It is located on Trumpington Street opposite Fitzwilliam Street in central Cambridge.",
                "Fitzwilliam Museum",
                "Cambridge",
            ),
        ] {
            let item = verify(text, entity, town);
            assert_eq!(item.evidence.len(), 1, "{text} {:?}", item.reason);
        }
        for (text, entity, town) in [
            (
                "El Mercado de la Ribera es una plaza de mercado situada en Bilbao, capital de la provincia de Vizcaya, en el norte de España.",
                "Mercado de la Ribera",
                "Bilbao",
            ),
            (
                "The Fitzwilliam Museum is the art museum of the University of Cambridge. It is located on Trumpington Street in central Cambridge. It was founded in 1816 under the will of Richard FitzWilliam (1745 – 1816), and holds one of the best collections in western Europe.",
                "Fitzwilliam Museum",
                "Cambridge",
            ),
            (
                "El Mercado de la Ribera es una plaza de mercado situada en Bilbao, capital de la provincia vasca de Vizcaya, en el",
                "Mercado de la Ribera",
                "Bilbao",
            ),
            (
                "The Royal Albert Hall in London has cancelled a booking for a rally tomorrow.",
                "Royal Albert Hall",
                "London",
            ),
            (
                "The Example Museum is located in York. With half a million objects in its collections, the displays in the museum explore world history.",
                "Example Museum",
                "York",
            ),
            (
                "The Example Museum is located in York. It holds one of the best collections in western Europe.",
                "Example Museum",
                "York",
            ),
        ] {
            assert_eq!(verify(text, entity, town).evidence.len(), 1, "{text}");
        }
        for (text, entity, town) in [
            (
                "The Example Museum is located in York. It moved its archive to the city of Leeds.",
                "Example Museum",
                "York",
            ),
            (
                "The Example Museum is located in York and has a gallery in The Hague.",
                "Example Museum",
                "York",
            ),
            (
                "El Museo Ejemplo se encuentra en Madrid, España, y abre en La Coruña.",
                "Museo Ejemplo",
                "Madrid",
            ),
            (
                "El Museo Ejemplo se encuentra en Madrid y abre en Portugal.",
                "Museo Ejemplo",
                "Madrid, España",
            ),
            (
                "The Example Museum in Madrid, Colombia has cancelled a talk.",
                "Example Museum",
                "Madrid, Spain",
            ),
            (
                "Unlike the Example Museum in London, the new gallery opens daily.",
                "Example Museum",
                "London",
            ),
            (
                "21. Ávila, José M. *El puente de Triana en Sevilla y su tiempo*. ISBN 84-95365-55-3.",
                "Puente de Triana",
                "Sevilla",
            ),
            (
                "The Example Museum in London: a history, 1850-1950.",
                "Example Museum",
                "London",
            ),
            (
                "The Example Museum is located in York and opened a gallery in 1990 Market Street, Leeds.",
                "Example Museum",
                "York",
            ),
        ] {
            assert!(verify(text, entity, town).evidence.is_empty(), "{text}");
        }
        // A street elsewhere on the page is not a competing town.
        let quote = "El Mercado de la Ribera es una plaza de mercado situada en Bilbao.";
        let mut item = page(quote, None, false);
        item.content = Some(format!(
            "{quote}\nEl mercado de la Ribera se sitúa en la calle Ribera, a orillas de la ría."
        ));
        require_local_evidence(&mut item, &tokenize("Mercado de la Ribera"), "Bilbao");
        assert_eq!(item.evidence.len(), 1);
    }

    #[test]
    fn negative_controls_stay_unverified() {
        for (text, entity, town) in [
            // An old seat in another town is a competing claim.
            (
                "The Example Museum is located in Quito. The Example Museum was located in Madrid until 1990.",
                "Example Museum",
                "Madrid",
            ),
            // A branch in another city: the subject is not the venue.
            (
                "The Example Museum branch is a museum in Madrid, Spain.",
                "Example Museum",
                "Madrid",
            ),
            // A nearby hostel named after the venue.
            (
                "Hostel Catedral is a hostel in Burgos, Spain.",
                "Catedral de Burgos",
                "Burgos",
            ),
            // The pronoun continues another subject.
            (
                "The Example Museum owns a painting of the Quito Cathedral and the Madrid Palace. It is located in Madrid.",
                "Example Museum",
                "Madrid",
            ),
            (
                "Visitors love the Example Museum. It is located in Madrid.",
                "Example Museum",
                "Madrid",
            ),
            // An address row without the town.
            (
                "| Dirección | Calle Pelayo, 33003 |",
                "Teatro Campoamor",
                "Oviedo",
            ),
            // A homonym elsewhere, and a classification that names no town.
            (
                "El Teatro Cervantes es un teatro de Buenos Aires.",
                "Teatro Cervantes",
                "Málaga",
            ),
            (
                "The Fitzwilliam Museum is the art museum of the University of Cambridge.",
                "Fitzwilliam Museum",
                "Cambridge",
            ),
            // A capitalised direction is part of another town's name.
            (
                "The Example Museum is located in North Berwick, Scotland.",
                "Example Museum",
                "Berwick",
            ),
            // Near is not in.
            (
                "The Example Museum is located in Quito. The Example Museum is located on Market Street, Madrid.",
                "Example Museum",
                "Madrid",
            ),
            (
                "The Example Museum is located near Madrid.",
                "Example Museum",
                "Madrid",
            ),
            (
                "The Example Gallery is a gallery for artists from Leeds, Bradford and Hull.",
                "Example Gallery",
                "Bradford",
            ),
            (
                "Greater Manchester is home to the Example Museum. The Example Museum is a museum in Greater Manchester.",
                "Example Museum",
                "Manchester",
            ),
        ] {
            let item = verify(text, entity, town);
            assert!(item.evidence.is_empty(), "{text}");
        }
    }

    // Release builds abort on panic, so odd text must never cause one.
    #[test]
    fn arbitrary_text_does_not_panic() {
        const PIECES: &[&str] = &[
            "The ",
            "Example ",
            "Museum",
            " is ",
            " a ",
            " museum ",
            " in ",
            " the ",
            "city ",
            "of ",
            "York",
            ", ",
            "(",
            ")",
            "[",
            "](",
            "*",
            "_",
            "\\",
            ".",
            "?",
            "¿",
            "É",
            "Ж",
            "ẞ",
            "İ",
            "日本",
            " and ",
            " y ",
            "que ",
            "se encuentra ",
            " en ",
            "la ",
            "ciudad ",
            "de ",
            "situado ",
            "1856 ",
            "moved ",
            "to ",
            "|",
            "\n",
            " ",
            "-",
            "’s ",
        ];
        let entity = tokenize("Example Museum");
        let mut state = 7u32;
        for _ in 0..5_000 {
            let mut text = String::new();
            for _ in 0..(state % 24 + 1) {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                text.push_str(PIECES[(state >> 16) as usize % PIECES.len()]);
            }
            let mut item = page(&text, None, false);
            item.content = Some(text);
            require_local_evidence(&mut item, &entity, "York, UK");
        }
    }

    #[test]
    fn marked_towns_asides_and_regions_verify() {
        for (text, entity, town) in [
            (
                "El Teatro Ejemplo es un teatro de Bilbao, capital de Vizcaya, en el País Vasco (España).",
                "Teatro Ejemplo",
                "Bilbao",
            ),
            (
                "The Example Museum is the principal museum in the city of York in northern England.",
                "Example Museum",
                "York",
            ),
            (
                "El Museo Ejemplo está situado en la plaza de Mina de la ciudad de Cádiz (España).",
                "Museo Ejemplo",
                "Cádiz",
            ),
            (
                "El Museo Ejemplo, perteneciente al Ministerio de Cultura de España, es un museo español situado en la ciudad de Valladolid (Castilla y León).",
                "Museo Ejemplo",
                "Valladolid",
            ),
            (
                "The Example Museum, now known as The Example, is a Grade I-listed building in Preston, Lancashire, England.",
                "Example Museum",
                "Preston",
            ),
            (
                "El Museo Ejemplo es una institución museística pública situada en la ciudad española de Almería, en la comunidad autónoma de Andalucía.",
                "Museo Ejemplo",
                "Almería",
            ),
            (
                "The Example Gallery in Newcastle upon Tyne, England, is located on New Bridge Street West.",
                "Example Gallery",
                "Newcastle upon Tyne",
            ),
            (
                "El Museo Ejemplo es un museo de la ciudad española de Toledo. Tiene su sede en el antiguo Hospital de Santa Cruz.",
                "Museo Ejemplo",
                "Toledo",
            ),
            (
                "The Example Institute is an art gallery and concert hall in Birmingham, England.",
                "Example Institute",
                "Birmingham",
            ),
            (
                "The Example Gallery is an art gallery in the English city of Kingston upon Hull.",
                "Example Gallery",
                "Kingston upon Hull",
            ),
            (
                "El Teatro Ejemplo es un teatro que se encuentra en Pamplona, capital de la Comunidad Foral de Navarra (España), en la avenida Carlos III.",
                "Teatro Ejemplo",
                "Pamplona",
            ),
            (
                "El Museo Ejemplo está situado en la ciudad andaluza de Málaga.",
                "Museo Ejemplo",
                "Málaga",
            ),
            // A building inside the town is not a competing town.
            (
                "El Museo Ejemplo es un museo situado en la ciudad de Córdoba (Andalucía, España). Está situado en el edificio del antiguo Hospital.",
                "Museo Ejemplo",
                "Córdoba",
            ),
        ] {
            assert_eq!(verify(text, entity, town).evidence.len(), 1, "{text}");
        }
    }

    #[test]
    fn a_location_sentence_is_quoted_without_its_neighbours() {
        let cite = |text: &str| {
            let mut item = page(text, None, false);
            item.content = Some(text.into());
            item.evidence[0].facet = "locality".into();
            require_local_evidence(&mut item, &tokenize("Example Museum"), "York");
            item.evidence.pop().map(|e| e.excerpt)
        };
        let quote = "The **Example Museum** (**EM**) is a museum in [York](https://x.example/wiki/York_(city)), England.";
        for tail in [
            "[\\[1\\]](#cite_note-1) It is part of a network of museums in the Northern Heritage Area.",
            " Located on [Long Street](https://x.example/Long_Street) in the Grange Park neighbourhood, it opens daily.",
            "",
        ] {
            let text = format!("| Location | York |\n\n{quote}{tail}");
            assert_eq!(cite(&text).as_deref(), Some(quote), "{tail}");
        }
        for tail in [
            " It moved to Leeds in 2019.",
            " The museum closed in 2019 and its collection is in Leeds.",
            " Its former home was in Leeds.",
            " The Example Museum is located in Leeds.",
        ] {
            assert_eq!(cite(&format!("{quote}{tail}")), None, "{tail}");
        }
        // A whole quote may stand when it carries the notice with it.
        for tail in [
            " It is no longer open.",
            " A relocation to Leeds is planned.",
        ] {
            let whole = format!("{quote}{tail}");
            assert_eq!(cite(&whole), Some(whole.clone()));
        }
        assert_eq!(
            cite("Visitors love the Example Museum in York. It is located in York."),
            None
        );
        assert_eq!(cite("| The Example Museum is a museum in York. |"), None);
    }

    // Sentences that look like a location of the venue but are not. Written
    // against the grammar, not against any place used for measurements.
    #[test]
    fn lookalike_sentences_never_verify() {
        let accepted: Vec<_> = [
            // The town shares its name with a province or a state.
            ("El Museo Ejemplo es un museo en Carmona, Sevilla.", "Museo Ejemplo", "Sevilla"),
            ("El Museo Ejemplo se encuentra en Getafe, Madrid.", "Museo Ejemplo", "Madrid"),
            ("El Museo Ejemplo se encuentra en la calle Real, Carmona, Sevilla.", "Museo Ejemplo", "Sevilla"),
            ("El Museo Ejemplo se encuentra en Ronda, Málaga.", "Museo Ejemplo", "Málaga"),
            ("El Museo Ejemplo es un museo en Puente Genil, Córdoba.", "Museo Ejemplo", "Córdoba"),
            ("The Example Museum is a museum in Buffalo, New York.", "Example Museum", "New York"),
            ("The Example Museum is a museum in Orchard Park, New York.", "Example Museum", "New York"),
            ("The Example Museum is a museum in western New York.", "Example Museum", "New York"),
            ("The Example Museum is located on the edge of Carmona, Sevilla.", "Example Museum", "Sevilla"),
            // The same shape with a real district is lost: only a gazetteer
            // could tell it from the province cases above.
            ("The Example Hall is a concert hall in South Kensington, London, England.", "Example Hall", "London"),
            // Negated, conditional or asked, not asserted.
            ("El Museo Ejemplo no se encuentra en Madrid.", "Museo Ejemplo", "Madrid"),
            ("El Museo Ejemplo ya no se encuentra en Madrid.", "Museo Ejemplo", "Madrid"),
            ("El Museo Ejemplo nunca se ubica en Madrid.", "Museo Ejemplo", "Madrid"),
            ("¿El Museo Ejemplo se encuentra en Madrid?", "Museo Ejemplo", "Madrid"),
            ("The Example Museum is located in York?", "Example Museum", "York"),
            ("If the Example Museum is located in York, buses are free.", "Example Museum", "York"),
            ("No Example Museum is located in York.", "Example Museum", "York"),
            ("Another Example Museum is located in York.", "Example Museum", "York"),
            ("Neither the Example Museum is located in York nor open.", "Example Museum", "York"),
            ("Whether the Example Museum is a museum in York is unclear.", "Example Museum", "York"),
            ("Si el Museo Ejemplo se encuentra en Madrid, la entrada es gratuita.", "Museo Ejemplo", "Madrid"),
            // A marked city that the venue only faces, borders or serves.
            ("El Museo Ejemplo se encuentra en un cerro con vistas de la ciudad de Toledo.", "Museo Ejemplo", "Toledo"),
            ("El Museo Ejemplo se encuentra en las afueras de la ciudad de Toledo.", "Museo Ejemplo", "Toledo"),
            ("El Museo Ejemplo está situado en la carretera de la ciudad de Toledo.", "Museo Ejemplo", "Toledo"),
            ("The Example Museum is located on a hill overlooking the city of York.", "Example Museum", "York"),
            ("The Example Museum is a museum in Leeds, near the city of York.", "Example Museum", "York"),
            ("The Example Museum is a museum in the City of York Estate.", "Example Museum", "York"),
            ("The Example Museum is located in the city of York and Leeds.", "Example Museum", "York"),
            ("El Castillo Ejemplo es un castillo situado en la localidad de Baena, provincia de Córdoba.", "Castillo Ejemplo", "Córdoba"),
            ("The Example Museum is a museum in the twin city of York.", "Example Museum", "York"),
            ("The Example Museum is a museum and owns a gallery in Leeds.", "Example Museum", "Leeds"),
            ("The Example Museum is a museum and archive of the tower in London.", "Example Museum", "London"),
            ("El Museo Ejemplo es un museo que expone obras en Madrid.", "Museo Ejemplo", "Madrid"),
            ("El Museo Ejemplo es un museo que se encuentra en Getafe, Madrid.", "Museo Ejemplo", "Madrid"),
            ("El Museo Ejemplo está situado en la localidad madrileña de Getafe.", "Museo Ejemplo", "Madrid"),
            ("El Museo Ejemplo es un museo en Madrid. El Museo Ejemplo está situado en la ciudad de Toledo.", "Museo Ejemplo", "Madrid"),
            ("The Example Museum is a museum in York. The Example Museum is located in the English city of Leeds.", "Example Museum", "York"),
            // Another subject next to the venue.
            ("Near the Example Museum, a hotel, is located in York.", "Example Museum", "York"),
            ("Behind the Example Museum, the Tate, is a museum in York.", "Example Museum", "York"),
            ("The Example Museum, York, is a museum in Leeds.", "Example Museum", "York"),
            ("The Example Museum, Leeds, is a museum in York.", "Example Museum", "York"),
            ("The Example Museum, a branch in Leeds, is a museum in York.", "Example Museum", "York"),
            ("El Museo Ejemplo se encuentra en Madrid, en Colombia.", "Museo Ejemplo", "Madrid, España"),
            ("The Example Museum is a museum in York with an annex, in Leeds.", "Example Museum", "York"),
            // Several sites, companies and longer names.
            ("The Example Gallery is a gallery in London, Paris and New York.", "Example Gallery", "London"),
            ("The Example Theatre is a theatre company in London.", "Example Theatre", "London"),
            ("El Museo Ejemplo es el museo de Madrid en Bogotá.", "Museo Ejemplo", "Madrid"),
            ("The Example Museum is based in Leeds but its galleries are in York.", "Example Museum", "Leeds"),
            ("The Example Museum is a former museum in York that moved to Leeds.", "Example Museum", "York"),
            ("The Example Museum is located in a hall in the style of those in London.", "Example Museum", "London"),
            ("The Example Museum is a museum in the London Borough of Bromley.", "Example Museum", "London"),
            ("The Example Museum is the most visited museum in Madrid after the Prado.", "Example Museum", "Madrid"),
            // A road or a distance is not a position.
            ("El Museo Ejemplo se encuentra en la carretera a Madrid.", "Museo Ejemplo", "Madrid"),
            ("El Museo Ejemplo se encuentra a 30 minutos de Madrid.", "Museo Ejemplo", "Madrid"),
            ("The Example Museum is located in Kent, south of London.", "Example Museum", "London"),
            ("The Example Museum is located an hour from York.", "Example Museum", "York"),
            // The town belongs to the subject matter or to another object.
            ("The Example Museum is a museum about mining in Leeds.", "Example Museum", "Leeds"),
            ("The Example Museum is a museum exploring slavery in Bristol.", "Example Museum", "Bristol"),
            ("The Example Museum is a museum of immigration in Leeds.", "Example Museum", "Leeds"),
            ("The Example Museum is a gallery showing artists in Leeds.", "Example Museum", "Leeds"),
            ("El Puente Ejemplo es una réplica del puente de Londres.", "Puente Ejemplo", "Londres"),
            ("The Example Hall is a model of the hall in London.", "Example Hall", "London"),
            ("The Example Museum is a hotel opposite the museum in Leeds.", "Example Museum", "Leeds"),
            ("The Example Museum is a fictional museum in London.", "Example Museum", "London"),
            ("The Example Museum is a virtual museum in London.", "Example Museum", "London"),
            ("El Museo Ejemplo es un museo itinerante en Madrid.", "Museo Ejemplo", "Madrid"),
            // An aside that ends the claim must not be dropped.
            ("The Example Museum (relocated to Leeds in 2019) is a museum in York.", "Example Museum", "York"),
            ("The Example Museum is a museum in York (closed in 2019 and moved to Leeds).", "Example Museum", "York"),
            ("The Example Museum is located in York and Leeds.", "Example Museum", "York"),
            // The pronoun may stand for the last object, not the venue.
            ("The Example Museum is owned by the trust that bought Harewood House. It is located in Leeds.", "Example Museum", "Leeds"),
            ("The Example Museum is closed today. It is located in Leeds.", "Example Museum", "York"),
            // Not a claim about this venue.
            ("The Example Museum Shop is located in Leeds.", "Example Museum", "Leeds"),
            ("Friends of the Example Museum in Leeds has 200 members.", "Example Museum", "Leeds"),
            ("The Example Museum is no longer located in Leeds.", "Example Museum", "Leeds"),
            ("The Example Museum is not a museum in Leeds.", "Example Museum", "Leeds"),
            ("The Example Museum is located in North Berwick, on the north coast.", "Example Museum", "Berwick"),
        ]
        .into_iter()
        .filter(|(text, entity, town)| !verify(text, entity, town).evidence.is_empty())
        .map(|(text, _, _)| text)
        .collect();
        assert!(accepted.is_empty(), "{accepted:#?}");
        // The datum belongs to a second site: only the claim may be quoted.
        for (text, entity, town, quote) in [
            (
                "The Example Museum is located in York. Opening hours in its Leeds branch are 9 to 5.",
                "Example Museum",
                "York",
                "The Example Museum is located in York.",
            ),
            (
                "The Example Museum is located in York. Collections are kept in the Leeds depot.",
                "Example Museum",
                "York",
                "The Example Museum is located in York.",
            ),
            (
                "El Museo Ejemplo se encuentra en Madrid. El archivo está en la sede de Toledo.",
                "Museo Ejemplo",
                "Madrid",
                "El Museo Ejemplo se encuentra en Madrid.",
            ),
        ] {
            let mut item = verify(text, entity, town);
            assert_eq!(item.evidence.len(), 1);
            assert_eq!(item.evidence[0].excerpt, quote);
            // Any other facet keeps the whole passage, so it stays unverified.
            item = page(text, None, false);
            item.content = Some(text.into());
            item.evidence[0].facet = "hours".into();
            require_local_evidence(&mut item, &tokenize(entity), town);
            assert!(item.evidence.is_empty(), "{text}");
        }
    }
}
