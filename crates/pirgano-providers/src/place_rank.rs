//! Optional type hints refine web queries without changing the name used by geocoders.
use crate::engine::fold_basic;
use pirgano_core::SearchHit;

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

pub(crate) fn within_radius(
    place: &pirgano_core::PlaceMetadata,
    near: pirgano_core::GeoNear,
) -> bool {
    if let (Some(lat), Some(lon)) = (place.lat, place.lon) {
        return (-90.0..=90.0).contains(&lat)
            && (-180.0..=180.0).contains(&lon)
            && near.contains(lat, lon);
    }
    place
        .distance_km
        .is_none_or(|d| (0.0..=near.clamped_radius_km()).contains(&d))
}

pub(crate) fn name_agrees(title: &str, queries: &[String], distinctive: &[String]) -> bool {
    let title = words(title);
    if title.chars().count() < 2 {
        return false;
    }
    if queries
        .iter()
        .any(|q| format!(" {} ", words(q)).contains(&format!(" {title} ")))
    {
        return true;
    }
    let tokens: Vec<_> = distinctive
        .iter()
        .filter(|w| w.chars().count() >= 2)
        .collect();
    let matched = tokens.iter().filter(|w| title.contains(w.as_str())).count();
    !tokens.is_empty() && matched * 3 >= tokens.len() * 2
}

/// Preserve one strong, nearby contact record in long result lists. It stays
/// on its own source URL. Never transfer details between similarly named venues.
pub(crate) fn retain_contact(hits: &mut [SearchHit], limit: usize) {
    if limit <= 3 || hits.len() <= limit {
        return;
    }
    let reliable = |h: &SearchHit| {
        h.entity_match >= 0.85
            && h.place.as_ref().is_some_and(|p| {
                p.distance_km.is_some_and(|d| (0.0..=0.3).contains(&d))
                    && (p.website.is_some() || p.opening_hours.is_some() || p.phone.is_some())
            })
    };
    if hits[..limit].iter().any(reliable) {
        return;
    }
    if let Some(i) = hits[limit..].iter().position(reliable) {
        hits[limit - 1..=limit + i].rotate_right(1);
    }
}

fn words(text: &str) -> String {
    let folded = fold_basic(&text.to_lowercase());
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A strong name match alone can still refer to a branch in another town.
/// Match whole words in Latin names (Roma vs Romania), including URL slugs.
pub(crate) fn missing_locality(hit: &SearchHit, towns: &[String]) -> bool {
    if towns.is_empty()
        || hit
            .place
            .as_ref()
            .and_then(|p| p.distance_km)
            .is_some_and(|d| d >= 0.0 && d.is_finite())
    {
        return false;
    }
    let url = percent_encoding::percent_decode_str(&hit.url).decode_utf8_lossy();
    let fields =
        [&hit.title[..], &hit.snippet[..], url.as_ref()].map(|s| format!(" {} ", words(s)));
    !towns.iter().any(|town| {
        let name = words(town);
        if name.is_empty() {
            return false;
        }
        let needle = if name
            .chars()
            .any(|c| matches!(c,'一'..='鿿'|'ぁ'..='ヿ'|'가'..='힣'))
        {
            name
        } else {
            format!(" {name} ")
        };
        fields.iter().any(|s| s.contains(&needle))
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
            social: None,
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
    fn exact_town_or_url_slug_but_not_substrings() {
        let mut h = hit("example.org", "A trip across Romania");
        assert!(missing_locality(&h, &["Roma".into()]));
        h.url = "https://example.org/cafes/S%C3%A3o-Paulo".into();
        assert!(!missing_locality(&h, &["São Paulo".into()]));
        h.title = "松戸市のお店".into();
        assert!(!missing_locality(&h, &["松戸市".into()]));
    }

    #[test]
    fn contradictory_coordinates_beat_a_claimed_distance() {
        let anchor = pirgano_core::GeoNear {
            lat: 41.9,
            lon: 12.5,
            radius_km: 2.,
        };
        let mut p = pirgano_core::PlaceMetadata {
            lat: Some(45.),
            lon: Some(12.5),
            distance_km: Some(0.01),
            ..Default::default()
        };
        assert!(!within_radius(&p, anchor));
        p.lat = Some(41.9001);
        assert!(within_radius(&p, anchor));
        p.lat = None;
        p.distance_km = Some(3.);
        assert!(!within_radius(&p, anchor));
    }

    #[test]
    fn reserve_only_a_strong_nearby_record_and_keep_the_top_three() {
        let mut hits = (0..6)
            .map(|i| hit("example.org", &i.to_string()))
            .collect::<Vec<_>>();
        hits[5].place = Some(pirgano_core::PlaceMetadata {
            distance_km: Some(0.02),
            phone: Some("123".into()),
            ..Default::default()
        });
        retain_contact(&mut hits, 4);
        assert_eq!(hits[3].title, "3");
        hits[5].entity_match = 0.93;
        retain_contact(&mut hits, 3);
        assert_eq!(hits[2].title, "2");
        retain_contact(&mut hits, 4);
        assert_eq!(
            hits.iter()
                .take(4)
                .map(|h| h.title.as_str())
                .collect::<Vec<_>>(),
            ["0", "1", "2", "5"]
        );
    }

    #[test]
    fn nearby_partial_names_are_not_promoted_as_contacts() {
        let q = ["Parroquia San Juan Bautista Valladolid".into()];
        let terms = ["juan".into(), "bautista".into()];
        assert!(!name_agrees("Centro de Vida Activa San Juan", &q, &terms));
        assert!(name_agrees("Iglesia de San Juan Bautista", &q, &terms));
        assert!(name_agrees(
            "Alhambra",
            &["Alhambra Restaurante Tetería".into()],
            &[]
        ));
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
