//! Judge a page that claims to be about a place: does it name this place, is the site its own, and
//! which part of the text is worth handing on.

use crate::extract::{schema_hours, states_a_time, visit_topics};
use crate::fetcher::site_key;
use crate::place_text::{distinctive, fold, is_cjk, kind_words, kinds, name_score};
use pirgano_core::GeoNear;
use pirgano_core::tokens::estimate_tokens;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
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
    operators: Vec<String>,
    kinds: BTreeSet<&'static str>,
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
        for name in names {
            out.kinds.extend(kinds(name));
            let name = fold(name);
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
        for operator in operators.into_iter().map(fold) {
            // A town that owns the place does not run every site that names the town.
            if !out.towns.contains(&operator) {
                add(&mut out.operators, operator, 4);
            }
        }
        out.kinds.extend(kind.map(kinds).unwrap_or_default());
        out
    }

    pub fn named_in(&self, text: &str) -> bool {
        find(&self.names, &fold(text)).is_some()
    }

    /// A title or a link may drop the articles or change the order.
    fn in_title(&self, title: &str) -> Option<String> {
        let title = fold(title);
        if let Some(name) = find(&self.names, &title) {
            return Some(name.to_owned());
        }
        let said: BTreeSet<&str> = title.split(' ').collect();
        let own = self.words.iter();
        let mut own = own.filter(|own| own.iter().all(|w| said.contains(w.as_str())));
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

    /// The site is called like the place and nothing else, with a word of its own and one that is
    /// not just the town: `chateau-montaigne` is "Château de Montaigne", `rutas-gorbea` is not
    /// "Gorbea" and `brecon` is not "Brecon Cathedral".
    pub fn has_site(&self, url: &Url) -> bool {
        let towns: BTreeSet<&str> = self.towns.iter().flat_map(|t| t.split(' ')).collect();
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
    fn is_open_land(&self) -> bool {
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

/// Why the page is taken for one about this place, or the cause of the refusal in one word.
/// `registry`: the address comes from the open-data record of this very place. Any other origin,
/// such as an unverified catalogue, needs more evidence.
pub fn confirm(
    page: &Page<'_>,
    place: &PlaceNames,
    registry: bool,
) -> Result<Vec<String>, &'static str> {
    if is_for_sale(page) {
        return Err("domain_for_sale");
    }
    if page.text.trim().chars().count() < 100 {
        return Err("js_or_empty");
    }
    if NOT_FOUND.is_match(page.title) {
        return Err("page_not_found");
    }
    // A hotel or a restaurant that borrows the name.
    let borrowed = |k: &&str| matches!(*k, "lodging" | "food") && !place.kinds.contains(*k);
    if kinds(page.title).iter().any(borrowed) {
        return Err("other_entity");
    }
    let text = fold(page.text);
    let in_title = place.in_title(page.title);
    let in_text = find(&place.names, &text);
    let town = find(&place.towns, &fold(page.title)).or_else(|| find(&place.towns, &text));
    let own_site = place.has_site(page.url);
    let accepted = if registry {
        in_title.is_some() && (town.is_some() || in_text.is_some())
            || in_text.is_some() && (town.is_some() || own_site)
            || own_site && town.is_some()
    } else {
        in_title.is_some() && town.is_some()
            || own_site && (in_title.is_some() || in_text.is_some())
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
        ("town", town),
        ("host", host),
    ];
    let said = proof
        .iter()
        .filter_map(|(k, v)| Some(format!("{k}: {}", (*v)?)));
    Ok(said.collect())
}

/// What makes a site, already proposed by an open registry, the official one. Naming the place is
/// not enough: guides, neighbours and sellers name it too.
pub fn official_proof(page: &Page<'_>, place: &PlaceNames) -> Option<String> {
    let host = page.url.host_str().unwrap_or("");
    if let Some(operator) = place.operator_of(page) {
        return Some(format!("run by {operator}"));
    }
    // Domains that a State keeps for its own bodies.
    let body = |l: &str| matches!(l, "gov" | "gob" | "gouv" | "gub" | "govt" | "museum");
    if host.split('.').skip(1).any(body) {
        return Some(format!("public body: {host}"));
    }
    (place.has_site(page.url) && !place.is_open_land())
        .then(|| format!("named after the place: {host}"))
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

/// Hours of the JSON-LD objects that carry this place's name and, if any, its point.
pub fn structured_hours(data: &[Value], place: &PlaceNames, at: Option<GeoNear>) -> Vec<String> {
    let number = |v: &Value| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
    let mut found: Vec<Vec<String>> = Vec::new();
    for object in data {
        let name = object["name"].as_str().unwrap_or("");
        if !place.names.iter().any(|n| name_score(n, name) > 0) {
            continue;
        }
        let geo = number(&object["geo"]["latitude"]).zip(number(&object["geo"]["longitude"]));
        if let (Some(at), Some((lat, lon))) = (at, geo)
            && at.distance_km(lat, lon) > 1.0
        {
            continue;
        }
        let hours = schema_hours(object);
        if !hours.is_empty() && !found.contains(&hours) {
            found.push(hours);
        }
    }
    // Two different timetables under one name: the page will have to explain them.
    if found.len() == 1 {
        found.remove(0)
    } else {
        Vec::new()
    }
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
/// the site, up to `limit` tokens. Beyond that, the sections with visitor information go first and
/// the rest from the top, always in the page's own order.
pub fn worth_reading(content: &str, seen: &mut HashSet<String>, limit: usize) -> (String, bool) {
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
    // Cookie notices and menus with descriptions come before the main heading. Figures stay,
    // unless they only name what a link leads to.
    let heading = blocks.iter().position(|b| b.starts_with("# "));
    for i in 0..heading.filter(|h| *h < blocks.len() / 2).unwrap_or(0) {
        let own = LINK.replace_all(blocks[i], "");
        keep[i] &= own.chars().any(char::is_numeric) || states_a_time(blocks[i]);
    }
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

    let cost: Vec<usize> = blocks.iter().map(|b| estimate_tokens(b) + 1).collect();
    let total: usize = (0..blocks.len())
        .filter(|i| keep[*i])
        .map(|i| cost[i])
        .sum();
    let cut = total > limit;
    if cut {
        // A section runs from one heading to the next.
        let mut useful = vec![false; blocks.len()];
        let mut start = 0;
        for end in 1..=blocks.len() {
            if end < blocks.len() && !blocks[end].starts_with('#') {
                continue;
            }
            let heading = blocks[start]
                .starts_with('#')
                .then(|| visit_topics(blocks[start]));
            let promising =
                heading.is_some_and(|t| t.iter().any(|t| *t != "about" && *t != "branches"));
            if promising || blocks[start..end].iter().any(|b| states_a_time(b)) {
                useful[start..end].fill(true);
            }
            start = end;
        }
        let mut left = limit;
        let mut chosen = vec![false; blocks.len()];
        // The top says what the page is about, whatever comes later.
        let top = (0..blocks.len()).filter(|i| keep[*i]).take(3);
        let order = top
            .chain((0..blocks.len()).filter(|i| useful[*i]))
            .chain(0..blocks.len());
        for i in order.collect::<Vec<_>>() {
            if keep[i] && !chosen[i] && cost[i] <= left {
                left -= cost[i];
                chosen[i] = true;
            }
        }
        keep = chosen;
    }
    let mut out = String::new();
    let mark = format!("{CUT}\n\n");
    for (block, keep) in whole.into_iter().zip(keep) {
        if keep {
            out += block;
        } else if !out.ends_with(&mark) {
            out += &mark;
        }
    }
    (out.trim_end().to_owned(), cut)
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
    }

    #[test]
    fn pages_that_are_not_about_the_place_say_why() {
        let filler = "Monserrate Palace, in Sintra, has a wide lawn and an old garden. ".repeat(3);
        let lawns = "Lawns and trees. ".repeat(9);
        let name = "Monserrate Palace";
        for (title, text, registry, want) in [
            (name, &filler, false, ""),
            ("a.example is for sale", &filler, true, "domain_for_sale"),
            ("Hotel Monserrate Palace", &filler, true, "other_entity"),
            ("404", &filler, true, "page_not_found"),
            (name, &String::new(), true, "js_or_empty"),
            ("Welcome", &lawns, true, "does_not_name_the_place"),
            ("Welcome", &filler, false, "place_not_confirmed"),
        ] {
            let url = &url("https://a.example/");
            let got = confirm(&Page { url, title, text }, &place(), registry);
            assert_eq!(got.err().unwrap_or(""), want, "{title}");
        }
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
    fn hours_in_the_markup_belong_to_the_entity_that_holds_them() {
        let object = |name: &str, lat: f64| {
            json!({"name": name, "openingHours": "Mo-Su 09:00-18:00",
                   "geo": {"latitude": lat, "longitude": "1"}})
        };
        let at = GeoNear {
            lat: 40.0,
            lon: 1.0,
            radius_km: 1.0,
        };
        for (data, found) in [
            (vec![object("Monserrate Palace", 40.0)], true),
            (vec![object("Queluz Palace", 40.0)], false),
            (vec![object("Monserrate Palace", 41.0)], false),
        ] {
            let hours = structured_hours(&data, &place(), Some(at));
            assert_eq!(!hours.is_empty(), found);
        }
    }

    #[test]
    fn menus_and_repeated_footers_go_and_tables_stay_whole() {
        let menu = "* [Home](https://a.example/)\n* [Tickets](https://a.example/t)";
        let table = "  | Day | Hours |\n| --- | --- |\n| Monday | 10:00-17:00 |";
        let footer = "Open daily 10:00-17:00.\n\n \n\nCall us.\n\nLakeside road.";
        let first = format!("{menu}\n\nWe use cookies.\n\n# Castle\n\nThe keep.\n\n{footer}");
        let mut seen = HashSet::new();
        let (text, cut) = worth_reading(&first, &mut seen, 1_000);
        assert_eq!(text, format!("{CUT}\n\n# Castle\n\nThe keep.\n\n{footer}"));
        assert!(!cut);
        let long = "Old stones and older stories, told slowly. ".repeat(20);
        let second =
            format!("# Visit\n\nIntro.\n\n{long}\n\n## Opening hours\n\n{table}\n\n{footer}");
        let (text, cut) = worth_reading(&second, &mut seen, 80);
        assert_eq!(
            text,
            format!("# Visit\n\nIntro.\n\n{CUT}\n\n## Opening hours\n\n{table}\n\n{CUT}")
        );
        assert!(cut);
    }
}
