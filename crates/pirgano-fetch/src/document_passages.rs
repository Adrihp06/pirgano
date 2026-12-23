//! Choose which passage to show for a facet. Selection only: a passage that
//! scores well here is still unverified.
use pirgano_core::document_geography::normalize;

/// What a caller asks for when its own words ask for an address or a history.
/// The caller cannot list every way in which a publisher writes them.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Address,
    History,
    Other,
}

const EVENTS: &[&str] = &[
    "founded",
    "established",
    "opened",
    "built",
    "constructed",
    "inaugurated",
    "completed",
    "fundado",
    "fundada",
    "fundo",
    "inaugurado",
    "inaugurada",
    "inauguro",
    "construido",
    "construida",
    "construyo",
    "abrio",
    "creado",
    "creada",
    "fonde",
    "fondee",
    "inaugure",
    "inauguree",
    "construit",
    "construite",
    "ouvert",
    "ouverte",
    "cree",
    "creee",
];
const ADDRESS_LABELS: &[&str] = &[
    "address",
    "location",
    "direccion",
    "ubicacion",
    "domicilio",
    "adresse",
    "localisation",
    "situation",
];
const LOCATED: &[&str] = &[
    "located",
    "situated",
    "situado",
    "situada",
    "ubicado",
    "ubicada",
    "encuentra",
    "situe",
    "situee",
    "trouve",
];
const STREETS: &[&str] = &[
    "street",
    "road",
    "avenue",
    "lane",
    "square",
    "boulevard",
    "drive",
    "st",
    "rd",
    "ave",
    "calle",
    "c",
    "plaza",
    "avenida",
    "avda",
    "av",
    "paseo",
    "rue",
    "place",
    "quai",
    "allee",
    "rua",
];

fn number(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_digit())
}

fn year(word: &str) -> bool {
    word.len() == 4 && matches!(word.parse::<u16>(), Ok(1000..=2099))
}

impl Kind {
    pub(crate) fn of(facet: &str, terms: &[String]) -> Self {
        let asks = |list: &[&str]| {
            std::iter::once(facet)
                .chain(terms.iter().map(String::as_str))
                .any(|term| list.contains(&normalize(term).as_str()))
        };
        let sources = std::iter::once(facet)
            .chain(terms.iter().map(String::as_str))
            .any(auxiliary_heading);
        if facet == "locality" || sources {
            Self::Other
        } else if asks(&["address", "direccion", "adresse"]) {
            Self::Address
        } else if asks(&["history", "historia", "histoire"]) {
            Self::History
        } else {
            Self::Other
        }
    }

    pub(crate) fn score(self, excerpt: &str, name: Option<&str>) -> usize {
        if self == Self::Other {
            return 0;
        }
        let text = normalize(excerpt);
        let words: Vec<&str> = text.split(' ').collect();
        let direct = match self {
            // A category or a menu entry only points to another page.
            Self::History if whole_link(excerpt) => 0,
            Self::History => {
                let event = words.iter().any(|w| EVENTS.contains(w));
                let dated = words.iter().any(|w| year(w));
                match (event, dated) {
                    (true, true) => 8,
                    (true, false) => 2,
                    _ => 0,
                }
            }
            _ => {
                // "12 High Street", "Calle Mayor 3", "Rue X, 82000 Town"
                let near = |i: usize| {
                    words[i.saturating_sub(4)..(i + 6).min(words.len())]
                        .iter()
                        .any(|w| number(w) && !year(w))
                };
                let street = words
                    .iter()
                    .enumerate()
                    .any(|(i, w)| STREETS.contains(w) && near(i));
                let label = ADDRESS_LABELS.contains(&words[0]) && words.len() > 2;
                let stated = words.iter().any(|w| LOCATED.contains(w));
                6 * usize::from(street) + 4 * usize::from(label || stated)
            }
        };
        // Among passages that answer, prefer one that names the venue.
        let named = direct > 0
            && name.is_some_and(|name| {
                format!(" {text} ").contains(&format!(" {} ", normalize(name)))
            });
        direct + 6 * usize::from(named)
    }
}

fn whole_link(line: &str) -> bool {
    let line = line.trim_start_matches(['-', '*', ' ']).trim_end();
    line.starts_with('[') && line.ends_with(')') && line.matches("](").count() == 1
}

/// Lines that hold no statement about the page's subject: bibliography
/// entries, the rest of a linked card and rows made of links.
pub(crate) fn auxiliary(line: &str) -> bool {
    let start =
        line.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ' ' | '-' | '*'));
    if start.starts_with("[↑]") || start.starts_with('↑') || start.starts_with("](") {
        return true;
    }
    let links = line.matches("](").count();
    if links < 3 {
        return false;
    }
    let mut outside = 0;
    let mut depth = 0i32;
    for word in line.split_whitespace() {
        depth += word.matches('[').count() as i32;
        if depth <= 0 && word.chars().any(char::is_alphabetic) {
            outside += 1;
        }
        depth = (depth - word.matches(']').count() as i32).max(0);
    }
    outside < 2 * links
}

/// Sections about sources and other pages.
pub(crate) fn auxiliary_heading(heading: &str) -> bool {
    matches!(
        normalize(heading).as_str(),
        "references"
            | "notes"
            | "sources"
            | "bibliography"
            | "fuentes"
            | "external links"
            | "see also"
            | "further reading"
            | "referencias"
            | "notas"
            | "enlaces externos"
            | "vease tambien"
            | "bibliografia"
            | "references et notes"
            | "notes et references"
            | "liens externes"
            | "voir aussi"
            | "bibliographie"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_passage_that_answers_outranks_one_that_repeats_a_word() {
        let history = Kind::of("history", &["founded".into()]);
        let score = |text| history.score(text, Some("Orchid Library"));
        assert!(
            score("Orchid Library was built from 1493 to 1517.") > score("It was built in 1901.")
        );
        assert!(score("It was built in 1901.") > score("The history room is open."));
        let address = Kind::of("a", &["dirección".into()]);
        let score = |text| address.score(text, None);
        assert!(score("| Location | Calle 11 # 4-41 Bogotá |") > score("Calle Mayor 3, Madrid"));
        assert!(
            score("19, Rue de la Paix 82000 Montauban")
                > score("Salon in the Rue des Moulins (1894)")
        );
        let score = |text| address.score(text, Some("Fondation Bemberg"));
        assert!(
            score("La Fondation Bemberg se trouve place d’Assézat, à Toulouse.")
                > score("Quatre stations : 15 Place Etienne Esquirol, 122 quai de Tounis")
        );
        assert!(Kind::of("details", &["collection".into()]) == Kind::Other);
    }

    #[test]
    fn sources_and_link_rows_are_not_passages() {
        assert!(auxiliary(
            "12. [↑](#cite) \"History of the castle\". Retrieved 2026."
        ));
        assert!(auxiliary("](/hotels/x)$$ | 215 Charles St. The old jail"));
        assert!(auxiliary(
            "Attraction [Marine Park](/a) Attraction [San Vitale](/b) Attraction [St Stephen](/c)"
        ));
        assert!(!auxiliary(
            "The [library](/a) in [Kenton](/b), [Kent](/c), was built for the town in 1901 by its readers."
        ));
        assert!(auxiliary_heading("External links") && !auxiliary_heading("History"));
        assert!(!auxiliary("1. Orchid Library opened in 1901."));
    }
}
