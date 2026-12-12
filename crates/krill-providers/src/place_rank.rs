//! Optional type hints refine web queries without changing the name used by geocoders.
use crate::engine::fold_basic;
use krill_core::SearchHit;

#[derive(Clone, Copy)]
pub(crate) struct Kind(&'static [&'static str]);

pub(crate) fn kind(value: Option<&str>) -> Option<Kind> {
    // First eight entries are search terms in en/es/it/pt/fr/de/ja/ca order.
    // Remaining entries only help recognise the type in existing text.
    let key = value?.trim().to_ascii_lowercase();
    Some(Kind(match key.as_str() {
        "cafe" | "food.cafe" => &[
            "cafe",
            "cafetería",
            "caffè",
            "café",
            "café",
            "Café",
            "カフェ",
            "cafeteria",
            "coffee",
            "bar",
        ],
        "restaurant" | "food" | "food.restaurant" | "food.japanese" | "food.italian"
        | "food.ramen" => &[
            "restaurant",
            "restaurante",
            "ristorante",
            "restaurante",
            "restaurant",
            "Restaurant",
            "グルメ",
            "restaurant",
            "trattoria",
            "menu",
            "pizza",
            "食べログ",
            "焼き鳥",
            "ラーメン",
            "居酒屋",
        ],
        "park" | "nature.park_garden" => &[
            "park", "parque", "parco", "parque", "parc", "Park", "公園", "parc", "gardens",
            "jardim", "giardini",
        ],
        "church" | "culture.church" => &[
            "church",
            "iglesia",
            "chiesa",
            "igreja",
            "église",
            "Kirche",
            "教会",
            "església",
            "chapel",
            "parish",
            "parroquia",
            "paróquia",
            "parrocchia",
            "ermita",
        ],
        "temple" | "culture.buddhist_temple" => &[
            "temple", "templo", "tempio", "templo", "temple", "Tempel", "寺", "temple",
        ],
        "museum" | "culture.museum" => &[
            "museum",
            "museo",
            "museo",
            "museu",
            "musée",
            "Museum",
            "博物館",
            "museu",
        ],
        "castle" | "attraction.castle" => &[
            "castle", "castillo", "castello", "castelo", "château", "Burg", "城", "castell",
        ],
        "beach" | "nature.beach" => &[
            "beach", "playa", "spiaggia", "praia", "plage", "Strand", "海岸", "platja",
        ],
        "mountain" | "nature.mountain" => &[
            "mountain", "montaña", "montagna", "montanha", "montagne", "Berg", "山", "muntanya",
            "monte", "peak",
        ],
        "venue" | "entertainment.venue" => &[
            "venue",
            "eventos",
            "eventi",
            "eventos",
            "événements",
            "Veranstaltungen",
            "イベント",
            "esdeveniments",
            "tickets",
            "concert",
            "theatre",
            "festival",
            "auditorio",
        ],
        _ => return None,
    }))
}
impl Kind {
    fn matches(self, text: &str) -> bool {
        let text = fold_basic(&text.to_lowercase());
        self.0.iter().any(|term| {
            let term = fold_basic(&term.to_lowercase());
            if term.chars().any(|c| c as u32 >= 0x3000) {
                text.contains(&term)
            } else {
                text.split(|c: char| !c.is_alphanumeric())
                    .any(|w| w == term)
            }
        })
    }
    pub fn refine(self, query: &mut String, lang: &str) {
        if self.matches(query) {
            return;
        }
        let Some(i) = ["en", "es", "it", "pt", "fr", "de", "ja", "ca"]
            .iter()
            .position(|&l| l == lang)
        else {
            return;
        };
        query.push(' ');
        query.push_str(self.0[i]);
    }
}

fn host(hit: &SearchHit, root: &str) -> bool {
    hit.domain
        .strip_suffix(root)
        .is_some_and(|p| p.is_empty() || p.ends_with('.'))
}
fn stub(hit: &SearchHit) -> bool {
    ["wikimedia.org", "wikidata.org", "openstreetmap.org"]
        .iter()
        .any(|s| host(hit, s))
}
fn evidence(h: &SearchHit) -> String {
    format!("{} {}", h.title, h.snippet)
}

pub(crate) fn has_page(hits: &[SearchHit], hint: Option<&str>) -> bool {
    let kind = kind(hint);
    hits.iter().any(|h| {
        h.entity_match >= 0.55
            && !stub(h)
            && !h.snippet.starts_with("OSM-verified Wikipedia link")
            && kind.is_none_or(|k| k.matches(&evidence(h)))
    })
}

pub(crate) fn rank(hits: &mut [SearchHit], hint: Option<&str>) {
    let kind = kind(hint);
    // Keep map facts and photos available. Prefer readable pages only when
    // there is a credible alternative for the same place.
    let has_web = hits
        .iter()
        .any(|h| h.entity_match >= 0.55 && !stub(h) && !host(h, "wikipedia.org"));
    for h in hits.iter_mut() {
        if has_web && host(h, "wikimedia.org") {
            h.score *= 0.48;
        }
        if h.entity_match < 0.55 || stub(h) {
            continue;
        }
        if kind.is_some_and(|k| k.matches(&evidence(h))) {
            h.score *= 1.35;
        }
        if h.place
            .as_ref()
            .and_then(|p| p.website.as_ref())
            .and_then(|w| url::Url::parse(w).ok())
            .is_some_and(|u| u.host_str() == Some(h.domain.as_str()))
        {
            h.score *= 1.25;
        }
        if has_web && host(h, "wikipedia.org") {
            h.score *= 0.88;
        }
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
}

/// A strong name match alone can still refer to a branch in another town.
pub(crate) fn missing_locality(hit: &SearchHit, towns: &[String]) -> bool {
    if towns.is_empty() || hit.place.as_ref().and_then(|p| p.distance_km).is_some() {
        return false;
    }
    let text = fold_basic(&format!("{} {} {}", hit.title, hit.snippet, hit.url).to_lowercase());
    !towns.iter().any(|town| {
        let name = fold_basic(&town.to_lowercase());
        text.contains(&name)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hit(domain: &str, title: &str) -> SearchHit {
        SearchHit {
            url: format!("https://{domain}/"),
            canonical_url: String::new(),
            domain: domain.into(),
            title: title.into(),
            snippet: String::new(),
            sources: vec![],
            published_at: None,
            score: 1.0,
            entity_match: 0.80,
            place: None,
        }
    }

    #[test]
    fn only_known_types_refine_queries_in_supported_languages() {
        let k = kind(Some("food.restaurant")).unwrap();
        let mut q = "Il Ponte Roma".to_string();
        k.refine(&mut q, "it");
        k.refine(&mut q, "it");
        assert_eq!(q, "Il Ponte Roma ristorante");
        k.refine(&mut q, "sv");
        assert_eq!(q, "Il Ponte Roma ristorante");
        assert!(kind(Some("unknown")).is_none());
        let mut ja = "つばき".to_owned();
        k.refine(&mut ja, "ja");
        assert_eq!(ja, "つばき グルメ");
    }

    #[test]
    fn homonyms_need_a_locality_check() {
        let mut h = hit("guide.example", "Pane e Acqua, Caserta");
        assert!(missing_locality(&h, &["Verona".into()]));
        assert!(!missing_locality(&h, &[]));
        h.snippet = "Ristorante a Verona".into();
        assert!(!missing_locality(&h, &["Verona".into()]));
    }

    #[test]
    fn retry_until_a_relevant_page_exists() {
        let mut hits = vec![
            hit("commons.wikimedia.org", "Restaurant"),
            hit("www.openstreetmap.org", "Restaurant"),
        ];
        assert!(!has_page(&hits, None));
        hits.push(hit("it.wikipedia.org", "Vecchio mulino"));
        assert!(has_page(&hits, None));
        assert!(!has_page(&hits, Some("restaurant")));
        hits.push(hit("guide.example", "Ristorante Al Mulino"));
        assert!(has_page(&hits, Some("restaurant")));
        rank(&mut hits, Some("restaurant"));
        assert_eq!(hits[0].domain, "guide.example");
        assert!(hits[1].score > hits.last().unwrap().score);
    }

    #[test]
    fn a_type_alone_cannot_validate_a_weak_match() {
        let mut hits = vec![hit("guide.example", "Ristorante Al Mulino")];
        hits[0].entity_match = 0.25;
        rank(&mut hits, Some("restaurant"));
        assert_eq!(hits[0].score, 1.0);
        assert!(!has_page(&hits, Some("restaurant")));
    }
}
