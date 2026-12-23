//! Bind quotes to the requested venue and municipality, keeping unproved
//! passages separate. Flattened headings and bare place mentions are not proof.
use crate::lexical::tokenize;
use pirgano_core::document_geography::{Locality, LocalityMatch, normalize};
use pirgano_core::{DocumentPage, DocumentReason, UnverifiedDocumentExcerpt, tokens::fold_letter};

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

/// Nouns that name a kind of venue, not one venue.
pub(crate) fn generic_venue(word: &str) -> bool {
    venue_kind(word)
        || matches!(
            word,
            "castle"
                | "castillo"
                | "chateau"
                | "cathedral"
                | "catedral"
                | "cathedrale"
                | "palace"
                | "palacio"
                | "palais"
                | "market"
                | "mercado"
                | "bridge"
                | "puente"
                | "church"
                | "iglesia"
                | "eglise"
                | "plaza"
                | "park"
                | "parque"
        )
}

// The town may be followed only by names of wider areas. A lower-case or
// numbered tail ("Kenton, which is false", "Arles, fermé depuis 2010") can
// take the claim back, and so can struck or quoted text.
fn plain_claim(clause: &str) -> bool {
    !clause.contains(['~', '«', '»', '"', '“', '”'])
        && clause.split(',').skip(1).all(|part| {
            part.split_whitespace().all(|word| {
                matches!(
                    word,
                    "of" | "de" | "del" | "la" | "las" | "los" | "du" | "provincia" | "province"
                ) || word.starts_with(char::is_uppercase)
                    && word
                        .chars()
                        .all(|c| c.is_alphabetic() || matches!(c, '-' | '\'' | '’'))
            })
        })
}

fn placement(clause: &str, entity: &[String]) -> Option<Locality> {
    if entity.is_empty() {
        return None;
    }
    let folded: String = clause.chars().map(fold_letter).collect();
    // A physical-location predicate attached to the venue as subject, not a
    // travel direction, an event's location or an audience's residence.
    for predicate in [
        " is located in ",
        " is situated in ",
        " is based in ",
        " se encuentra en ",
        " esta situado en ",
        " esta situada en ",
        " est situe a ",
        " est situee a ",
        " fica em ",
        " esta localizado em ",
        " esta localizada em ",
    ] {
        if let Some((subject, tail)) = folded.split_once(predicate)
            && named_subject(subject, entity)
        {
            return Locality::parse(tail);
        }
    }
    None
}

fn assertions<'a>(
    text: &'a str,
    entity: &'a [String],
) -> impl Iterator<Item = (Locality, &'a str)> + 'a {
    text.split(['\n', '.', ';', '!', '?'])
        .take(1024)
        .map(str::trim)
        .filter_map(move |clause| placement(clause, entity).map(|locality| (locality, clause)))
}

fn heading_locality(heading: &str, entity: &[String]) -> Option<Locality> {
    if entity.is_empty() {
        return None;
    }
    if let Some((locality, _)) = assertions(heading, entity).next() {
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
    let folded: String = paragraph.chars().map(fold_letter).collect();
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
        if ![" in ", " en ", " em "]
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
            if !Locality::parse(place)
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
        && !assertions(&format!("{name}{predicate}"), &words)
            .any(|(place, _)| target.compare(&place) != LocalityMatch::Match)
}

// A bare street number is not a time. Require a clock, a meridiem or a
// bounded hour followed by the end of the phrase.
fn temporal(connector: &str, phrase: &str) -> bool {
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
        // Folding makes "mudó" and the adjective "mudo" the same word.
        if MOVEMENT.contains(&word) && (word != "mudo" || previous == "se") {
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
fn incompatible_context(clause: &str, target: &Locality, check_phrases: bool) -> bool {
    if clause
        .split(" and ")
        .flat_map(|part| part.split(" y "))
        .any(|part| venue_move(part, target) || conflicting_notice(part, target))
    {
        return true;
    }
    let folded = format!(
        " {} ",
        clause.split_whitespace().collect::<Vec<_>>().join(" ")
    );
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
            let after = folded[index + connector.len()..].trim();
            let end = [
                " and ", " is ", " was ", " opens ", " holds ", " y ", " esta ", " abre ",
                " from ", " to ", " for ", " para ",
            ]
            .iter()
            .filter_map(|separator| after.find(separator))
            .min()
            .unwrap_or(after.len());
            let place = after[..end].trim_end_matches([',', ' ']);
            if non_geographic_usage(before, connector, place) {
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
        || text.split(['\n', '.', ';', '!', '?']).any(|clause| {
            let folded: String = clause.trim().chars().map(fold_letter).collect();
            // A new venue subject (also in a later sentence) may not borrow the anchor.
            let predicate = subject_end(&folded);
            incompatible_context(&folded, target, attributed || predicate.is_some())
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

pub(crate) fn require_local_evidence(page: &mut DocumentPage, entity: &[String], locality: &str) {
    let Some(target) = Locality::parse(locality) else {
        preserve_unverified(page, DocumentReason::LocalityUnconfirmed);
        return;
    };
    let mut observed = Vec::<Locality>::new();
    for text in page
        .content
        .iter()
        .chain(page.metadata.title.iter())
        .map(String::as_str)
        .chain(page.evidence.iter().map(|e| e.excerpt.as_str()))
        .chain(
            page.local_blocks
                .iter()
                .flat_map(|b| b.paragraphs.iter().map(String::as_str)),
        )
    {
        for (claim, _) in assertions(text, entity) {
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
        if let Some(claim) = heading_locality(heading, entity)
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
    // "In 2015 it moved to Dover" may stand far from the quote, which would not
    // carry it. Whether the venue is what moved is for the reader to decide.
    let moved = page
        .local_blocks
        .iter()
        .flat_map(|block| &block.paragraphs)
        .chain(&page.content)
        .flat_map(|text| text.split(['\n', '.', ';', '!', '?']))
        .any(|sentence| {
            let folded: String = sentence.chars().map(fold_letter).collect();
            venue_move(&folded, &target)
        });
    if moved {
        preserve_unverified(page, DocumentReason::LocalityUnconfirmed);
        return;
    }
    let mut evidence = Vec::new();
    for mut quote in std::mem::take(&mut page.evidence) {
        if quote.contact_block && !entity.is_empty() {
            evidence.push(quote);
            continue;
        }
        let direct = assertions(&quote.excerpt, entity)
            .find(|(claim, _)| target.compare(claim) == LocalityMatch::Match)
            .filter(|(_, anchor)| plain_claim(anchor))
            .filter(|(claim, _)| !scope_switch(&quote.excerpt, entity, claim, true))
            .map(|(_, anchor)| anchor.to_owned());
        let contextual = || {
            let mut found = None;
            for block in &page.local_blocks {
                let mut heading = block.heading.as_deref().and_then(|heading| {
                    let place = heading_locality(heading, entity)?;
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
                    if !matching_passage(&quote.excerpt, para) {
                        continue;
                    }
                    // A second occurrence outside the confirmed scope makes a
                    // flattened excerpt ambiguous; don't pick the favorable one.
                    let anchor = (!switched)
                        .then(|| {
                            assertions(para, entity)
                                .find(|(claim, _)| target.compare(claim) == LocalityMatch::Match)
                                .map(|(_, anchor)| anchor)
                                .filter(|anchor| plain_claim(anchor))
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
        if let Some(anchor) = direct.or_else(contextual) {
            quote.scope_anchor = Some(anchor);
            evidence.push(quote);
        } else {
            page.unverified_excerpts.push(UnverifiedDocumentExcerpt {
                excerpt: quote,
                reason: DocumentReason::LocalityUnconfirmed,
            });
        }
    }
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
                incompatible_context(&folded, &town, true),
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
    fn a_move_elsewhere_in_the_page_keeps_the_quote_unverified() {
        for (other, verified) in [
            ("In 2015 it moved to Dover.", false),
            ("En 2015 se trasladó a Elche.", false),
            ("Se mudó a Elche.", false),
            ("The library moved to York in 1901.", false),
            ("The collection moved to a new shelf.", true),
            ("Tras el traslado de la colección al primer piso.", true),
            ("Expone un avión derribado y cine mudo.", true),
            ("The café is closed for renovation.", true),
            ("Le jardin est fermé au public.", true),
        ] {
            let claim = "The Example Library is located in York.";
            let mut item = page(claim, None, false);
            item.content = Some(format!("{claim}\n{other}"));
            require_local_evidence(&mut item, &tokenize("Example Library"), "York");
            assert_eq!(!item.evidence.is_empty(), verified, "{other}");
            assert_eq!(item.unverified_excerpts.is_empty(), verified, "{other}");
        }
    }

    #[test]
    fn only_wider_areas_may_follow_the_town() {
        for (tail, plain) in [
            ("Alcoy, provincia de Alicante", true),
            ("Kenton, United Kingdom", true),
            ("Arles, province de Provence", true),
            ("Kenton, which is false", false),
            ("Arles, fermé depuis 2010", false),
            ("Alcoy, según una leyenda", false),
            ("~~Kenton~~", false),
        ] {
            assert_eq!(plain_claim(tail), plain, "{tail}");
        }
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
}
