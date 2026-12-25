//! Comparing place names across languages: folding, generic words and kinds of place.

use pirgano_core::tokens::fold_letter;
use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

/// Accented letters that `fold_letter` leaves alone, each before its plain one.
const ACCENTS: &str = "āa ăa ąa ēe ęe ěe īi ōo őo ūu ůu űu țt ţt șs şs ðd ýy ńn ňn řr \
     άα έε ήη ίι ϊι ΐι όο ύυ ϋυ ΰυ ώω ςσ";

/// Lowercase words without accents or punctuation, joined by single spaces.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().map(fold_letter) {
        let pair = || ACCENTS.split(' ').find_map(|p| p.strip_prefix(c));
        match c {
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            '\u{300}'..='\u{36f}' => {}
            c if c.is_ascii_alphanumeric() => out.push(c),
            c if c.is_alphanumeric() || c == 'ー' => match pair() {
                Some(plain) => out.push_str(plain),
                None => out.push(c),
            },
            _ if out.is_empty() || out.ends_with(' ') => {}
            _ => out.push(' '),
        }
    }
    out.truncate(out.trim_end().len());
    out
}

/// Kinds that share a name with the sight next to them but are never the sight itself, unless
/// the caller asked for one.
const NEIGHBOURS: &[&str] = &["transport", "lodging", "food", "town", "street", "other"];

/// Folded words per kind. They also stop a shared kind from counting as a shared name.
const KINDS: &[(&str, &str)] = &[
    (
        "worship",
        "worship church churches iglesia chiesa igreja eglise kirche pfarrkirche klosterkirche stiftskirche \
         kyrka kyrkan kirke kirken kirkja kerk εκκλησια ναοσ chapel capilla cappella capela chapelle kapelle \
         ermita eremo sanctuary santuario sanctuaire basilica basilique basilika cathedral \
         catedral cattedrale cathedrale dom duomo domkirke minster temple templo tempio tempel \
         shrine santuari mosque mezquita moschea mosquee synagogue sinagoga parish \
         parroquia parrocchia stave stavkirke abbey abadia abbazia abbaye abtei stift \
         kloster monastery monasterio monastero mosteiro monastere μονη convent convento couvent \
         klooster priory priorat religious buddhist 寺 神社 大社 神宮 教会",
    ),
    (
        "castle",
        "castle castillo castello castelo castell chateau burg schloss slott slot slottet borg \
         kasteel castel fort forte fortress fortaleza fortezza forteresse festung festning \
         palace palacio palazzo palais palast alcazar rocca citadel ciudadela citadelle cittadella \
         καστρο φρουριο residence villa mansion manor 城",
    ),
    (
        "museum",
        "museum museo museu musee muzeul muzeu museet museer μουσειο gallery galeria galleria \
         galerie pinacoteca 博物館 美術館 資料館",
    ),
    (
        "nature",
        "beach playa praia spiaggia plage strand παραλια cala cove cave caves cavern cueva cuevas gruta \
         grotta grotte hohle σπηλαιο grottan grotten waterfall waterfalls cascada cascata \
         cascade cascades wasserfall falls foss national gorge gorges garganta gola klamm canyon canon \
         lagoon laguna garden gardens jardin jardines jardim giardino giardini garten nature natural \
         滝 海岸 洞窟 庭園",
    ),
    // Nature wide enough to have no single point.
    (
        "land",
        "water area river rio fiume fleuve fluss canal hill park parque parco parc reserve reserva \
         riserva valley valle vallee tal glen lake lago lac see mountain monte montana montagne berg \
         volcano volcan island isla isola ile insel 公園",
    ),
    (
        "ruins",
        "archaeological arqueologico archeologico archeologique archaologisch yacimiento site sito \
         sitio ruins ruinas rovine ruines ruine ancient antiguo antico roman romano romana neolithic \
         prehistoric megalithic tomb tumba tomba dolmen burial chamber αρχαιολογικοσ χωροσ αρχαιο 遺跡 古墳",
    ),
    (
        "building",
        "venue bridge puente ponte pont brucke bro stadium estadio stadio stade stadion arena theatre \
         theater teatro θεατρο opera auditorium tower torre tour turm tarn library biblioteca biblioteca \
         bibliothek market mercado mercato marche markt mine mina miniera mines bunker ship \
         barco nave lighthouse faro phare monument monumento house casa maison haus hall bookshop \
         bookstore libreria livraria librairie zoo aquarium acuario acquario memorial",
    ),
    (
        "transport",
        "station estacion stazione estacao gare bahnhof haltestelle stop parada fermata metro \
         tram tramway subway underground railway junction airport aeropuerto parking depot 駅 停留所",
    ),
    (
        "lodging",
        "hotel hostel hostal albergo pension guesthouse apartments apartamentos resort camping ホテル 旅館",
    ),
    (
        "food",
        "restaurant restaurante ristorante trattoria cafe bar gastronomie gasthaus pub taverna レストラン",
    ),
    (
        "town",
        "town village city municipality settlement hamlet neighbourhood neighborhood quarter \
         district locality commune comune comuna concelho freguesia gemeinde ortsteil stadtteil \
         pueblo ciudad municipio localidad barrio frazione citta aldeia vila cidade suburb census",
    ),
    (
        "street",
        "street road avenue square calle avenida carretera plaza via piazza corso rue place strasse platz rua praca",
    ),
    (
        "other",
        "school escuela colegio scuola ecole schule company empresa azienda football club association organization family",
    ),
];

const STOP: &str = "the a an of and de del della delle dei degli di da do dos das du des d l la las el los le les \
     il lo i gli der die das dem den von vom zu zum zur am im in an auf bei on at to y e et und og och av i \
     saint san santa santo sankt st ste sainte sao sant s hagios agia agios";

/// Words too common to tell two places apart, one per line of meaning rather than per kind.
fn is_generic(word: &str) -> bool {
    static GENERIC: LazyLock<HashSet<&str>> = LazyLock::new(|| {
        let kinds = KINDS.iter().flat_map(|(_, words)| words.split_whitespace());
        kinds.chain(STOP.split_whitespace()).collect()
    });
    GENERIC.contains(word)
}

/// The words that name this place and not just its kind.
pub fn distinctive(text: &str) -> BTreeSet<String> {
    fold(text)
        .split(' ')
        .filter(|w| !w.is_empty() && !is_generic(w))
        .map(str::to_owned)
        .collect()
}

pub fn is_cjk(text: &str) -> bool {
    text.chars().any(|c| c as u32 >= 0x3040)
}

/// A name without what a catalogue adds to it.
#[derive(Debug, Clone)]
pub struct Shorter {
    pub name: String,
    /// What was cut after a comma or in brackets. Each has to be a town or a region of the place:
    /// it may as well be a part of it, or what tells it from its neighbour.
    pub added: Vec<String>,
}

/// The name without what comes after a comma or in brackets, and without "and Gardens". Nothing if
/// it has no such thing, or if what is left names no place of its own.
pub fn without_additions(name: &str) -> Option<Shorter> {
    const MARKS: [char; 6] = ['(', ')', ',', '[', ']', ';'];
    let name = name.trim();
    let cut = name.find(['(', ',', '[']).unwrap_or(name.len());
    let (mut short, added) = name.split_at(cut);
    // "Rowan Castle (station)" is not the castle.
    if !kinds(added).is_subset(&kinds(short)) {
        return None;
    }
    // The last "and" if only kinds of place come after it.
    let joined = [
        " and ", " & ", " y ", " e ", " et ", " und ", " i ", " och ", " og ",
    ];
    let last = joined
        .iter()
        .filter_map(|j| Some((short.rfind(j)?, j.len())));
    if let Some((at, length)) = last.max()
        && distinctive(&short[at + length..]).is_empty()
        && !kinds(&short[at + length..]).is_empty()
        // The station and the hotel are other places, and not more of this one.
        && !is_neighbour(&kinds(&short[at + length..]), &BTreeSet::new())
    {
        short = &short[..at];
    }
    let short = short.trim();
    let added = added.split(MARKS).map(str::trim).filter(|t| !t.is_empty());
    (short != name && !distinctive(short).is_empty()).then(|| Shorter {
        name: short.to_owned(),
        added: added.map(str::to_owned).collect(),
    })
}

/// Whether two names are of one administrative area: "Hillshire" and "County of Hillshire".
pub fn same_area(a: &str, b: &str) -> bool {
    const OFFICES: &str = "province provincia provinz prowincja region regione regiao comarca county \
         comte condado district distrito distretto districte kreis landkreis department \
         departement departamento canton kanton cantone municipality municipio municipi comune \
         commune concelho freguesia gemeinde gmina powiat okres metropolitan";
    let words = |text: &str| -> Vec<String> {
        let text = fold(text);
        let words = text.split(' ').filter(|w| !w.is_empty());
        let plain = words.filter(|w| {
            let mut dropped = OFFICES.split_whitespace().chain(STOP.split(' '));
            !dropped.any(|no| no == *w)
        });
        plain.map(str::to_owned).collect()
    };
    let (own, other) = (words(a), words(b));
    fold(a) == fold(b) || !own.is_empty() && own == other
}

/// Gates and walls are part of a town, and "city" says of which kind they are.
const TOWN_WALLS: [&str; 4] = ["city gate", "town gate", "city wall", "town wall"];

/// Which kinds of place a name, type or short description mentions.
pub fn kinds(text: &str) -> BTreeSet<&'static str> {
    let mut folded = format!(" {} ", fold(text));
    for wall in TOWN_WALLS {
        folded = folded.replace(&format!(" {wall}s "), " tower ");
        folded = folded.replace(&format!(" {wall} "), " tower ");
    }
    let cjk = is_cjk(&folded);
    KINDS
        .iter()
        .filter(|(_, words)| {
            words.split_whitespace().any(|w| {
                if is_cjk(w) {
                    cjk && folded.contains(w)
                } else {
                    folded.split(' ').any(|part| part == w)
                }
            })
        })
        .flat_map(|(kind, _)| [*kind, if *kind == "land" { "nature" } else { *kind }])
        .collect()
}

/// Every word for these kinds, and the articles and prepositions that join names.
pub(crate) fn kind_words<'a>(of: &'a BTreeSet<&str>) -> impl Iterator<Item = &'static str> + 'a {
    let kinds = KINDS.iter().filter(|(kind, _)| of.contains(kind));
    kinds
        .flat_map(|(_, words)| words.split_whitespace())
        .chain(STOP.split_whitespace())
        .filter(|w| w.is_ascii() && w.len() > 1)
}

/// Something that borrows the name of the place: its station, a hotel, the village around it.
pub fn is_neighbour(found: &BTreeSet<&str>, wanted: &BTreeSet<&str>) -> bool {
    !found.is_empty() && found.iter().all(|k| NEIGHBOURS.contains(k)) && found.is_disjoint(wanted)
}

/// 3: the same name. 2: the same distinctive words. 0: neither.
pub fn name_score(wanted: &str, found: &str) -> u8 {
    let (a, b) = (fold(wanted), fold(found));
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    if a == b {
        return 3;
    }
    let (a, b) = (distinctive(wanted), distinctive(found));
    if !a.is_empty() && a == b { 2 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_across_articles_and_kinds_only() {
        for (a, b, score) in [
            ("Kōchi Castle", "Kochi castle", 3),
            ("Monastery of Varlaam", "Varlaam Monastery", 2),
            (
                "Santa Maria delle Grazie",
                "Chiesa di Santa Maria delle Grazie",
                2,
            ),
            ("Museo de Coca", "Castillo de Coca", 2),
            (
                "Santa Maria delle Grazie",
                "Santa Maria delle Grazie al Naviglio",
                0,
            ),
            ("Αρχαιολογικό Μουσείο", "ΑΡΧΑΙΟΛΟΓΙΚΟ ΜΟΥΣΕΙΟ", 3),
            ("Museum", "Castle", 0),
        ] {
            assert_eq!(name_score(a, b), score, "{a} / {b}");
        }
    }

    #[test]
    fn a_neighbour_is_accepted_only_when_asked_for() {
        let church = kinds("iglesia");
        assert!(is_neighbour(&kinds("metro station"), &church));
        assert!(!is_neighbour(&kinds("church"), &church));
        assert!(!is_neighbour(&kinds("village"), &kinds("pueblo")));
        assert!(!is_neighbour(&kinds("something else"), &church));
        assert!(kinds("清水寺").contains("worship"));
    }
}
