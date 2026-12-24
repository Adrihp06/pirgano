//! Judge a page that claims to be about a place: is it this place, which internal links lead to
//! visitor information, and which literal passages give hours, prices, booking or access.

use crate::fetcher::site_key;
use crate::place_text::{distinctive, fold, is_cjk, kinds};
use pirgano_core::ExtractedLink;
use regex::Regex;
use serde::Serialize;
use std::collections::BTreeSet;
use std::sync::LazyLock;
use url::Url;

macro_rules! re {
    ($name:ident, $($part:expr),+ $(,)?) => {
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(concat!("(?i)", $($part),+)).unwrap());
    };
}

/// What is known about the place, in every language the open registries offer.
#[derive(Debug, Default, Clone)]
pub struct PlaceNames {
    /// Folded names, longest first. Names made only of generic words are dropped.
    names: Vec<String>,
    towns: Vec<String>,
    kinds: BTreeSet<&'static str>,
}

impl PlaceNames {
    pub fn new<'a>(
        names: impl IntoIterator<Item = &'a str>,
        towns: impl IntoIterator<Item = &'a str>,
        kind: Option<&str>,
    ) -> Self {
        let mut out = Self::default();
        for name in names {
            out.kinds.extend(kinds(name));
            let name = fold(name);
            let long = if is_cjk(&name) { 2 } else { 4 };
            let named = !distinctive(&name).is_empty() || name.split(' ').count() > 2;
            if name.chars().count() >= long && named && !out.names.contains(&name) {
                out.names.push(name);
            }
        }
        out.names.sort_by_key(|n| std::cmp::Reverse(n.len()));
        for town in towns {
            let town = fold(town);
            if (town.chars().count() > 2 || is_cjk(&town)) && !out.towns.contains(&town) {
                out.towns.push(town);
            }
        }
        out.kinds.extend(kind.map(kinds).unwrap_or_default());
        out
    }

    /// The first known name inside already folded text, as whole words.
    fn find<'a>(names: &'a [String], folded: &str) -> Option<&'a str> {
        let padded = format!(" {folded} ");
        names
            .iter()
            .find(|n| padded.contains(&format!(" {n} ")) || is_cjk(n) && folded.contains(*n))
            .map(String::as_str)
    }

    fn in_host(&self, host: &str) -> Option<&str> {
        let host: String = fold(host).replace(' ', "");
        let squash = |n: &str| n.replace(' ', "");
        self.names
            .iter()
            .find(|n| n.is_ascii() && squash(n).len() >= 6 && host.contains(&squash(n)))
            .map(String::as_str)
    }

    /// A word of the name standing alone in the host: `arte-coa.example` for "Museu do Côa".
    fn word_in_host(&self, host: &str) -> bool {
        let host = fold(host);
        self.names.iter().any(|n| {
            distinctive(n)
                .iter()
                .any(|w| w.len() >= 3 && host.split(' ').any(|h| h == w))
        })
    }

    fn mentions(&self, text: &str) -> bool {
        Self::find(&self.names, &fold(text)).is_some()
    }
}

pub struct Page<'a> {
    pub url: &'a Url,
    pub title: &'a str,
    pub text: &'a str,
}

re!(
    PARKED,
    r"domain (is|may be) for sale|buy this domain|domain (has )?expired|parked (free|domain)|",
    r"dominio (en venta|caducado)|domain steht zum verkauf|sedoparking|hugedomains|",
    r"this site can.t be reached|account suspended"
);
re!(
    NOT_FOUND,
    r"\b(404|page not found|not be found|pagina non trovata|page introuvable|seite nicht gefunden|",
    r"página no encontrada|página não encontrada|sidan (kunde inte|hittades inte)|",
    r"siden (ble )?ikke funnet|δεν βρέθηκε|ページが見つかりません)\b"
);
// Someone who borrows the name: friends, hotels, tours, resellers.
re!(
    BORROWED,
    r"\b(friends of|amigos de|amici d\w+|amis d\w+|förderverein|verein zur|freunde d\w+|",
    r"erhaltung|restoration fund|association des amis|",
    r"hotels?|hostal|hostel|albergo|b&b|bed (?:and|&) breakfast|resort|apartments?|apartamentos|",
    r"restaurante?|ristorante|trattoria|gastronomie|gasthaus|catering|cruises?|cruceros|",
    r"skip[- ]the[- ]line|tours? (?:and|&) tickets|tickets? (?:and|&) tours?|guided tours? of|",
    r"boat (?:trips?|tours?)|day trips?|rent a car|airport transfers?)\b|ホテル|旅館|レストラン"
);
// Often the very owner, so only an unverified address has to explain it.
re!(
    FOUNDATION,
    r"\b(stiftung|stiftelsen?|foundation|fundaci[oó]n?|fundação|fondazione|fondation)\b"
);
re!(
    TOURISM,
    r"\b(turismo|tourism\w*|tourisme|turisme|turizm|tourist\w*|visit[a-z]*|fremdenverkehr\w*|",
    r"verkehrsverein|office de tourisme)\b|観光"
);

/// Why a page was accepted, in words a reader can check.
#[derive(Debug, Clone, Serialize)]
pub struct Accepted {
    pub proof: String,
    /// The whole site is about this place, so its pages need not repeat the name.
    #[serde(skip)]
    pub dedicated: bool,
    /// The page covers more than this place: only lines that name it count.
    #[serde(skip)]
    pub named_only: bool,
    /// A visitor bureau describing the place rather than whoever runs it.
    #[serde(skip)]
    pub tourism: bool,
}

/// `registry`: the address comes from the open-data record of this very place. Any other origin,
/// such as an unverified catalogue, needs more evidence.
pub fn confirm(
    page: &Page<'_>,
    place: &PlaceNames,
    registry: bool,
) -> Result<Accepted, &'static str> {
    let head: String = page.text.chars().take(1_500).collect();
    if page.text.trim().chars().count() < 100 {
        return Err("js_or_empty");
    }
    if PARKED.is_match(page.title) || PARKED.is_match(&head) {
        return Err("parked_domain");
    }
    let start: String = head.chars().take(200).collect();
    if NOT_FOUND.is_match(page.title) || NOT_FOUND.is_match(&start) {
        return Err("page_not_found");
    }
    let host = page.url.host_str().unwrap_or("");
    let title = fold(page.title);
    let text = fold(page.text);
    let borrowed = BORROWED
        .find(page.title)
        .or_else(|| FOUNDATION.find(page.title).filter(|_| !registry));
    if let Some(word) = borrowed.map(|m| fold(m.as_str()))
        && !place.names.iter().any(|n| n.contains(&word))
        && !place.kinds.contains("lodging")
        && !place.kinds.contains("food")
    {
        return Err("other_entity");
    }
    let words: BTreeSet<&str> = title.split(' ').collect();
    let in_title = PlaceNames::find(&place.names, &title).or_else(|| {
        // Every distinctive word, whatever the articles and the order.
        place.names.iter().map(String::as_str).find(|n| {
            let own = distinctive(n);
            own.len() >= 2 && own.iter().all(|w| words.contains(w.as_str()))
        })
    });
    let in_text = PlaceNames::find(&place.names, &text);
    let town = PlaceNames::find(&place.towns, &format!("{title} {text}"));
    let in_host = place.in_host(host);
    let several = |n: &str| distinctive(n).len() >= 2;
    let accepted = if registry {
        in_title.is_some() && (town.is_some() || in_text.is_some())
            || in_text.is_some()
                && (town.is_some() || in_host.is_some() || place.word_in_host(host))
            || in_host.is_some() && town.is_some()
    } else {
        in_title.is_some() && (town.is_some() || in_host.is_some_and(several))
            || in_text.is_some() && in_host.is_some() && town.is_some()
    };
    if !accepted {
        return Err(if in_title.or(in_text).is_some() {
            "place_not_confirmed"
        } else {
            "does_not_name_the_place"
        });
    }
    let mut proof = Vec::new();
    for (label, value) in [
        ("title", in_title),
        ("text", in_text),
        ("town", town),
        ("host", in_host),
    ] {
        if let Some(value) = value {
            proof.push(format!("{label}: {value}"));
        }
    }
    let root = page.url.path().trim_matches('/').len() <= 6;
    let dedicated = in_host.is_some() || root && in_title.is_some();
    Ok(Accepted {
        proof: proof.join("; "),
        dedicated,
        named_only: !dedicated && in_title.is_none(),
        tourism: TOURISM.is_match(page.title) || TOURISM.is_match(&host.replace(['-', '.'], " ")),
    })
}

// ---------------------------------------------------------------- visitor links

re!(
    L_HOURS,
    r"opening.?(hours|times)|\bhours\b|öffnungszeit|oeffnungszeit|horari|horário|horaire|\borari[oe]?\b|",
    r"öppettid|oppettid|öppet|åpningstid|apningstid|åbningstid|openingstijd|opnunart|ωράριο|ώρες|orar\b|",
    r"\bprogram\b|営業時間|開館|開園|拝観|利用案内|参拝"
);
re!(
    L_PRICE,
    r"ticket|admission|\bprices?\b|entrada|tarif|preis|eintritt|bigliett|bilhete|bilet|billet|billett|",
    r"priser|biljett|inträde|entr[ée]es?\b|εισιτήρι|料金|入館"
);
re!(
    L_VISIT,
    r"info\w*.{0,3}(pratique|pratic|prátic|práctic|practic|útil|utili)|besucherinfo|praktisk|",
    r"plan.?(your|a).?visit|prépare\w*.{0,8}visite|prepara.{0,8}visita|\bvisit|besuch|visita|visite|",
    r"besök|besøk|bezoek|heimsókn|επίσκεψη|επισκεπ|ご案内|案内|ご利用"
);
re!(
    L_ACCESS,
    r"getting.?here|how.?to.?(get|find)|directions|\baccess|anfahrt|anreise|como.?(llegar|chegar)|",
    r"cómo.?llegar|dove.?siamo|come.?(arrivare|raggiunger)|hitta.?hit|finn.?(oss|frem)|hitta.till|",
    r"venir|accès|acces|accessib|barriere|rollstuhl|\bfaq\b|πρόσβαση|アクセス|交通"
);
re!(
    L_BOOK,
    r"reserv|booking|\bbook\b|prenota|buchen|boka|bestill|κρατήσ|予約"
);
re!(
    L_SKIP,
    r"privacy|cookie|datenschutz|impressum|login|\bcart\b|checkout|\bnews|aktuell|blog|\bpress|virtual|",
    r"gift|\bshop|facebook|instagram|\.(jpe?g|png|zip|ics|pdf|docx?)$|/system/|/wp-json/|/feed|",
    r"group|gruppen|groupe|gruppi|grupos|school|schul|scolaire|scuole|escolar|atelier|workshop|",
    r"\bevent|erklärung|statement|declaraci|membership|mitglied|job|karriere|career"
);

/// Up to `limit` pages of the same site with visitor information, each covering something new
/// before any topic repeats. The flag tells whether the page belongs to this place alone.
pub fn visit_links(
    links: &[ExtractedLink],
    base: &Url,
    place: &PlaceNames,
    dedicated: bool,
    limit: usize,
) -> Vec<(String, bool)> {
    let site = site_key(base);
    let own_path = format!("{}/", base.path().trim_end_matches('/'));
    let mut found: Vec<(f32, String, bool, BTreeSet<usize>)> = Vec::new();
    for link in links {
        let Ok(mut url) = Url::parse(&link.url) else {
            continue;
        };
        url.set_fragment(None);
        if site_key(&url) != site
            || url.as_str().trim_end_matches('/') == base.as_str().trim_end_matches('/')
            || found.iter().any(|f| f.1 == url.as_str())
        {
            continue;
        }
        let path = percent_encoding::percent_decode_str(url.path()).decode_utf8_lossy();
        let hay = format!("{path} {}", link.text);
        if L_SKIP.is_match(&hay) {
            continue;
        }
        let topics: BTreeSet<usize> = [&*L_HOURS, &L_PRICE, &L_VISIT, &L_ACCESS, &L_BOOK]
            .iter()
            .enumerate()
            .filter(|(_, topic)| topic.is_match(&hay))
            .map(|(i, _)| i)
            .collect();
        if topics.is_empty() {
            continue;
        }
        // In a site with many places, prefer what hangs from this page or names the place.
        let own = dedicated
            || own_path.len() > 1 && url.path().starts_with(&own_path)
            || place.mentions(&hay);
        let weight: f32 = topics.iter().map(|t| [5.0, 4.0, 4.0, 2.0, 2.0][*t]).sum();
        let bonus = if own && !dedicated { 8.0 } else { 0.0 };
        found.push((
            weight + bonus - 0.01 * url.as_str().len() as f32,
            url.into(),
            own,
            topics,
        ));
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    while out.len() < limit {
        let score = |f: &(f32, String, bool, BTreeSet<usize>)| {
            f.0 + 3.0 * f.3.difference(&seen).count() as f32
        };
        let Some(best) =
            (0..found.len()).max_by(|a, b| score(&found[*a]).total_cmp(&score(&found[*b])))
        else {
            break;
        };
        let (_, url, own, topics) = found.swap_remove(best);
        seen.extend(topics);
        out.push((url, own));
    }
    out
}

// ---------------------------------------------------------------- passages

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Passage {
    /// `hours`, `price`, `booking` or `access`.
    pub kind: &'static str,
    /// Copied from the page, untranslated.
    pub quote: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    /// Dates or season the page gives for it, as written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period: Option<String>,
    /// Every year mentioned with it has passed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub outdated: bool,
    /// Set when it speaks of something else: `parking`, `shop`, `restaurant`, `lodging`, `office`,
    /// `event`, `group` or `other_venue`. Such a passage is not a fact about the place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<&'static str>,
}

macro_rules! hour {
    () => {
        r"(?:午前|午後|\b)(?:2[0-4]|[01]?\d)"
    };
}
macro_rules! time {
    () => {
        concat!(
            hour!(),
            r"(?:[:.h][0-5]\d\b| ?h\b| ?(?:am|pm|a\.m\.|p\.m\.|uhr)|時)",
            r"(?:\s?(?:am|pm|a\.m\.|p\.m\.|uhr|hrs?\b|h\b)|\d{1,2}分)?"
        )
    };
}
macro_rules! weekday {
    () => {
        concat!(
            r"(?:(?:mon|tues|wednes|thurs|fri|satur|sun)days?|lunes|martes|miércoles|jueves|viernes|sábados?|",
            r"domingos?|(?:lun|mar|mercol|giov|vener)edì|sabato|domenic[ah]e?|lundis?|mardis?|mercredis?|",
            r"jeudis?|vendredis?|samedis?|dimanches?|(?:mon|diens|donners|frei|sams|sonn)tags?|mittwochs?|",
            r"(?:segunda|terça|quarta|quinta|sexta)s?(?:-feiras?)?|(?:mån|tis|ons|tors|fre|lör|sön|man|tirs|lør|søn)dag\w*|",
            r"δευτέρα|τρίτη|τετάρτη|πέμπτη|παρασκευή|σάββατο|κυριακή|luni|marți|miercuri|vineri|sâmbătă|duminică)"
        )
    };
}
re!(
    HOURS,
    "(?:",
    time!(),
    "|",
    hour!(),
    r")\s*(?:-|–|—|~|〜|～|to|till|until|a|às|as|à|al|alle|bis|til|till|έως|και|ate|até|și|and)\s*(?:las |the |les |(?:le )?ore |kl\.? ?)?",
    time!(),
    r"|open (?:all year|24 hours|daily|at any reasonable time|at all times)|any reasonable time|",
    r"ganzjährig (?:geöffnet|zugänglich)|durchgehend geöffnet|abierto todo el año|ouvert toute l.année|",
    r"aperto tutto l.anno|aberto todo o ano|året runt|hele året|年中無休|24時間|",
    // The day it does not open matters as much.
    r"\b(?:closed|cerrad[oa]|chius[oa]|fermée?|encerrad[oa]|geschlossen|stängt|stengt|κλειστ\w*|închis)\b[^.\n]{0,30}\b",
    weekday!(),
    r"|\b",
    weekday!(),
    r"[^.\n]{0,12}\b(?:closed|cerrad[oa]|chius[oa]|fermée?|encerrad[oa]|geschlossen|stängt|stengt|κλειστ\w*|închis)\b|",
    r"[月火水木金土日]曜"
);
re!(
    PRICE,
    r"(?:€|£|US\$|AU\$|\$|¥|￥|Bs\.?|CHF|EUR|SEK|NOK|ISK|RON|DKK|PLN)\s?\d+|",
    r"\d[\d.,' ]*\s?(?:€|euros?\b|eur\b|chf\b|sek\b|nok\b|dkk\b|kr\b|kronor|kroner|isk\b|lei\b|zł|円|bolivianos|£)|",
    r"free (?:entry|entrance|admission|of charge)|admission is free|entrada (?:libre|gratuita|gratis|livre)|",
    r"acceso (?:libre|gratuito)|eintritt (?:ist )?frei|freier eintritt|entrée (?:libre|gratuite)|",
    r"ingresso (?:libero|gratuito)|accesso libero|fri entré|gratis (?:inträde|adgang)|ελεύθερη είσοδος|無料"
);
re!(
    BOOK,
    r"\b(?:book(?:ing|ed)?|pre-?book|reserv(?:ar|as?|ation|ations|e|ed|ieren|ierung|erad)|",
    r"réserv(?:er|ation|ations|ez)|prenot\w+|buch(?:en|ung)\w*|anmeldung|voranmeldung|boka\w*|bokning|",
    r"bestill\w*|κρατήσ\w+)\b|予約"
);
re!(
    ACCESS,
    r"\b(?:bus(?:es|se)?|train|railway|parking|car park|wheelchair|accessible|autob[uú]s|tren|",
    r"estaci[oó]n|aparcamiento|silla de ruedas|treno|stazione|parcheggio|autostrada|gare|métro|bahnhof|",
    r"haltestelle|parkpl[aä]tz\w*|straßenbahn|barrierefrei\w*|rollstuhl\w*|autocarro|comboio|",
    r"estacionamento|buss\w*|parkering\w*|rullstol\w*|rullestol\w*|tåg|tog|ferry|färja|λεωφορείο|",
    r"στάθμευση|autobuz|strætó)\b|徒歩|バス|駐車場|下車"
);
re!(
    NOISE,
    // Also style sheets and data that a page leaves in its body.
    r"cookie|newsletter|privacy|datenschutz|copyright|javascript|©|[{}]|@font-face"
);
re!(
    OPEN,
    r"open|clos|geöffnet|öffnungs|geschlossen|täglich|horario|abiert|cerrad|lunes|martes|domingo|",
    r"orari|apert|chius|lunedì|martedì|domenica|horaire|ouvert|fermé|lundi|mardi|dimanche|aberto|encerra|",
    r"horário|segunda|öppe|stäng|åpen|åpning|steng|måndag|mandag|søndag|söndag|monday|tuesday|sunday|daily|",
    r"montag|dienstag|sonntag|\b(?:mo|di|mar|lun)\b ?[-–.,:]|ανοιχτ|κλειστ|ωράριο|deschis|închis|luni|marți|",
    r"tutti i giorni|tous les jours|todos l?os d[ií]as|every day|alle tage|alla dagar|opin|opið|毎日|開館|開園|営業|拝観|休館|休園"
);
re!(
    FEE,
    r"admission|adult|ticket|entry|entrance|entrada|adulto|general|eintritt|erwachsene|bigliett|ingresso|",
    r"intero|tarif|plein|adulte|bilhete|inträde|vuxen|billett|voksen|είσοδος|εισιτήρ|adulț|bilet|大人|一般|",
    r"入館料|観覧料|拝観料|free|frei\b|gratis|gratu|libero"
);
re!(
    ABOUT_EVENT,
    r"\b(concerts?|\w*konzerte?|concierto|concerto|festival|workshop|vortrag|lecture|exhibitions?|",
    r"ausstellung(?:en)?|exposici[oó]n|mostra|exposition|vernissage|veranstaltung\w*|events?|evento|",
    r"weihnachtsmarkt|christmas market|visite-atelier|atelier|utställning\w*|mass(?:es)?|misas?|messe|",
    r"gottesdienst\w*|s\.? ?messe|messa|culto|eucarist\w*|",
    r"celebra(?:tion|zion|cion|ção|ción)\w*|confess\w*)\b|展覧会|特別展|企画展"
);
re!(
    ABOUT_PARKING,
    r"\b(parkings?|car ?parks?|aparcamiento|parcheggi\w*|estacionamento|stationnement|parkpl[aä]tz\w*|",
    r"parkhaus|parkgebühr\w*|parkering\w*)\b|στάθμευση|駐車|空車"
);
re!(
    ABOUT_FOOD,
    r"\b(restaurante?s?|ristorante|\w*caf[eé]s?|cafeter[ií]a|caffetteria|bistrot?|gastronom\w*|gasthaus|",
    r"kitchen|küche|lunch|menú|brunch|restaurang|kafé|kafe|picnic|bakery|boulangerie|panadería)\b|レストラン|カフェ|喫茶"
);
re!(
    ABOUT_SHOP,
    r"\b(shops?|tienda|negozio|boutique|librer[ií]a|bookshop|store|butik\w*|souvenir\w*|loja|shipping|",
    r"épicerie|supermar\w+|grocer\w*|post office|point poste|handbook|guidebook|magazine|",
    r"envíos?|spedizion\w*|livraison|versand\w*)\b|売店|ショップ"
);
re!(
    ABOUT_LODGING,
    r"\b(hotels?|hostels?|hébergements?|alojamientos?|alloggi\w*|unterkunft|unterkünfte|gîtes?|overnight stays?)\b"
);
re!(
    ABOUT_OFFICE,
    r"\b(offices?|oficinas?|uffici\w*|bureaux?|secretariat|secretar[ií]a|segreteria|sekretariat|",
    r"administrati\w*|administraci[oó]n|amministrativ\w*|διοικητικ\w*|verwaltung|kanzlei|b[uü]ro|phone lines?|telephone|telefonisch\w*|t[eé]l[eé]fonos?|telefono|telefon|t[eé]l[eé]phone|",
    r"call cent\w+|hotline|switchboard|reception|mail|kontor\w*|växel)\b|事務所|電話"
);
re!(
    ABOUT_GROUP,
    r"\b(groups?|grupos?|gruppi|groupes?|gruppen\w*|grupper|school|schools|escolar\w*|scolaires?|",
    r"scuole|schulklassen?|skolor|guided tours?|visitas? guiadas?|visite guidat\w+|visites? guidées?|",
    r"führung\w*|audio ?gu\w+|private hire|wedding\w*|bodas|hochzeit\w*)\b|団体"
);
macro_rules! month {
    () => {
        concat!(
            r"(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec|ene|abr|ago|dic|gen|mag|giu|lug|set|ott|",
            r"fev|fév|avr|mai|juin|juil|aoû|out|dez|déc|mär|okt|maj|ian|iul|iun|ιαν|φεβ|μαρ|απρ|μαΐ|ιουν|ιουλ|",
            r"αυγ|σεπ|οκτ|νοε|δεκ)\p{L}*\.?"
        )
    };
}
macro_rules! day {
    () => {
        concat!(
            r"(?:(?:\d{1,2}(?:er|º|°|st|nd|rd|th)?\.? ?(?:de |of )?)?",
            month!(),
            r"(?: \d{1,2}(?:st|nd|rd|th)?\b)?|\d{1,2}[./]\d{1,2}\.?|\d{1,2}月(?:\d{1,2}日)?)"
        )
    };
}
re!(
    PERIOD,
    r"\b(?:(?:from|dal|du|vom|del|desde(?: el)?|de|från|fra|από) )?(?:il |le |the )?",
    day!(),
    r"(?:,? (?:de |del )?20\d\d)?\s?(?:-|–|—|~|〜|～|to|al|all.|au|bis(?: zum)?|a|hasta(?: el)?|até|till|til|έως|and|through|until)\s?(?:the )?",
    day!(),
    r"(?:,? (?:de |del )?20\d\d)?"
);
re!(
    SEASON,
    r"\b(summer|winter|spring|autumn|high season|low season|verano|invierno|primavera|otoño|temporada (?:alta|baja)|",
    r"estate|inverno|autunno|été|hiver|printemps|automne|sommer\w*|winter\w*|verão|sommar\w*|vinter\w*)\b"
);
re!(YEAR, r"\b20[12]\d\b");
re!(MD_IMAGE, r"!\[[^\]]*\]\([^)]*\)");
re!(MD_LINK, r"\[([^\]]*)\]\([^)]*\)");
re!(BLANK, r"(?:\s|&#(?:10|13|160);|&nbsp;)+");

/// The words of a Markdown line, with the page's own spelling.
fn plain(raw: &str) -> String {
    let line = MD_IMAGE.replace_all(raw, "");
    let line = MD_LINK.replace_all(&line, "$1");
    let line = line.replace(['*', '_', '`', '\\'], "");
    BLANK.replace_all(&line, " ").trim().to_owned()
}

const PER_KIND: usize = 4;
const LONGEST: usize = 420;

/// What the words around a match speak of, when it is not the place itself.
fn subject(kind: &str, text: &str, place: &PlaceNames) -> Option<&'static str> {
    // "Museum and shop open daily" is still about the museum.
    static BOTH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(and|und|y|e|et|och|og)\b|&").unwrap());
    let topics: [(&'static str, &Regex); 7] = [
        ("parking", &ABOUT_PARKING),
        ("restaurant", &ABOUT_FOOD),
        ("lodging", &ABOUT_LODGING),
        ("shop", &ABOUT_SHOP),
        ("event", &ABOUT_EVENT),
        ("group", &ABOUT_GROUP),
        ("office", &ABOUT_OFFICE),
    ];
    let (topic, hit) = topics.iter().find_map(|(topic, re)| {
        // How to park is access; what the car park costs is not the price of the visit.
        let access =
            matches!(kind, "access") && matches!(*topic, "parking" | "office" | "group" | "event");
        let booked = kind == "booking" && matches!(*topic, "group" | "office");
        (!access && !booked)
            .then(|| re.find(text))
            .flatten()
            .map(|m| (*topic, m))
    })?;
    // A name such as "Museum Shop Hill" does not turn the place into a shop.
    let word = fold(hit.as_str());
    if place.names.iter().any(|n| n.split(' ').any(|w| w == word)) {
        return None;
    }
    let rest = [&text[..hit.start()], &text[hit.end()..]].join(" ");
    let named = place.mentions(&rest)
        || kinds(&rest)
            .iter()
            .any(|k| place.kinds.contains(k) && *k != "food" && *k != "building");
    (!(named && BOTH.is_match(text))).then_some(topic)
}

/// A heading for another sight: its own kind and a name this place does not have.
fn other_venue(heading: &str, place: &PlaceNames) -> bool {
    let found = kinds(heading);
    let sight = ["worship", "castle", "museum", "ruins"];
    found.iter().any(|k| sight.contains(k))
        && !OPEN.is_match(heading)
        && !FEE.is_match(heading)
        && !L_VISIT.is_match(heading)
        && heading.split_whitespace().count() <= 8
        && !distinctive(heading).is_empty()
        && !place.mentions(heading)
        && !place
            .names
            .iter()
            .any(|n| !distinctive(n).is_disjoint(&distinctive(heading)))
        && found.is_disjoint(&place.kinds)
}

fn period(texts: [&str; 3]) -> Option<String> {
    texts.iter().find_map(|text| {
        PERIOD
            .find_iter(text)
            // "09.00 - 15.00" is not from September to March.
            .find(|m| !HOURS.is_match(m.as_str()))
            .or_else(|| SEASON.find(text))
            .map(|m| m.as_str().trim().to_owned())
    })
}

fn sentences(line: &str) -> Vec<&str> {
    if line.len() <= LONGEST {
        return vec![line];
    }
    let mut out = Vec::new();
    let mut from = 0;
    let mut chars = line.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let next = chars.peek().map(|n| n.1);
        if c == '。' || matches!(c, '.' | '!' | '?') && next.is_some_and(char::is_whitespace) {
            out.push(line[from..i + c.len_utf8()].trim());
            from = i + c.len_utf8();
        }
    }
    out.push(line[from..].trim());
    out
}

fn window(text: &str, start: usize, end: usize) -> &str {
    if text.len() <= LONGEST {
        return text;
    }
    let from = text.floor_char_boundary(start.saturating_sub(160));
    let to = text.ceil_char_boundary((end + 200).min(text.len()));
    text[from..to].trim()
}

/// Literal passages in the order of the page, outdated ones last. `named_only`: the page covers several places, so keep
/// only lines that name this one, by themselves or through their heading. `seen` holds what
/// earlier pages of the site already said, such as a footer.
pub fn passages(
    markdown: &str,
    place: &PlaceNames,
    named_only: bool,
    year: i32,
    seen: &mut BTreeSet<(&'static str, String)>,
) -> Vec<Passage> {
    let mut found: Vec<Passage> = Vec::new();
    let mut heading = String::new();
    let mut before = String::new();
    for raw in markdown.lines() {
        let raw = raw.trim();
        let line = plain(raw);
        if line.chars().all(|c| !c.is_alphanumeric()) {
            continue;
        }
        if NOISE.is_match(&line) {
            before.clear();
            continue;
        }
        // Many pages write their headings as a line in bold.
        let titled = raw.starts_with('#')
            || raw.starts_with("**") && raw.ends_with("**") && line.chars().count() < 60;
        if titled {
            heading = line.trim_start_matches('#').trim().to_owned();
        }
        let line = line
            .trim_start_matches(['#', '-', '>', '+', '•', ' '])
            .trim();
        for part in sentences(line) {
            for (kind, pattern) in [
                ("hours", &*HOURS),
                ("price", &*PRICE),
                ("booking", &*BOOK),
                ("access", &*ACCESS),
            ] {
                let Some(hit) = pattern.find(part) else {
                    continue;
                };
                // A bare "10:00–18:00" needs the day written on the line above.
                let bare = match kind {
                    "hours" => !OPEN.is_match(part),
                    "price" => !FEE.is_match(part),
                    _ => false,
                };
                let joined = format!("{before}\n{part}");
                let join = bare && part.chars().count() < 40 && !before.is_empty();
                // Unless that line already says it all, as in a list of fares.
                let quote = if join && !pattern.is_match(&before) {
                    joined.as_str()
                } else {
                    window(part, hit.start(), hit.end())
                };
                // "Dal 12 marzo al 27 settembre", alone on the line above.
                let alone = |m: regex::Match<'_>| m.len() * 3 >= before.len() * 2;
                let dates = if PERIOD.find(&before).is_some_and(alone) {
                    before.as_str()
                } else {
                    ""
                };
                let context = format!("{heading} {quote}");
                if named_only && !place.mentions(&context) {
                    continue;
                }
                let clear = match kind {
                    "hours" => OPEN.is_match(&context),
                    "price" => {
                        FEE.is_match(&context)
                            && (!titled || part.contains(|c: char| c.is_ascii_digit()))
                    }
                    // Headings and menu entries such as "Book now" say nothing.
                    _ => !titled && part.chars().count() >= 35 || is_cjk(part),
                };
                if !clear {
                    continue;
                }
                let about = subject(kind, quote, place)
                    .or_else(|| subject(kind, &heading, place))
                    // "Museo Civico: 9:00-18:00" on the page of a castle.
                    .or_else(|| {
                        let lead = quote.split([':', '—', '–', '(']).next().unwrap_or("");
                        let other = other_venue(&heading, place) || other_venue(lead, place);
                        other.then_some("other_venue")
                    });
                let years: Vec<i32> = YEAR
                    .find_iter(&context)
                    .filter_map(|y| y.as_str().parse().ok())
                    .collect();
                let outdated = years.iter().max().is_some_and(|y| *y < year);
                let passage = Passage {
                    kind,
                    quote: quote.to_owned(),
                    heading: (!heading.is_empty()).then(|| heading.chars().take(120).collect()),
                    period: period([quote, dates, &heading]),
                    outdated,
                    about,
                };
                if !seen.insert((kind, passage.quote.clone())) {
                    continue;
                }
                found.push(passage);
            }
        }
        before = if titled {
            String::new()
        } else {
            line.chars().take(160).collect()
        };
    }
    found.sort_by_key(|p| p.outdated);
    let mut out: Vec<Passage> = Vec::new();
    for passage in found {
        let same = out
            .iter()
            .filter(|p| p.kind == passage.kind && p.about.is_some() == passage.about.is_some())
            .count();
        let limit = if passage.about.is_some() { 2 } else { PER_KIND };
        if same < limit {
            out.push(passage);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place() -> PlaceNames {
        PlaceNames::new(
            ["Rowan Castle", "Castillo de Rowan"],
            ["Lakeside"],
            Some("castle"),
        )
    }

    fn quotes(text: &str) -> Vec<Passage> {
        passages(text, &place(), false, 2026, &mut BTreeSet::new())
    }

    fn judge(url: &str, title: &str, text: &str, registry: bool) -> Result<Accepted, &'static str> {
        let url = Url::parse(url).unwrap();
        let text = format!("{text} {}", "Plain words fill the page. ".repeat(6));
        let page = Page {
            url: &url,
            title,
            text: &text,
        };
        confirm(&page, &place(), registry)
    }

    #[test]
    fn an_unverified_address_needs_the_town_or_its_own_domain() {
        let text = "Rowan Castle stands by the lake.";
        assert!(judge("https://a.example/", "Rowan Castle", text, true).is_ok());
        // A namesake somewhere else.
        assert!(judge("https://a.example/", "Rowan Castle", text, false).is_err());
        let there = "Rowan Castle, Lakeside, stands by the lake.";
        assert!(judge("https://a.example/", "Rowan Castle", there, false).is_ok());
    }

    #[test]
    fn whoever_borrows_the_name_is_not_the_place() {
        let text = "Rowan Castle, Lakeside.";
        for title in [
            "Friends of Rowan Castle",
            "Hotel Rowan Castle",
            "Rowan Castle: skip-the-line",
        ] {
            let got = judge("https://rowancastle.example/", title, text, true);
            assert_eq!(got.unwrap_err(), "other_entity", "{title}");
        }
        // A foundation may own the place, but only the registries can tell.
        for registry in [true, false] {
            let title = "Rowan Castle Stiftung";
            let got = judge("https://rowancastle.example/", title, text, registry);
            assert_eq!(got.is_ok(), registry);
        }
    }

    #[test]
    fn a_registry_address_may_use_another_title_or_only_the_town() {
        let coa = PlaceNames::new(["Museu do Coa"], ["Vila Nova"], Some("museum"));
        let url = Url::parse("https://arte-coa.example/").unwrap();
        let text = "Museu do Coa. ".to_owned() + &"Uma visita ao vale. ".repeat(10);
        let page = Page {
            url: &url,
            title: "Home",
            text: &text,
        };
        assert!(confirm(&page, &coa, true).is_ok());
        assert!(confirm(&page, &coa, false).is_err());
        let parked = Page {
            title: "This domain is for sale",
            ..page
        };
        assert_eq!(confirm(&parked, &coa, true).unwrap_err(), "parked_domain");
    }

    #[test]
    fn dates_of_a_season_are_a_period_and_not_an_event() {
        let got =
            quotes("## Orari\nAperti dal 12 marzo all'8 novembre 2026, tutti i giorni 10.00–17.00");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind, "hours");
        assert_eq!(
            got[0].period.as_deref(),
            Some("dal 12 marzo all'8 novembre 2026")
        );
        assert_eq!((got[0].outdated, got[0].about), (false, None));
        assert!(quotes("Open 1 April to 31 October 2024, 10:00-17:00")[0].outdated);
    }

    #[test]
    fn a_time_keeps_the_day_from_the_line_above() {
        let got = quotes("Monday to Friday\n10:00 – 18:00");
        assert_eq!(got[0].quote, "Monday to Friday\n10:00 – 18:00");
    }

    #[test]
    fn bold_headings_closing_days_and_clock_times_with_dots() {
        let got = quotes(
            "**Orari**\nOttobre – Marzo: 10.00 – 13.00 / 14.00 – 17.00\nChiuso il lunedì\n\
             ## 開館時間\n午前10時～午後5時（入館は4時30分まで）",
        );
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[0].heading.as_deref(), Some("Orari"));
        assert_eq!(got[0].period.as_deref(), Some("Ottobre – Marzo"));
        assert_eq!(quotes("Open daily 09.00 - 12.00")[0].period, None);
        let got = quotes(
            "Dal 12 marzo al 27 settembre 2026\nTutti i giorni dalle ore 10.00 alle ore 17.00",
        );
        assert_eq!(
            got[0].quote,
            "Tutti i giorni dalle ore 10.00 alle ore 17.00"
        );
        assert_eq!(
            got[0].period.as_deref(),
            Some("Dal 12 marzo al 27 settembre 2026")
        );
        assert!(quotes("a { font: 14px } open 10:00-18:00").is_empty());
    }

    #[test]
    fn other_subjects_are_marked() {
        for (text, about) in [
            ("## Parking\nOpen daily 7:30-18:30", Some("parking")),
            (
                "Car park, open daily: adults and children £5 per day",
                Some("parking"),
            ),
            ("The restaurant opens daily 11:00-18:00", Some("restaurant")),
            ("Office open Monday to Friday 9:30-16:30", Some("office")),
            ("Gift shop open daily 10:00-17:00", Some("shop")),
            (
                "Concert on Sunday 19:00-21:00, doors open early",
                Some("event"),
            ),
            (
                "## Museo Marino\nAbierto de 10:00 a 14:00",
                Some("other_venue"),
            ),
            (
                "Museo Marino (via Roma 5): 9:00-18:00 dal lunedì al sabato",
                Some("other_venue"),
            ),
            (
                "## Les parkings payants\nOuvert de 19 h à 9 h",
                Some("parking"),
            ),
            ("The castle and shop are open daily 10:00-17:00", None),
            ("Open daily 10:00-17:00", None),
        ] {
            let got = quotes(text);
            assert_eq!(got.first().map(|p| p.about), Some(about), "{text}");
        }
        // Where to leave the car is access; its price is not the price of the visit.
        let got = quotes("Leave the car at the car park by the main gate of the castle");
        assert_eq!((got[0].kind, got[0].about), ("access", None));
    }

    #[test]
    fn a_shared_page_only_speaks_through_lines_that_name_the_place() {
        let text = "## Rowan Castle\nOpen daily 10:00-17:00\n## Birch Tower\nOpen daily 9:00-12:00\n\
                    Elm House, Rowan Castle: adults £9";
        let got = passages(text, &place(), true, 2026, &mut BTreeSet::new());
        let got: Vec<&str> = got.iter().map(|p| p.quote.as_str()).collect();
        assert_eq!(
            got,
            [
                "Open daily 10:00-17:00",
                "Elm House, Rowan Castle: adults £9"
            ]
        );
    }

    #[test]
    fn visitor_links_cover_topics_in_the_local_language() {
        let base = Url::parse("https://rowan.example/").unwrap();
        for (hours, price, access) in [
            ("Horarios", "Tarifas", "Cómo llegar"),
            ("Orari", "Biglietti", "Dove siamo"),
            ("Horaires", "Tarifs", "Venir au château"),
            ("Öffnungszeiten", "Eintritt", "Anfahrt"),
            ("Horário", "Bilhetes", "Como chegar"),
            ("Ωράριο", "Εισιτήρια", "Πρόσβαση"),
            ("開館時間", "料金", "アクセス"),
            ("Öppettider", "Biljetter", "Hitta hit"),
            ("Åpningstider", "Billetter", "Finn frem"),
            ("Opening hours", "Tickets", "Getting here"),
        ] {
            let link = |i: usize, text: &str| ExtractedLink {
                url: format!("https://rowan.example/p{i}"),
                text: text.into(),
                internal: true,
            };
            let links = [
                link(1, "Shop"),
                link(2, hours),
                link(3, price),
                link(4, access),
                link(5, "Team"),
            ];
            let mut got: Vec<String> = visit_links(&links, &base, &place(), true, 3)
                .into_iter()
                .map(|l| l.0)
                .collect();
            got.sort();
            let want: Vec<String> = (2..5)
                .map(|i| format!("https://rowan.example/p{i}"))
                .collect();
            assert_eq!(got, want, "{hours}");
        }
    }
}
