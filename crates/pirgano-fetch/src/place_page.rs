//! Judge a page that claims to be about a place: does it name this place, is the site its own, and
//! which part of the text is worth handing on.

use crate::extract::states_a_time;
use crate::fetcher::{is_garbage_or_blocked_subpage, site_key};
use crate::place_text::{distinctive, fold, is_cjk, kind_words, kinds};
use pirgano_core::{FetchedPage, GeoNear};
use regex::Regex;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::ops::Range;
use std::sync::LazyLock;
use url::Url;

/// What is known about the place, in every language the open registries offer.
#[derive(Debug, Default, Clone)]
pub struct PlaceNames {
    /// Folded names, longest first. Names made only of generic words are dropped.
    names: Vec<String>,
    /// The words that tell each name apart, for the names with two or more.
    words: Vec<BTreeSet<String>>,
    towns: Vec<String>,
    /// The towns that no name of the place holds: a page that names one of these says where it is.
    telling_towns: Vec<String>,
    postcodes: Vec<String>,
    /// The last digits of its telephone numbers, which every way of writing them shares.
    phones: Vec<String>,
    at: Option<GeoNear>,
    operators: Vec<String>,
    kinds: BTreeSet<&'static str>,
    /// The kinds the caller asked for.
    asked: BTreeSet<&'static str>,
    /// Folded towns and postal codes at the point, by the map.
    around: Vec<String>,
    codes: Vec<PostalCode>,
    /// No registry knows the place.
    alone: bool,
}

fn add(list: &mut Vec<String>, name: String, shortest: usize) {
    let long = if is_cjk(&name) { 2 } else { shortest };
    if name.chars().count() >= long && !list.contains(&name) {
        list.push(name);
    }
}

/// The first known name inside already folded text, as whole words.
fn find<'a>(names: &'a [String], folded: &str) -> Option<&'a str> {
    let padded = format!(" {folded} ");
    names
        .iter()
        .find(|n| padded.contains(&format!(" {n} ")) || is_cjk(n) && folded.contains(*n))
        .map(String::as_str)
}

/// Digits of a telephone number that tell it from others.
const PHONE: usize = 8;

fn digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// Points this close are the same place, give or take a coarse one.
const SAME_SPOT_KM: f64 = 5.0;

/// Every pair of coordinates of a text, in either order.
fn points(text: &str) -> impl Iterator<Item = (f64, f64)> {
    static POINT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(-?\d{1,3}\.\d{3,})(?:%2C|!4d|!3d|[^\d-]{1,20})(-?\d{1,3}\.\d{3,})").unwrap()
    });
    let pairs = POINT.captures_iter(text);
    pairs.filter_map(|c| Some((c[1].parse().ok()?, c[2].parse().ok()?)))
}

/// The first pair of coordinates of a text that falls by the place, whichever comes first.
fn point_near(text: &str, at: &GeoNear) -> Option<String> {
    let near = |a: f64, b: f64| a.abs() <= 90.0 && at.distance_km(a, b) <= at.radius_km;
    points(text)
        .find(|(a, b)| near(*a, *b) || near(*b, *a))
        .map(|(a, b)| format!("{a}, {b}"))
}

/// Without a registry that knows the place, a page has to point to the very spot.
const THIS_SPOT_KM: f64 = 1.0;
/// Words of an address between its postal code and its town.
const ADDRESS_WORDS: usize = 5;
/// Postal codes of other areas in a page about one place: more are a list of places.
const OTHER_CODES: usize = 5;

/// A word of a page, folded, and what is written before it.
struct Word<'a> {
    text: String,
    raw: &'a str,
    gap: &'a str,
}

/// The words of a text. Japanese and Chinese write the town right after the code.
fn address_words(text: &str) -> Vec<Word<'_>> {
    let inside = |c: char| c.is_alphanumeric() || matches!(c, 'ー' | '\u{300}'..='\u{36f}');
    let mut out = Vec::new();
    let (mut end, mut from) = (0, None);
    for (at, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match from {
            None if inside(c) => from = Some(at),
            Some(start) if !inside(c) => {
                let raw = &text[start..at];
                let digits = raw.len() - raw.trim_start_matches(|c: char| c.is_ascii_digit()).len();
                let cjk = digits > 0 && is_cjk(&raw[digits..]);
                let (first, rest) = raw.split_at(if cjk { digits } else { raw.len() });
                let gap = &text[end..start];
                for (gap, raw) in [(gap, first), ("", rest)] {
                    let text = if raw.is_empty() {
                        String::new()
                    } else {
                        fold(raw)
                    };
                    if !text.is_empty() {
                        out.push(Word { text, raw, gap });
                    }
                }
                (end, from) = (at, None);
            }
            _ => {}
        }
    }
    out
}

/// The form of a postal code: its letters and digits, without telling them apart from others.
fn shape(code: &str) -> String {
    let form = |c: char| if c.is_ascii_digit() { '0' } else { 'a' };
    code.chars().map(form).collect()
}

/// A postal code by the map, however it writes it: `779 00`, `77900` and `CZ-779 00` are one.
#[derive(Debug, Clone, PartialEq)]
struct PostalCode {
    /// Folded and without spaces.
    whole: String,
    /// Where the map parts it in two. The first part is its area: two churches of one saint in
    /// the same city share the first digits.
    parted: Option<usize>,
}

impl PostalCode {
    fn new(code: &str) -> Option<Self> {
        let code = fold(code);
        let mut parts: Vec<&str> = code.split(' ').collect();
        let country = |p: &str| p.len() <= 2 && p.bytes().all(|b| b.is_ascii_alphabetic());
        let number = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
        if parts.len() > 1 && country(parts[0]) && number(&parts[1..].concat()) {
            parts.remove(0);
        }
        let whole = parts.concat();
        let has_digits = whole.chars().any(|c| c.is_ascii_digit());
        (has_digits && whole.is_ascii() && whole.len() >= 3).then(|| Self {
            parted: (parts.len() == 2).then_some(parts[0].len()),
            whole,
        })
    }

    /// Whether another one, parted in the page at that letter, is this one or of its area.
    fn covers(&self, code: &str, parted: Option<usize>) -> bool {
        let area = self.parted.filter(|_| parted == self.parted);
        code == self.whole || area.is_some_and(|at| code[..at] == self.whole[..at])
    }

    /// Whether a page may write it in two parts at that letter. Only a hyphen tells `87-100` from
    /// 87,100 and `606-8501` from a telephone.
    fn may_part(&self, at: usize, hyphen: bool) -> bool {
        self.parted == Some(at)
            || match shape(&self.whole).as_str() {
                "00000" => at == 3 || at == 2 && hyphen,
                "0000000" => matches!(at, 3 | 4) && hyphen,
                "00000000" => at == 5 && hyphen,
                "0000aa" => at == 4,
                form => form.contains('a') && form.len() >= 5 && at + 3 == form.len(),
            }
    }
}

/// What a page says that looks like a postal code.
struct SaidCode {
    code: String,
    parted: Option<usize>,
    /// The words it takes.
    words: Range<usize>,
}

impl SaidCode {
    fn written(&self) -> String {
        let (first, rest) = self.code.split_at(self.parted.unwrap_or(0));
        format!("{first} {rest}").trim().to_owned()
    }
}

/// Short numbers are also years, telephone prefixes and amounts.
fn is_short(code: &str) -> bool {
    code.len() <= 4 && code.bytes().all(|b| b.is_ascii_digit())
}

/// Those that are more often a year or a telephone prefix.
fn is_doubtful(code: &str) -> bool {
    is_short(code) && (code.len() < 4 || code.starts_with('0') || code < "2100")
}

/// `NSW` or `CH`: a state or a country beside a code.
fn is_abbreviation(word: &Word<'_>) -> bool {
    (1..=3).contains(&word.raw.len()) && word.raw.bytes().all(|b| b.is_ascii_uppercase())
}

/// Whether what is before the code is the end of an address: the number of a house in its street,
/// or the letters of a country as in `CH-1950`. "July 14, 1950" and "14.7.1950" are dates.
fn follows_a_street(words: &[Word<'_>], at: usize) -> bool {
    const MONTHS: &str = "january february march april may june july august september october \
         november december jan feb mar apr jun jul aug sep sept oct nov dec";
    let Some(before) = at.checked_sub(1).map(|i| &words[i]) else {
        return false;
    };
    let tight = |gap: &str| !gap.contains([' ', '\n', '\u{a0}']) && !gap.is_empty();
    let gap = words[at].gap;
    if is_abbreviation(before) && before.raw.len() < 3 && matches!(gap, "-" | "–") {
        return true;
    }
    let digits = before
        .text
        .trim_end_matches(|c: char| c.is_ascii_lowercase());
    let house = (1..=3).contains(&digits.len())
        && digits.bytes().all(|b| b.is_ascii_digit())
        && before.text.len() <= digits.len() + 1;
    if !house || tight(gap) && !gap.contains(',') || gap.contains(['.', ':', '(', ')', '+']) {
        return false;
    }
    // "12-14" is one house too.
    let mut first = at - 1;
    if first > 0
        && is_number(&words[first - 1].text)
        && matches!(words[first].gap, "-" | "–" | "/" | " - ")
    {
        first -= 1;
    }
    let street = first.checked_sub(1).map(|i| &words[i]);
    street.is_some_and(|street| {
        street.text.chars().count() > 1
            && !is_number(&street.text)
            && !words[first].gap.contains(['\n', '|', ',', '(', ')'])
            && !MONTHS.split(' ').any(|month| month == street.text)
    })
}

fn is_number(word: &str) -> bool {
    word.bytes().all(|b| b.is_ascii_digit())
}

/// Portugal adds three digits to a code of four: `7000-123`.
fn goes_on_after_a_hyphen(words: &[Word<'_>], said: &SaidCode) -> bool {
    let next = words.get(said.words.end);
    said.code.len() == 4 && next.is_some_and(|w| w.gap == "-" && shape(&w.text) == "000")
}

/// Digits right after a number, as in a telephone.
fn goes_on(words: &[Word<'_>], end: usize) -> bool {
    let next = words.get(end);
    next.is_some_and(|w| is_number(&w.text) && !w.gap.contains(['\n', ',', '|', ';']))
}

/// Text without web or mail addresses: the "com" of one is not the town of Com.
fn without_links(text: &str) -> Cow<'_, str> {
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\]\([^)]*\)|\S*(?:://|@)\S*|[a-z0-9-]+(?:\.[a-z0-9-]+)+").unwrap()
    });
    ADDRESS.replace_all(text, " ")
}

fn prose(text: &str) -> String {
    fold(&without_links(text))
}

/// `muenchen` and `München` in the same letters.
fn letters(text: &str) -> String {
    let text = fold(text).replace(' ', "");
    text.replace("ae", "a")
        .replace("oe", "o")
        .replace("ue", "u")
}

fn site_label(url: &Url) -> String {
    let site = site_key(url);
    site.split('.').next().unwrap_or("").to_owned()
}

impl PlaceNames {
    pub fn new<'a>(
        names: impl IntoIterator<Item = &'a str>,
        towns: impl IntoIterator<Item = &'a str>,
        operators: impl IntoIterator<Item = &'a str>,
        kind: Option<&str>,
    ) -> Self {
        let mut out = Self::default();
        let mut said = Vec::new();
        for name in names {
            out.kinds.extend(kinds(name));
            let name = fold(name);
            said.push(name.clone());
            if !distinctive(&name).is_empty() || name.split(' ').count() > 2 {
                add(&mut out.names, name, 4);
            }
        }
        out.names.sort_by_key(|n| std::cmp::Reverse(n.len()));
        let words = out.names.iter().map(|n| distinctive(n));
        out.words = words.filter(|w| w.len() >= 2).collect();
        out.words.sort();
        out.words.dedup();
        for town in towns {
            add(&mut out.towns, fold(town), 3);
        }
        let mut telling = out.towns.clone();
        telling.retain(|town| {
            let town = std::slice::from_ref(town);
            said.iter().all(|name| find(town, name).is_none())
        });
        out.telling_towns = telling;
        for operator in operators.into_iter().map(fold) {
            // A town that owns the place does not run every site that names the town.
            if !out.towns.contains(&operator) {
                add(&mut out.operators, operator, 4);
            }
        }
        out.kinds.extend(kind.map(kinds).unwrap_or_default());
        out.asked = out.kinds.clone();
        out
    }

    /// The towns and postal codes at the point, by the map.
    pub fn around<'a>(
        mut self,
        towns: impl IntoIterator<Item = &'a str>,
        codes: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        for town in towns {
            add(&mut self.around, fold(town), 2);
        }
        for code in codes.into_iter().filter_map(PostalCode::new) {
            if !self.codes.contains(&code) {
                self.codes.push(code);
            }
        }
        self
    }

    /// No registry knows the place: a site has to say its address or point to it.
    pub fn alone(mut self, alone: bool) -> Self {
        self.alone = alone;
        self
    }

    /// The code that starts at a word, in the forms of those around the place.
    fn codes_at(&self, words: &[Word<'_>], at: usize) -> Vec<SaidCode> {
        let mut out: Vec<SaidCode> = Vec::new();
        let one = &words[at].text;
        let mut say = |code: String, parted: Option<usize>, length: usize| {
            if !code.is_ascii() {
                return;
            }
            let form = shape(&code);
            let hyphen = length == 2 && words[at + 1].gap.contains(['-', '‐', '‑', '–']);
            let known = self.codes.iter().any(|known| {
                shape(&known.whole) == form && parted.is_none_or(|at| known.may_part(at, hyphen))
            });
            if known {
                let words = at..at + length;
                out.push(SaidCode {
                    code,
                    parted,
                    words,
                });
            }
        };
        if let Some(next) = words.get(at + 1)
            && next.gap.chars().count() <= 1
            && !next
                .gap
                .contains([',', '.', ';', ':', '\n', '(', ')', '/', '|'])
            && one.len() + next.text.len() <= 8
        {
            say(format!("{one}{}", next.text), Some(one.len()), 2);
        }
        if one.len() <= 8 {
            say(one.clone(), None, 1);
        }
        out
    }

    /// The town that makes an address of a code. A long code needs it near. A short one, or the
    /// Dutch one, whose letters may be a word, needs it right beside; and one that may be a year or
    /// a telephone prefix, also what an address has before it.
    fn town_by<'a>(
        &self,
        words: &[Word<'_>],
        said: &SaidCode,
        towns: &'a [String],
    ) -> Option<&'a str> {
        let (start, mut end) = (said.words.start, said.words.end);
        let letters = said.parted == Some(4) && shape(&said.code) == "0000aa";
        if letters && !is_abbreviation(&words[end - 1]) {
            return None;
        }
        if !is_short(&said.code) && !letters {
            // `585 22 33 44` is a telephone.
            if said.parted.is_some() && shape(&said.code) == "00000" && goes_on(words, end) {
                return None;
            }
            let near =
                &words[start.saturating_sub(ADDRESS_WORDS)..words.len().min(end + ADDRESS_WORDS)];
            let near: Vec<&str> = near.iter().map(|w| w.text.as_str()).collect();
            return find(towns, &near.join(" "));
        }
        let more = goes_on_after_a_hyphen(words, said);
        end += usize::from(more);
        let bracket = |w: Option<&Word<'_>>, mark| w.is_some_and(|w| w.gap.contains(mark));
        if goes_on(words, end)
            || words[start].gap.contains('+')
            || bracket(words.get(start), '(') && bracket(words.get(end), ')')
        {
            return None;
        }
        let together = |range: Range<usize>| {
            let words = words.get(range).filter(|all| !all.is_empty())?;
            let line = words[1..].iter().all(|w| !w.gap.contains('\n'));
            line.then(|| words.iter().map(|w| &*w.text).collect::<Vec<_>>().join(" "))
        };
        let after = towns.iter().find(|town| {
            let length = town.split(' ').count();
            words.get(end).is_some_and(|w| {
                !w.gap.contains('\n')
                    && (together(end..end + length).as_ref() == Some(*town)
                        || is_cjk(town) && w.text.starts_with(town.as_str()))
            })
        });
        let doubtful = is_doubtful(&said.code) && !more;
        if let Some(town) = after
            && (!doubtful || is_cjk(town) || follows_a_street(words, start))
        {
            return Some(town);
        }
        // "Sydney NSW 2000".
        let state =
            start > 0 && is_abbreviation(&words[start - 1]) && words[start - 1].raw.len() > 1;
        let last = start - usize::from(state);
        if letters || words[last..=start].iter().any(|w| w.gap.contains('\n')) || doubtful && !state
        {
            return None;
        }
        let before = towns.iter().find(|town| {
            let from = last.checked_sub(town.split(' ').count());
            from.is_some_and(|from| together(from..last).as_ref() == Some(*town))
        });
        before.map(String::as_str)
    }

    /// An address at the place: a postal code found around it with one of its towns by it. The name of
    /// a town alone may be any word, or a town far away. Nothing in a list of many places.
    fn addressed(&self, text: &str) -> Option<String> {
        if self.codes.is_empty() {
            return None;
        }
        let words = address_words(text);
        let towns: Vec<String> = self.around.iter().chain(&self.towns).cloned().collect();
        let (mut proof, mut others) = (None, BTreeSet::new());
        for at in 0..words.len() {
            for said in self.codes_at(&words, at) {
                let known = |known: &PostalCode| known.covers(&said.code, said.parted);
                if self.codes.iter().any(known) {
                    if proof.is_none()
                        && let Some(town) = self.town_by(&words, &said, &towns)
                    {
                        proof = Some(format!("address: {} {town}", said.written()));
                    }
                    // Its two halves are no other code.
                    break;
                }
                // Neither a year nor a telephone is the code of another town.
                let telephone = said.parted.is_some()
                    && shape(&said.code) == "00000"
                    && (goes_on(&words, said.words.end)
                        || at > 0 && is_number(&words[at - 1].text) && goes_on(&words, at));
                let address = !is_doubtful(&said.code)
                    || follows_a_street(&words, at)
                    || goes_on_after_a_hyphen(&words, &said);
                if !telephone && address {
                    others.insert(said.code);
                }
            }
        }
        proof.filter(|_| others.len() <= OTHER_CODES)
    }

    /// The same in the markup, where the fields say which number is a postal code.
    fn addressed_in_markup(&self, page: &FetchedPage) -> Option<String> {
        fn collect<'a>(value: &'a Value, out: &mut Vec<(String, &'a str)>) {
            match value {
                Value::Array(all) => all.iter().for_each(|v| collect(v, out)),
                Value::Object(all) => {
                    let code = match &all.get("postalCode") {
                        Some(Value::String(code)) => code.clone(),
                        Some(Value::Number(code)) => code.to_string(),
                        _ => String::new(),
                    };
                    let town = all.get("addressLocality").and_then(Value::as_str);
                    out.extend((!code.is_empty()).then(|| (code, town.unwrap_or(""))));
                    all.values().for_each(|v| collect(v, out));
                }
                _ => {}
            }
        }
        let mut said = Vec::new();
        page.structured_data
            .iter()
            .for_each(|object| collect(object, &mut said));
        let towns: Vec<String> = self.around.iter().chain(&self.towns).cloned().collect();
        let (mut proof, mut others) = (None, BTreeSet::new());
        for (code, town) in said {
            let Some(code) = PostalCode::new(&code) else {
                continue;
            };
            let mut known = self.codes.iter();
            if !known.any(|known| known.covers(&code.whole, code.parted)) {
                others.insert(code.whole);
            } else if let Some(town) = find(&towns, &fold(town)) {
                proof.get_or_insert_with(|| format!("address: {} {town}", code.whole));
            }
        }
        proof.filter(|_| others.len() <= OTHER_CODES)
    }

    /// The point of the place, in a page that shows no other.
    fn only_point(&self, texts: &[&str]) -> Option<String> {
        let here = |radius_km| {
            Some(GeoNear {
                radius_km,
                ..self.at?
            })
        };
        let (spot, area) = (here(THIS_SPOT_KM)?, here(SAME_SPOT_KM)?);
        let real =
            |(a, b): &(f64, f64)| a.abs().min(b.abs()) <= 90.0 && a.abs().max(b.abs()) <= 180.0;
        let all = texts.iter().flat_map(|t| points(t));
        let elsewhere = all.filter(real).any(|(a, b)| {
            let near = |a: f64, b: f64| a.abs() <= 90.0 && area.distance_km(a, b) <= SAME_SPOT_KM;
            !near(a, b) && !near(b, a)
        });
        let found = texts.iter().find_map(|t| point_near(t, &spot));
        found.filter(|_| !elsewhere)
    }

    /// It sells rooms, meals or journeys near the place, by its title or its own markup.
    fn is_business_nearby(&self, page: &FetchedPage) -> bool {
        const SELLS: [(&str, &[&str]); 3] = [
            (
                "lodging",
                &[
                    "Hotel",
                    "Hostel",
                    "Motel",
                    "Lodging",
                    "BedAndBreakfast",
                    "Campground",
                ],
            ),
            (
                "food",
                &[
                    "Restaurant",
                    "FoodEstablishment",
                    "CafeOrCoffeeShop",
                    "BarOrPub",
                    "Bakery",
                ],
            ),
            (
                "transport",
                &[
                    "BusStation",
                    "BusStop",
                    "TrainStation",
                    "SubwayStation",
                    "TaxiStand",
                ],
            ),
        ];
        let title = kinds(page.title.as_deref().unwrap_or(""));
        let types = page.structured_data.iter().flat_map(|object| {
            let types = &object["@type"];
            let all = types
                .as_array()
                .map_or(vec![types], |all| all.iter().collect());
            all.into_iter()
                .filter_map(|t| t.as_str().map(str::to_owned))
        });
        let types: Vec<String> = types.collect();
        SELLS.iter().any(|(kind, markup)| {
            !self.asked.contains(kind)
                && (title.contains(kind)
                    || types.iter().any(|t| markup.iter().any(|m| t.contains(m))))
        })
    }

    /// Where the place stands, to recognise the maps and the markup that point to it.
    pub fn at(mut self, point: Option<(f64, f64)>) -> Self {
        self.at = point.map(|(lat, lon)| GeoNear {
            lat,
            lon,
            radius_km: SAME_SPOT_KM,
        });
        self
    }

    /// Its postal codes and telephone numbers, as the registries give them.
    pub fn contacts<'a>(mut self, contacts: impl IntoIterator<Item = &'a str>) -> Self {
        for contact in contacts.into_iter().flat_map(|c| c.split(';')) {
            let number = digits(contact);
            if number.len() > PHONE {
                self.phones.push(number[number.len() - PHONE..].to_owned());
            } else if !number.is_empty() {
                // Four digits may be a year.
                add(&mut self.postcodes, fold(contact), 5);
            }
        }
        self
    }

    /// What in a page ties it to where the place is, and not to a namesake: its town, unless the
    /// name of the place already says it, its postal code, its telephone or its point.
    pub fn located_by(&self, page: &FetchedPage) -> Option<String> {
        let title = page.title.as_deref().unwrap_or("");
        let markup = serde_json::to_string(&page.structured_data).unwrap_or_default();
        let texts = [title, &page.content, &markup];
        let plain = texts.map(without_links);
        let said = plain.each_ref().map(|t| fold(t));
        let address = || {
            let written = plain.iter().find_map(|t| self.addressed(t));
            written.or_else(|| self.addressed_in_markup(page))
        };
        if self.alone {
            let proof = address().or_else(|| Some(format!("point: {}", self.only_point(&texts)?)));
            return proof.filter(|_| !self.is_business_nearby(page));
        }
        let find = |names| said.iter().find_map(|t| find(names, t));
        let phone = || {
            let numbers = texts.map(digits);
            let mut known = self.phones.iter();
            known.find(|phone| numbers.iter().any(|n| n.contains(*phone)))
        };
        let point = || texts.iter().find_map(|t| point_near(t, self.at.as_ref()?));
        find(&self.telling_towns)
            .map(|town| format!("town: {town}"))
            .or_else(|| Some(format!("postcode: {}", find(&self.postcodes)?)))
            .or_else(|| Some(format!("phone: {}", phone()?)))
            .or_else(address)
            .or_else(|| Some(format!("point: {}", point()?)))
    }

    pub fn named_in(&self, text: &str) -> bool {
        find(&self.names, &fold(text)).is_some()
    }

    /// A title or a link may drop the articles or change the order.
    fn in_title(&self, title: &str) -> Option<String> {
        self.said_in(title, |a, b| a == b)
    }

    /// The same, with one letter of difference in the long words: "Rivadulla" and "Ribadulla".
    fn nearly_in_title(&self, title: &str) -> Option<String> {
        self.said_in(title, |a, b| a == b || nearly(a, b))
    }

    fn said_in(&self, title: &str, same: impl Fn(&str, &str) -> bool) -> Option<String> {
        let title = fold(title);
        if let Some(name) = find(&self.names, &title) {
            return Some(name.to_owned());
        }
        let said: BTreeSet<&str> = title.split(' ').collect();
        let mut own = self.words.iter().filter(|own| {
            own.iter()
                .all(|w| said.contains(w.as_str()) || said.iter().any(|s| same(w, s)))
        });
        own.next()
            .map(|own| own.iter().cloned().collect::<Vec<_>>().join(" "))
    }

    /// The link leads to a page about this place, by its text or its address.
    pub fn named_by_link(&self, url: &Url, text: &str) -> bool {
        self.in_title(text).is_some() || self.named_by_path(url)
    }

    pub fn named_by_path(&self, url: &Url) -> bool {
        let path = percent_encoding::percent_decode_str(url.path()).decode_utf8_lossy();
        self.in_title(&path).is_some()
    }

    /// The link or its address is called like the place, give or take a word: a page about it and
    /// not about something that happens there.
    pub fn titled_by_link(&self, url: &Url, text: &str) -> bool {
        let known: BTreeSet<&str> = self
            .names
            .iter()
            .chain(&self.towns)
            .flat_map(|n| n.split(' '))
            .collect();
        let short = |text: &str| {
            let more = distinctive(text);
            more.iter().filter(|w| !known.contains(w.as_str())).count() < 2
        };
        let path = percent_encoding::percent_decode_str(url.path()).decode_utf8_lossy();
        let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
        [text, last]
            .iter()
            .any(|t| self.in_title(t).is_some() && short(t))
    }

    /// The site is called like the place and nothing else, with a word of its own and one that is
    /// not just the town: `chateau-montaigne` is "Château de Montaigne", `rutas-gorbea` is not
    /// "Gorbea" and `brecon` is not "Brecon Cathedral".
    pub fn has_site(&self, url: &Url) -> bool {
        let towns = self.towns.iter().chain(&self.around);
        let towns: BTreeSet<&str> = towns.flat_map(|t| t.split(' ')).collect();
        let joining: BTreeSet<&str> = kind_words(&BTreeSet::new()).collect();
        let kinds: BTreeSet<&str> = kind_words(&self.kinds).collect();
        let mut words: Vec<&str> = kinds.iter().copied().collect();
        words.extend(self.names.iter().flat_map(|n| n.split(' ')));
        words.extend(&towns);
        words.retain(|w| w.is_ascii() && w.len() > 1);
        words.sort_by_key(|w| (std::cmp::Reverse(w.len()), *w));
        words.dedup();
        let mut rest = letters(&site_label(url));
        let (mut own, mut more) = (false, false);
        for word in words {
            let spelled = letters(word);
            if rest.contains(&spelled) {
                rest = rest.replace(&spelled, " ");
                own |= word.len() > 3 && !distinctive(word).is_empty();
                let town = towns.contains(word) && !kinds.contains(word);
                more |= !town && !joining.contains(word);
            }
        }
        own && more && rest.trim().is_empty()
    }

    /// Nobody owns a lake or a mountain, and whoever sells rooms there takes its name.
    pub fn is_open_land(&self) -> bool {
        let named: BTreeSet<&str> = self.names.iter().flat_map(|n| kinds(n)).collect();
        if named.is_empty() {
            self.kinds.contains("land")
        } else {
            named.contains("land")
        }
    }

    /// Who runs the place, when the site is theirs.
    fn operator_of(&self, page: &Page<'_>) -> Option<&str> {
        let title = fold(page.title);
        let site = site_label(page.url);
        self.operators.iter().map(String::as_str).find(|name| {
            let initials: String = distinct_initials(name);
            // One word in a title may be the city that owns the place.
            name.contains(' ') && find(&[(*name).to_owned()], &title).is_some()
                || letters(name) == letters(&site)
                || initials.len() > 2 && initials == site
        })
    }
}

/// Long words that differ in one letter: another, one more or one less.
fn nearly(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
    if short.len() < 8 || long.len() > short.len() + 1 {
        return false;
    }
    let same = short.iter().zip(&long).take_while(|(x, y)| x == y).count();
    long[(same + 1).min(long.len())..]
        == short[(same + short.len() + 1 - long.len()).min(short.len())..]
}

/// `nts` for "National Trust for Scotland".
fn distinct_initials(name: &str) -> String {
    let long = name.split(' ').filter(|w| w.len() > 3);
    long.filter_map(|w| w.chars().next()).collect()
}

pub struct Page<'a> {
    pub url: &'a Url,
    pub title: &'a str,
    pub text: &'a str,
}

static FOR_SALE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bfor sale\b|buy this domain|domain (has )?expired|parked (free|domain)|en venta|in vendita|à vendre|zum verkauf|zu verkaufen|account suspended",
    )
    .unwrap()
});
static NOT_FOUND: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(404|not found|no encontrada|não encontrada|non trovata|introuvable|nicht gefunden)\b")
        .unwrap()
});

/// Someone is selling the address: the notice names the domain or is all there is.
fn is_for_sale(page: &Page<'_>) -> bool {
    let site = site_key(page.url);
    let head: String = page.text.chars().take(1_500).collect();
    let short = page.text.chars().count() < 1_500;
    [page.title, &head]
        .iter()
        .any(|t| FOR_SALE.is_match(t) && (short || t.to_lowercase().contains(&site)))
}

/// Why a page read without errors is no page of a site: it is for sale, missing, empty or a wall.
pub fn unusable(page: &FetchedPage, at: &Url) -> Option<&'static str> {
    let read = Page {
        url: at,
        title: page.title.as_deref().unwrap_or(""),
        text: &page.content,
    };
    let length = read.text.trim().chars().count();
    if is_for_sale(&read) {
        Some("domain_for_sale")
    } else if NOT_FOUND.is_match(read.title) {
        Some("page_not_found")
    } else if fold(read.title).contains("captcha")
        || length >= 80 && is_garbage_or_blocked_subpage(page)
        // Whoever greets a visitor with their address is a guard, not a place.
        || length < 2_500 && (shows_an_ip(read.text) || shows_an_ip(read.title))
    {
        Some("blocked")
    } else if length < 100 {
        Some("js_or_empty")
    } else {
        None
    }
}

/// The public IP addresses of a text, which in a page read by us are most likely ours. A number
/// with four small parts, such as `3.2.1.4`, is a section.
fn public_ips(text: &str) -> Vec<Range<usize>> {
    static ADDRESS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[0-9A-Fa-f]*[:.][0-9A-Fa-f:.]*[0-9A-Fa-f]").unwrap());
    let public = |part: &str| {
        if part.matches('.').count() == 3 {
            part.parse::<Ipv4Addr>().is_ok_and(|ip| {
                !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.octets()[0] == 0)
                    && ip.octets().iter().any(|part| *part >= 20)
            })
        } else {
            part.matches(':').count() > 1
                && part
                    .parse::<Ipv6Addr>()
                    .is_ok_and(|ip| ip.segments()[0] & 0xe000 == 0x2000)
        }
    };
    let found = ADDRESS.find_iter(text);
    found
        .filter(|m| public(m.as_str()))
        .map(|m| m.range())
        .collect()
}

fn shows_an_ip(text: &str) -> bool {
    !public_ips(text).is_empty()
}

/// An address made for one visit, which nobody else can open: `asked` led to it with a session,
/// our own address or a long code.
pub fn is_session(at: &Url, asked: &Url) -> bool {
    static SESSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)[;?&/](jsessionid|phpsessid|aspsessionid\w*|session_?id|sid|cftoken|zenid|oscsid)=|/\(S\(\w+\)\)/").unwrap()
    });
    let path =
        percent_encoding::percent_decode_str(&at[url::Position::BeforePath..]).decode_utf8_lossy();
    let code = |part: &str| {
        part.len() >= 16
            && part.bytes().all(|b| b.is_ascii_hexdigit())
            && part.bytes().any(|b| b.is_ascii_digit())
            && !asked.as_str().contains(part)
    };
    SESSION.is_match(&path)
        || shows_an_ip(&path)
        || path.split(|c: char| !c.is_alphanumeric()).any(code)
}

/// The page tells something that happened or will, by its own markup or by the date in its
/// address. It says little about the place on any other day.
pub fn is_news_or_event(page: &FetchedPage, at: &Url) -> bool {
    static DATED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"/(19|20)\d\d/(0?[1-9]|1[0-2])(/|$)").unwrap());
    let title = fold(page.title.as_deref().unwrap_or(""));
    let is = |object: &Value| {
        let types = &object["@type"];
        let types = types
            .as_array()
            .map_or(vec![types], |all| all.iter().collect());
        let mut types = types.iter().filter_map(|t| t.as_str());
        types.any(|t| {
            let name = fold(object["name"].as_str().unwrap_or(""));
            matches!(t, "NewsArticle" | "BlogPosting")
                || t.ends_with("Event") && !name.is_empty() && title.contains(&name)
        })
    };
    !is_home(at) && (DATED.is_match(at.path()) || page.structured_data.iter().any(is))
}

/// Why the page is taken for one about this place, or the cause of the refusal in one word.
/// `registry`: the address comes from the open-data record of this very place. Any other origin,
/// such as an unverified catalogue, needs more evidence. `located`: what [`PlaceNames::located_by`]
/// found in it.
pub fn confirm(
    page: &Page<'_>,
    place: &PlaceNames,
    registry: bool,
    located: Option<&str>,
) -> Result<Vec<String>, &'static str> {
    let text = fold(page.text);
    let in_title = place.nearly_in_title(page.title);
    let in_text = find(&place.names, &text);
    let here = located.is_some()
        || find(&place.towns, &prose(page.title)).is_some()
        || find(&place.towns, &prose(page.text)).is_some();
    let own_site = place.has_site(page.url);
    let accepted = if registry {
        in_title.is_some() && (here || in_text.is_some())
            || in_text.is_some() && (here || own_site)
            || own_site && here
    } else {
        in_title.is_some() && here || own_site && (in_title.is_some() || in_text.is_some())
    };
    if !accepted {
        return Err(if in_title.is_some() || in_text.is_some() {
            "place_not_confirmed"
        } else {
            "does_not_name_the_place"
        });
    }
    let host = own_site.then(|| page.url.host_str().unwrap_or(""));
    let proof = [
        ("title", in_title.as_deref()),
        ("text", in_text),
        ("host", host),
    ];
    let said = proof
        .iter()
        .filter_map(|(k, v)| Some(format!("{k}: {}", (*v)?)));
    Ok(said.chain(located.map(str::to_owned)).collect())
}

/// What makes a site, already proposed by an open registry, the official one. Naming the place is
/// not enough, nor is a domain called like it: guides, neighbours, fans and sellers do both.
pub fn official_proof(page: &Page<'_>, place: &PlaceNames) -> Option<String> {
    let host = page.url.host_str().unwrap_or("");
    if let Some(operator) = place.operator_of(page) {
        return Some(format!("run by {operator}"));
    }
    // Domains that a State keeps for its own bodies.
    let body = |l: &str| matches!(l, "gov" | "gob" | "gouv" | "gub" | "govt" | "museum");
    let public = host.split('.').skip(1).any(body);
    public.then(|| format!("public body: {host}"))
}

/// The first page of a site, in whatever language: `/`, `/pt/`, `/en/index.html`.
pub fn is_home(url: &Url) -> bool {
    let mut parts = url.path().split('/').filter(|p| !p.is_empty()).peekable();
    let code = |p: &str| {
        let mut both = p.split(['-', '_']);
        p.len() <= 5 && both.all(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()))
    };
    parts.next_if(|p| code(p));
    let rest: Vec<&str> = parts.collect();
    let first = |p: &&str| {
        let stem = p.split('.').next().unwrap_or("").to_ascii_lowercase();
        "index home start default inicio inici main"
            .split(' ')
            .any(|known| known == stem)
    };
    url.query().is_none() && rest.iter().all(first)
}

/// Stands for whatever was left out, so that every run between two marks is a literal copy.
pub const CUT: &str = "[…]";

static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!?\[((?:[^\[\]]|!\[[^\]]*\]\([^)]*\))*)\]\([^)]*\)").unwrap());

/// A paragraph, list or table that only holds links or images, with no figure among them.
fn is_menu(block: &str) -> bool {
    if block.starts_with('#') || !block.contains("](") {
        return false;
    }
    let figures = LINK
        .captures_iter(block)
        .any(|c| c[1].chars().any(|c| c.is_ascii_digit()));
    !figures
        && !LINK
            .replace_all(block, "")
            .chars()
            .any(char::is_alphanumeric)
}

/// Blocks in a row that another page also has, before they are taken for its header or footer.
const REPEATED: usize = 3;

/// The text without menus and without the header and footer that `seen` holds from another page of
/// the site. It stays whole up to `limit` characters, or up to `most` when there are times past
/// that limit. Otherwise it is cut at the limit.
pub fn worth_reading(
    content: &str,
    seen: &mut HashSet<String>,
    limit: usize,
    most: usize,
) -> (String, bool) {
    // Each block takes the blank ones after it, so that what stays is an exact copy.
    let (mut starts, mut at) = (Vec::new(), 0);
    for part in content.split("\n\n") {
        if !part.trim().is_empty() {
            starts.push(at);
        }
        at += part.len() + 2;
    }
    starts.push(content.len());
    let whole: Vec<&str> = starts.windows(2).map(|w| &content[w[0]..w[1]]).collect();
    let blocks: Vec<&str> = whole.iter().map(|b| b.trim()).collect();
    let mut keep: Vec<bool> = blocks.iter().map(|b| !is_menu(b)).collect();
    let mut run = Vec::new();
    for (i, block) in blocks.iter().enumerate() {
        if keep[i] && seen.contains(*block) {
            run.push(i);
        }
        // One repeated line, such as "Adult", may head different prices.
        if keep[i] && !seen.contains(*block) || i + 1 == blocks.len() {
            if run.len() >= REPEATED {
                run.iter().for_each(|i| keep[*i] = false);
            }
            run.clear();
        }
    }
    seen.extend(blocks.iter().map(|b| (*b).to_owned()));

    let mark = format!("{CUT}\n\n");
    let mut out = String::new();
    for (block, keep) in whole.into_iter().zip(keep) {
        if keep {
            out += block;
        } else if !out.ends_with(&mark) {
            out += &mark;
        }
    }
    out.truncate(out.trim_end().len());
    for ip in public_ips(&out).into_iter().rev() {
        out.replace_range(ip, CUT);
    }
    let Some((end, _)) = out.char_indices().nth(limit) else {
        return (out, false);
    };
    if states_a_time(&out[end..]) && out.chars().count() <= most {
        return (out, false);
    }
    // At the end of a line, or of a word if the line is very long.
    let line = out[..end].rfind('\n').filter(|at| *at > end / 2);
    let end = line.or_else(|| out[..end].rfind(' ')).unwrap_or(end);
    out.truncate(end);
    out.truncate(out.trim_end().len());
    out += "\n\n";
    out += CUT;
    (out, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn place() -> PlaceNames {
        PlaceNames::new(
            ["Monserrate Palace", "Palácio de Monserrate"],
            ["Sintra"],
            ["Parques de Sintra", "National Trust for Scotland"],
            Some("attraction.historic_site"),
        )
    }

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn a_site_is_the_place_when_its_name_says_nothing_else() {
        for (name, town, host, own) in [
            (
                "Château de Montaigne",
                "Château Montaigne",
                "chateau-montaigne.com",
                true,
            ),
            ("Residenz München", "München", "residenz-muenchen.de", true),
            ("Brecon Cathedral", "Brecon", "breconcathedral.org.uk", true),
            ("Brecon Cathedral", "Brecon", "brecon.co.uk", false),
            ("Gorbea", "", "rutasgorbea.com", false),
            ("Rowan Castle", "", "hotelrowancastle.com", false),
        ] {
            let place = PlaceNames::new([name], [town], [], None);
            let site = url(&format!("https://www.{host}/"));
            assert_eq!(place.has_site(&site), own, "{host}");
        }
    }

    #[test]
    fn a_link_to_the_place_is_not_one_to_an_event_there() {
        for (path, text, own) in [
            ("/en/monserrate-palace/", "Read more", true),
            ("/en/7", "Visit Monserrate Palace", true),
            (
                "/en/christmas-eve-in-monserrate-palace",
                "Christmas Eve in Monserrate Palace",
                false,
            ),
            ("/en/monserrate-palace/news", "News", false),
        ] {
            let url = url(&format!("https://a.example{path}"));
            assert_eq!(place().titled_by_link(&url, text), own, "{path}");
        }
    }

    #[test]
    fn official_needs_more_than_the_name() {
        let of = |place: &PlaceNames, address: &str, title: &str| {
            let (url, text) = (&url(address), "");
            official_proof(&Page { url, title, text }, place)
        };
        let proof = |address: &str, title: &str| of(&place(), address, title);
        assert!(proof("https://guide.example/monserrate", "Monserrate Palace").is_none());
        assert!(proof("https://www.parquesdesintra.pt/pt/", "Início").is_some());
        assert!(proof("https://www.nts.org.uk/visit", "Monserrate").is_some());
        assert!(proof("https://muze.gov.tr/x", "Monserrate").is_some());
        let lake = PlaceNames::new(["Lake Savalen"], [], [], Some("nature.water"));
        assert!(of(&lake, "https://savalen.example/", "Savalen").is_none());
        // Its fans may own the domain.
        assert!(proof("https://www.monserratepalace.example/", "Monserrate Palace").is_none());
    }

    fn fetched(title: &str, content: &str) -> FetchedPage {
        let page = json!({
            "url": "", "final_url": "", "domain": "", "status": "ok", "extraction_quality": 1.0,
            "token_count": 0, "cached": false, "latency_ms": 0, "source_trust": "untrusted_web",
            "title": title, "content": content,
        });
        serde_json::from_value(page).unwrap()
    }

    #[test]
    fn pages_that_are_not_about_the_place_say_why() {
        let filler = "Monserrate Palace, in Sintra, has a wide lawn and an old garden. ".repeat(3);
        let lawns = "Lawns and trees. ".repeat(9);
        let name = "Monserrate Palace";
        for (title, text, registry, want) in [
            (name, &filler, false, ""),
            ("Welcome", &lawns, true, "does_not_name_the_place"),
            ("Welcome", &filler, false, "place_not_confirmed"),
        ] {
            let url = &url("https://a.example/");
            let got = confirm(&Page { url, title, text }, &place(), registry, None);
            assert_eq!(got.err().unwrap_or(""), want, "{title}");
        }
        let wall = format!("{lawns} Your IP is 93.184.216.34.");
        for (title, text, want) in [
            (name, &filler, None),
            ("a.example is for sale", &filler, Some("domain_for_sale")),
            ("404", &filler, Some("page_not_found")),
            (name, &String::new(), Some("js_or_empty")),
            ("Radware Captcha Page", &filler, Some("blocked")),
            ("Welcome", &wall, Some("blocked")),
        ] {
            let got = unusable(&fetched(title, text), &url("https://a.example/"));
            assert_eq!(got, want, "{title}");
        }
    }

    #[test]
    fn a_page_is_located_by_what_the_name_does_not_say() {
        let names = ["Montaner Castle", "Château de Montaner"];
        let place = PlaceNames::new(names, ["Montaner", "Com", "Pau"], [], None);
        let place = place.at(Some((43.355, -0.0)));
        let place = place.contacts(["64460", "+33 5 59 81 98 29", "1010"]);
        for (content, proof) in [
            (
                "The castle of Montaner. Montaner is lovely. See www.a.com",
                None,
            ),
            (
                "Write to [us](https://a.example/pau) or visit@pau.example",
                None,
            ),
            ("Half an hour from Pau.", Some("town: pau")),
            (
                "Le bourg, 64460 Montaner, since 1010",
                Some("postcode: 64460"),
            ),
            ("Tel. 05.59.81.98.29", Some("phone: 59819829")),
            ("Open since 1010", None),
            (
                "[Map](https://maps.example/@43.3561,-0.0012,15z)",
                Some("point: 43.3561, -0.0012"),
            ),
            ("[Map](https://maps.example/@38.8791,8.8451,15z)", None),
        ] {
            assert_eq!(place.located_by(&fetched("", content)).as_deref(), proof);
        }
        let mut page = fetched("", "");
        page.structured_data =
            vec![json!({"geo": {"latitude": "43.3561", "longitude": "-0.0012"}})];
        assert!(place.located_by(&page).is_some());
    }

    #[test]
    fn a_place_no_registry_knows_needs_its_address_or_its_point() {
        let place = |codes: &[&'static str], kind| {
            PlaceNames::new(["Rowan Cellar"], ["Over"], [], Some(kind))
                .at(Some((52.62, 10.08)))
                .around(["Stadt", "Celle", "京都市"], codes.iter().copied())
                .alone(true)
        };
        let german = place(&["29221", "29223"], "museum");
        let list = "10115 Berlin, 20095 Hamburg, 80331 Munich, 50667 Cologne, 60311 Frankfurt, \
                    70173 Stuttgart, 29221 Celle";
        for (title, content, located) in [
            // The words of a town in a page of another one.
            ("Rowan Cellar", "The old Stadt. Come over to Celle.", false),
            (
                "Rowan Cellar",
                "Platz 8, 80331 Munich. Over 100 years in this Stadt.",
                false,
            ),
            ("Rowan Cellar", "Markt 14, 29221 Celle", true),
            ("Rowan Cellar", "Markt 14, D-29223 Celle", true),
            // The one across the city.
            ("Rowan Cellar", "Dorfplatz 2, 29229 Celle", false),
            (
                "Rowan Cellar",
                "29221 visitors came last year from everywhere in the world to see it, and Celle too",
                false,
            ),
            ("Rowan Cellar", list, false),
            ("Hotel by Rowan Cellar", "Markt 14, 29221 Celle", false),
            (
                "Rowan Cellar",
                "[Map](https://m.example/@52.6201,10.0801,15z)",
                true,
            ),
            (
                "Rowan Cellar",
                "[Map](https://m.example/@52.6501,10.0801,15z)",
                false,
            ),
            (
                "Rowan Cellar",
                "[A](https://m.example/@52.6201,10.0801) [B](https://m.example/@48.1301,11.5701)",
                false,
            ),
        ] {
            let got = german.located_by(&fetched(title, content));
            assert_eq!(got.is_some(), located, "{title}: {content} {got:?}");
        }
        let hotel = place(&["29221"], "hotel");
        let page = fetched("Hotel Rowan Cellar", "Markt 14, 29221 Celle");
        assert!(hotel.located_by(&page).is_some());
        let mut page = fetched("Rowan Cellar", "Markt 14, 29221 Celle");
        page.structured_data = vec![json!({"@type": "Hotel"})];
        assert!(german.located_by(&page).is_none());
        for (code, content, located) in [
            ("606-8501", "〒606-0862京都市左京区", true),
            ("606-8501", "〒100-0001東京都千代田区", false),
            ("CB24 5NA", "Over, CB24 5PG", true),
            ("CB24 5NA", "It is over. SW1A 1AA", false),
            ("2011", "Over, since 2010", false),
            // A year, unless an address says otherwise.
            ("2011", "2011 Over", false),
            ("2011", "Lake road 3, 2011 Over", true),
            ("2011", "2015 people came to Over", false),
        ] {
            let got = place(&[code], "museum").located_by(&fetched("", content));
            assert_eq!(got.is_some(), located, "{content} {got:?}");
        }
    }

    /// Whether a page with this text is taken for one in the town, whose code is this by the map.
    fn is_there(code: &str, town: &str, content: &str) -> bool {
        PlaceNames::new(["Rowan Cellar"], [], [], Some("museum"))
            .around([town], [code])
            .alone(true)
            .located_by(&fetched("Rowan Cellar", content))
            .is_some()
    }

    #[test]
    fn a_year_or_a_telephone_prefix_is_no_postal_code() {
        for (code, town, content, there) in [
            (
                "1950",
                "Sion",
                "En 1950 la ville de Sion achète la maison",
                false,
            ),
            ("1950", "Sion", "En 1950 Sion achète la maison", false),
            ("1950", "Sion", "Exposition à Sion, 1950", false),
            (
                "1950",
                "Sion",
                "Exhibitions: Bern, 1948. 1950 Sion. 1952 Basel",
                false,
            ),
            ("1950", "Sion", "On July 14, 1950 Sion was", false),
            ("1950", "Sion", "Le 14.7.1950 Sion fête", false),
            ("1950", "Sion", "On July 12-14, 1950 Sion was", false),
            ("1950", "Sion", "Part II - 1950 Sion", false),
            ("1950", "Sion", "Le 14 7 1950 Sion fête", false),
            ("1950", "Sion", "Rue du Lac 14, 1950 Sion", true),
            ("1950", "Sion", "Rue du Lac 14a\n1950 Sion", true),
            ("1950", "Sion", "Rue du Lac 12-14 · 1950 Sion", true),
            ("1950", "Sion", "Rue du Lac, CH-1950 Sion", true),
            ("CH-1950", "Sion", "Rue du Lac 14, 1950 Sion", true),
            ("2000", "Sydney", "The Sydney 2000 games", false),
            ("2000", "Sydney", "In 2000 the city of Sydney", false),
            ("2000", "Sydney", "1 Lake St, Sydney NSW 2000", true),
            ("1621", "Hoorn", "In 1621 de stad Hoorn", false),
            ("1621 DE", "Hoorn", "In 1621 de stad Hoorn", false),
            ("1621 DE", "Hoorn", "Lake 3, 1621 DE Hoorn", true),
            ("1621 DE", "Hoorn", "Lake 3, 1621 AB Hoorn", true),
            ("084", "Cusco", "Telf. 084 Cusco", false),
            ("084", "Cusco", "Cusco (084) 22 33 44", false),
            ("084", "Cusco", "Cusco, tel. 084-223344", false),
            ("0351", "Lakeside", "Lakeside 0351 223344", false),
            ("6011", "Wellington", "5 Lake St, Wellington 6011", true),
            ("8000", "Aarhus", "8000 people came to Aarhus", false),
            ("8000", "Aarhus", "Søvej 3, 8000 Aarhus C", true),
            ("8000", "Aarhus", "(8000 Aarhus)", true),
            ("7000", "Évora", "Largo do Lago, 7000-123 Évora", true),
            ("101", "Reykjavík", "Vatnsgata 3, 101 Reykjavík", true),
            ("101", "Reykjavík", "101 Reykjavík facts", false),
        ] {
            assert_eq!(is_there(code, town, content), there, "{code}: {content}");
        }
    }

    #[test]
    fn a_postal_code_is_the_same_with_a_space_or_without() {
        for (code, content, there) in [
            ("77900", "Jezerní 3, 779 00 Olomouc", true),
            ("779 00", "Jezerní 3, 77900 Olomouc", true),
            ("77900", "Jezerní 3, CZ-779\u{a0}00 Olomouc", true),
            ("77900", "Jezerní 3\n779 00 Olomouc", true),
            ("779 00", "Jezerní 3, 779 11 Olomouc", true),
            ("77900", "Jezerní 3, 779 11 Olomouc", false),
            ("77900", "Tel. 779 00 33 44, Olomouc", false),
            ("77900", "77 900 people came to Olomouc", false),
            ("77900", "779, 00 Olomouc", false),
            ("87100", "Olomouc, 87-100", true),
            ("87100", "87 100 people came to Olomouc", false),
            ("CB245NA", "Lake road, Olomouc CB24 5NA", true),
            ("CB24 5NA", "Lake road, Olomouc CB245NA", true),
            ("6068501", "606-8501 Olomouc", true),
            ("6068501", "Tel. 606 8501 Olomouc", false),
        ] {
            assert_eq!(
                is_there(code, "Olomouc", content),
                there,
                "{code}: {content}"
            );
        }
    }

    #[test]
    fn old_years_are_no_list_of_places_and_addresses_are() {
        let address = "Rua do Lago 3, 7000-123 Évora.";
        let years = "Founded in 1364, burnt in 1481, rebuilt in 1502, 1755 and 1814, a museum in \
                     1836 and in 1915.";
        assert!(is_there("7000", "Évora", &format!("{years} {address}")));
        let list = "Rua Alta 1, 1100 Lisboa. Rua Baixa 2, 1249-068 Lisboa. Rua Clara 3, 1300 Lisboa. \
                    Rua Doce 4, 1400 Lisboa. Rua Estreita 5, 1500 Lisboa. Rua Funda 6, 1600 Lisboa.";
        assert!(!is_there("7000", "Évora", &format!("{list} {address}")));
        // The telephones of a page are no other towns either.
        let phones = "Tel. 585 22 33 44, 604 11 22 33, 733 55 66 77, 585 99 88 77, 222 33 44 55, \
                      777 12 13 14.";
        let own = "Jezerní 3, 779 00 Olomouc";
        assert!(is_there("77900", "Olomouc", &format!("{phones} {own}")));
        let list = "602 00 Brno, 301 00 Plzeň, 110 00 Praha, 460 01 Liberec, 500 02 Hradec, 370 01 \
                    Budějovice.";
        assert!(!is_there("77900", "Olomouc", &format!("{list} {own}")));
    }

    #[test]
    fn the_markup_says_which_number_is_a_postal_code() {
        let place = || {
            PlaceNames::new(["Rowan Cellar"], [], [], Some("museum"))
                .around(["Sion"], ["1950"])
                .alone(true)
        };
        let page = |address: Value| {
            let mut page = fetched("Rowan Cellar", "");
            page.structured_data = vec![json!({"@type": "Museum", "address": address})];
            page
        };
        let sion = json!({"postalCode": "1950", "addressLocality": "Sion"});
        assert!(place().located_by(&page(sion.clone())).is_some());
        let number = json!({"postalCode": 1950, "addressLocality": "Sion"});
        assert!(place().located_by(&page(number)).is_some());
        let bern = json!({"postalCode": "3000", "addressLocality": "Bern"});
        assert!(place().located_by(&page(bern)).is_none());
        let mut all: Vec<Value> = (3000..3006)
            .map(|code| json!({"postalCode": code.to_string(), "addressLocality": "Bern"}))
            .collect();
        all.push(sion);
        assert!(place().located_by(&page(json!(all))).is_none());
    }

    #[test]
    fn long_names_forgive_one_letter() {
        let pazo = PlaceNames::new(["Pazo de Rivadulla"], ["Vedra"], [], None);
        assert!(pazo.nearly_in_title("Pazo Ribadulla").is_some());
        assert!(pazo.nearly_in_title("Pazo Ribadula").is_none());
        assert!(pazo.in_title("Pazo Ribadulla").is_none());
        for (a, b, same) in [
            ("Beaumaris", "Beaumariss", true),
            ("Beaumaris", "eaumaris", true),
            ("Beaumaris", "Beaumraiz", false),
            ("Potenza", "Potenze", false),
        ] {
            assert_eq!(nearly(a, b), same, "{a} {b}");
        }
    }

    #[test]
    fn addresses_for_one_visit_and_ours_are_recognised() {
        let asked = url("https://a.example/museum/0123456789abcdef01");
        for (address, session) in [
            ("https://a.example/museum/0123456789abcdef01", false),
            ("https://a.example/7f7c01e221604f25/", true),
            ("https://a.example/visit;jsessionid=A1B2", true),
            ("https://a.example/visit?lang=en&PHPSESSID=a1", true),
            ("https://a.example/wait?from=93.184.216.34", true),
            ("https://a.example/visit?lang=en", false),
        ] {
            assert_eq!(is_session(&url(address), &asked), session, "{address}");
        }
        for (text, ip) in [
            ("Request from 93.184.216.34.", true),
            ("Address: 2606:2800:220:1::1946", true),
            ("Tel. 02.41.82.25.60, 10:00:00, v10.0.0.1", false),
            ("3.2.1.4 Access. 12.1.1.2. Prices", false),
        ] {
            assert_eq!(shows_an_ip(text), ip, "{text}");
        }
    }

    #[test]
    fn news_and_events_are_told_by_their_markup_or_date() {
        let mut page = fetched("Charity run | Castle", "");
        let about = |p: &FetchedPage, at: &str| is_news_or_event(p, &url(at));
        assert!(!about(&page, "https://a.example/run"));
        assert!(about(&page, "https://a.example/2025/03/run"));
        page.structured_data = vec![json!({"@type": "Event", "name": "Night visit"})];
        assert!(!about(&page, "https://a.example/visit"));
        page.structured_data = vec![json!({"@type": ["SportsEvent"], "name": "Charity run"})];
        assert!(about(&page, "https://a.example/run"));
    }

    #[test]
    fn a_language_is_not_a_section() {
        for (path, home) in [
            ("", true),
            ("pt/", true),
            ("pt-pt/index.php", true),
            ("home", true),
            ("monserrate", false),
            ("pt/parques/", false),
            ("?p=7", false),
        ] {
            let at = url(&format!("https://a.example/{path}"));
            assert_eq!(is_home(&at), home, "{path}");
        }
    }

    #[test]
    fn menus_and_repeated_footers_go_and_tables_stay_whole() {
        let menu = "* [Home](https://a.example/)\n* [Tickets](https://a.example/t)";
        let table = "  | Day | Hours |\n| --- | --- |\n| Monday | 10:00-17:00 |";
        let footer = "Open daily 10:00-17:00.\n\n \n\nCall us.\n\nLakeside road.";
        let first = format!("{menu}\n\nClosed on Mondays.\n\n# Castle\n\nThe keep.\n\n{footer}");
        let mut seen = HashSet::new();
        let (text, cut) = worth_reading(&first, &mut seen, 1_000, 1_000);
        let notice = "Closed on Mondays.\n\n# Castle\n\nThe keep.";
        assert_eq!(text, format!("{CUT}\n\n{notice}\n\n{footer}"));
        assert!(!cut);
        let intro = "# Visit\n\nSeen from 93.184.216.34.\n\nIntro.";
        let second = format!("{intro}\n\n## Opening hours\n\n{table}\n\n{footer}");
        let kept = format!("# Visit\n\nSeen from {CUT}.\n\nIntro.\n\n## Opening hours");
        // Times past the limit keep the page whole if it is not too long.
        let (text, cut) = worth_reading(&second, &mut seen, 60, 1_000);
        assert_eq!(text, format!("{kept}\n\n{table}\n\n{CUT}"));
        assert!(!cut);
        let (text, cut) = worth_reading(&second, &mut HashSet::new(), 95, 100);
        let start = "  | Day | Hours |\n| --- | --- |";
        assert_eq!(text, format!("{kept}\n\n{start}\n\n{CUT}"));
        assert!(cut);
    }
}
