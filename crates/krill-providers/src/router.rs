use krill_core::{Freshness, SearchCategory};

const NEWS_HINTS: &[&str] = &[
    "news",
    "today",
    "latest",
    "breaking",
    "yesterday",
    "this week",
    "noticias",
    "hoy",
    "última hora",
    "actualidad",
    "reciente",
    "2025",
    "2026",
    "election",
    "elecciones",
    "war",
    "crisis",
    "announcement",
];

const ACADEMIC_HINTS: &[&str] = &[
    "paper",
    "study",
    "arxiv",
    "pubmed",
    "clinical",
    "trial",
    "theorem",
    "meta-analysis",
    "metaanálisis",
    "meta-análisis",
    "systematic review",
    "revisión sistemática",
    "literature review",
    "cohort",
    "randomized",
    "randomised",
    "aleatorizado",
    "preprint",
    "peer-reviewed",
    "doi",
    "journal",
    "estudio",
    "artículo científico",
    "investigación",
    "benchmark",
    "biology",
    "physics",
    "medicine",
    "medicina",
    "tratamiento",
    "algorithm",
    "neural",
    "transformer",
    "quantum",
    "cuántica",
    "cuántico",
    "crispr",
    "genética",
    "genético",
    "terapia",
    "ensayo",
    "ensayos",
    "clínico",
    "clínicos",
    "fusión",
    "fusion",
    "vacuna",
    "vaccine",
    "mrna",
    "modernbert",
    "model2vec",
    "rerank",
    "reranking",
    "rag",
];

const TECH_HINTS: &[&str] = &[
    "rust",
    "python",
    "typescript",
    "javascript",
    "linux",
    "docker",
    "kubernetes",
    "api",
    "sdk",
    "crate",
    "github",
    "compiler",
    "database",
    "sql",
    "postgres",
    "http",
    "mcp",
    "llm",
    "onnx",
    "cve",
    "bug",
    "error",
    "framework",
    "library",
    "react",
    "nextjs",
    "wasm",
    "agent",
    "agente",
    "agentes",
    "protocol",
    "model context",
    "rerank",
    "reranking",
    "embedding",
    "rmcp",
    "rag",
    "modernbert",
    "model2vec",
];

const TRAVEL_HINTS: &[&str] = &[
    "travel",
    "viaje",
    "viajar",
    "trip",
    "itinerary",
    "itinerario",
    "ruta",
    "hotel",
    "hostel",
    "flight",
    "vuelo",
    "train",
    "tren",
    "shinkansen",
    "jr pass",
    "rail pass",
    "metro",
    "airport",
    "aeropuerto",
    "kyoto",
    "tokyo",
    "osaka",
    "hakone",
    "madrid",
    "barcelona",
    "paris",
    "rome",
    "roma",
    "london",
    "londres",
    "lisbon",
    "lisboa",
    "onsen",
    "que ver",
    "qué ver",
    "things to do",
    "visitar",
    "turismo",
    "tourism",
    "restaurant",
    "restaurante",
    "barrio",
    "district",
    "museum",
    "museo",
    "beach",
    "playa",
];

const PLACE_HINTS: &[&str] = &[
    "parque",
    "parco",
    "park",
    "monumento",
    "monument",
    "cafe",
    "café",
    "caffe",
    "caffè",
    "coffee",
    "roastery",
    "plaza",
    "piazza",
    "iglesia",
    "església",
    "esglesia",
    "chiesa",
    "church",
    "parrocchia",
    "parroquia",
    "castillo",
    "castle",
    "rocca",
    "torre",
    "mirador",
    "mercado",
    "market",
    "restaurante",
    "restaurant",
    "trattoria",
    "pizzeria",
    "gelateria",
    "bakery",
    "panadería",
    "bar ",
    "pub ",
    "taverna",
    "bistro",
    "osteria",
    "teatro",
    "theater",
    "stadium",
    "estadio",
    "jardín",
    "jardin",
    "garden",
    "biblioteca",
    "shrine",
    "templo",
    "temple",
    "cathedral",
    "catedral",
    "basilica",
    "basílica",
    "santuario",
    "palacio",
    "palazzo",
    "casa ",
    "villa ",
    "calle ",
    "carrer ",
    "via ",
    "avenida ",
    "spiaggia",
    "playa",
    "museo",
    "museum",
    "galería",
    "gallery",
    "horario",
    "opening hours",
    "dirección",
    "address",
    "españa",
    "espana",
    "spain",
    "italia",
    "italy",
    "france",
    "francia",
    "portugal",
    "germany",
    "alemania",
    "greece",
    "grecia",
    "japan",
    "japón",
    "mexico",
    "méxico",
    "argentina",
    "colombia",
    "netherlands",
    "switzerland",
    "austria",
];

const WEB_DEV_HINTS: &[&str] = &[
    "javascript",
    "typescript",
    "css",
    "html",
    "dom",
    "fetch",
    "http",
    "cors",
    "websocket",
    "webgpu",
    "wasm",
    "webassembly",
    "browser",
    "cookie",
    "headers",
    "csp",
    "service worker",
    "abortsignal",
    "promise",
    "async",
    "svg",
    "canvas",
    "aria",
    "flexbox",
    "grid",
    "mdn",
    "react",
    "nextjs",
    "svelte",
    "vue",
];

const DISCUSSION_HINTS: &[&str] = &[
    "review",
    "reviews",
    "opinion",
    "opinions",
    "opinión",
    "opiniones",
    "foro",
    "forum",
    "worth it",
    "merece la pena",
    "recomiendan",
    "recommend",
    "alternatives",
    "alternativas",
    "experience",
    "experiencia",
    "vs ",
    "compare",
    "comparativa",
    "issue",
    "error",
    "bug",
];

/// Choose the optimal orthogonal subset of providers for a query so we stay fast and
/// respect rate limits without duplicating coverage.
///
/// `web_routes` are the web engines add-on providers for this category (`web_engines` in rotate
/// mode, the per-engine names of the category pool in `all` mode; see
/// `WebEnginesConfig::routed_providers`). They take the `web_engines` slot of each category list.
pub fn route_providers(
    queries: &[String],
    category: SearchCategory,
    freshness: Freshness,
    explicit: &[String],
    exclude: &[String],
    available: &[&str],
    web_routes: &[&str],
) -> Vec<String> {
    let excluded: std::collections::HashSet<String> =
        exclude.iter().map(|s| s.to_ascii_lowercase()).collect();

    if !explicit.is_empty() {
        return explicit
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .filter(|s| available.contains(&s.as_str()) && !excluded.contains(s))
            .collect();
    }

    let joined_all = queries.join(" ").to_ascii_lowercase();
    let is_web_dev = WEB_DEV_HINTS.iter().any(|h| joined_all.contains(h));

    let wanted: Vec<&str> = match category {
        SearchCategory::All => available.to_vec(),
        SearchCategory::General => {
            vec![
                "gemini_search",
                "ourrs",
                "wikidata",
                "wikipedia",
                "bluesky",
                // No archive_org, openlibrary, wikinews or rss: together 7 of 200 top-10 places on
                // 20 general queries, for ~30 extra requests per search (bench 2026-12-11).
                // No mastodon or lemmy: 0 of their 250 candidates graded useful on 80 general
                // queries, and dropping them left DCG@10 unchanged (replay 2026-12-11).
                // `news`, `academic` and `travel` keep them.
                "marginalia",
                // Open index with a public API: +0.7 DCG@10 on general queries (bench 2026-12-11).
                "mwmbl",
                "web_engines",
            ]
        }
        SearchCategory::News => vec![
            "web_engines",
            "gemini_search",
            "rss",
            "bluesky",
            "mastodon",
            "hackernews",
            "lobsters",
            "ourrs",
            "lemmy",
            "gdelt",
            "wikipedia",
        ],
        SearchCategory::Academic => vec![
            "openalex",
            "arxiv",
            "crossref",
            "doaj",
            "clinicaltrials",
            "datacite",
            "europepmc",
            "huggingface",
            "ietf",
            "openlibrary",
            "archive_org",
            "ourrs",
            "wikidata",
            "wikipedia",
            "marginalia",
        ],
        SearchCategory::Tech => {
            let mut p = vec![
                "github",
                "hackernews",
                "lobsters",
                "packages",
                "osv",
                "ietf",
                "huggingface",
                "stackexchange",
                "discourse",
                "devto",
                "lemmy",
                "bluesky",
                "mastodon",
                "ourrs",
                "ourrs_conversations",
                "openalex",
                "arxiv",
                "rss",
                "marginalia",
                "mwmbl",
                "wikipedia",
                "web_engines",
            ];
            if is_web_dev {
                p.insert(0, "mdn");
            }
            p
        }
        SearchCategory::Travel => vec![
            "gemini_search",
            "ourrs",
            "wikivoyage",
            "osm",
            "wikidata",
            "heritage",
            "stackexchange",
            "lemmy",
            "bluesky",
            "discourse",
            "ourrs_conversations",
            "archive_org",
            "openlibrary",
            "japan_search",
            "hotpepper",
            "wikipedia",
            "marginalia",
            "mwmbl",
            "web_engines",
        ],
        SearchCategory::Places => vec![
            "gemini_search",
            "ourrs",
            "osm",
            "wikidata",
            "heritage",
            // No wikivoyage: city guides, not venue pages (1 useful URL in 240 place searches,
            // bench 2026-12-10). `travel` keeps it; request it with `providers` if needed.
            "wikipedia",
            "japan_search",
            "hotpepper",
            "marginalia",
            "web_engines",
        ],
        SearchCategory::Auto => {
            let joined = &joined_all;
            let mut picks: Vec<&str> = Vec::new();

            let is_place = PLACE_HINTS.iter().any(|h| joined.contains(h));
            let is_travel = TRAVEL_HINTS.iter().any(|h| joined.contains(h));
            let is_news =
                freshness != Freshness::Any || NEWS_HINTS.iter().any(|h| joined.contains(h));
            let is_academic = ACADEMIC_HINTS.iter().any(|h| joined.contains(h));
            let is_tech = TECH_HINTS.iter().any(|h| joined.contains(h)) || is_web_dev;
            let is_discussion = DISCUSSION_HINTS.iter().any(|h| joined.contains(h));

            // Always include Gemini Grounding (when API key is configured) + open web index (OURRS)
            picks.push("gemini_search");
            picks.push("ourrs");
            if is_place {
                picks.push("osm");
                picks.push("heritage");
                picks.push("japan_search");
                picks.push("hotpepper");
            }
            if is_travel || is_place {
                picks.push("wikivoyage");
            }
            picks.push("wikidata");
            picks.push("wikipedia");
            picks.push("bluesky");
            picks.push("marginalia");
            // Mwmbl helps general, tech and travel queries but not place or paper lookups.
            if !is_place && !(is_academic && !is_tech) {
                picks.push("mwmbl");
            }
            picks.push("web_engines");

            if is_web_dev {
                picks.push("mdn");
            }
            if (is_travel || is_tech) && !is_place {
                picks.push("stackexchange");
            }
            if (is_discussion || is_tech || is_travel) && !is_place {
                picks.push("lemmy");
                picks.push("discourse");
                picks.push("ourrs_conversations");
            }
            if is_news && !is_place {
                picks.push("rss");
                picks.push("mastodon");
                picks.push("lobsters");
                picks.push("gdelt");
            }
            if is_academic && !is_place {
                picks.push("openalex");
                picks.push("arxiv");
                picks.extend([
                    "crossref",
                    "doaj",
                    "clinicaltrials",
                    "datacite",
                    "europepmc",
                ]);
                picks.push("huggingface");
                picks.push("archive_org");
            }
            if is_tech && !is_place {
                picks.push("github");
                picks.push("hackernews");
                picks.push("lobsters");
                picks.push("packages");
                picks.push("osv");
                picks.push("ietf");
                picks.push("huggingface");
                picks.push("devto");
                picks.push("mastodon");
                picks.push("openalex");
                picks.push("arxiv");
                picks.push("rss");
            }

            // No breadth fallback for queries without a signal: openalex, archive_org, openlibrary,
            // lemmy and rss sent "what to pack for Iceland in October" to bird papers, and
            // dropping them changed DCG@10 by +0.01 for five fewer requests (bench 2026-12-11).
            picks
        }
    };

    const BUILTIN_PROVIDERS: &[&str] = &[
        "ourrs",
        "ourrs_conversations",
        "marginalia",
        "wikidata",
        "wikipedia",
        "wikivoyage",
        "wikinews",
        "osm",
        "stackexchange",
        "mdn",
        "github",
        "gdelt",
        "openalex",
        "arxiv",
        "crossref",
        "doaj",
        "clinicaltrials",
        "datacite",
        "europepmc",
        "huggingface",
        "ietf",
        "osv",
        "packages",
        "openlibrary",
        "hackernews",
        "lobsters",
        "rss",
        "lemmy",
        "discourse",
        "bluesky",
        "mastodon",
        "devto",
        "archive_org",
        "heritage",
        "domain_probe",
        "gemini_search",
        "japan_search",
        "hotpepper",
        "duckduckgo",
        "bing",
        "mwmbl",
        "seznam",
        "rightdao",
        "web_engines",
    ];

    let mut out = Vec::new();
    let expanded = wanted.into_iter().flat_map(|p| {
        if p == "web_engines" && category != SearchCategory::All {
            web_routes.to_vec()
        } else {
            vec![p]
        }
    });
    for p in expanded {
        if available.contains(&p) && !excluded.contains(p) && !out.iter().any(|x| x == p) {
            out.push(p.to_string());
        }
    }
    // Always include user-configured HTTP plugins (they filter themselves by category).
    for &p in available {
        if !BUILTIN_PROVIDERS.contains(&p) && !excluded.contains(p) && !out.iter().any(|x| x == p) {
            out.push(p.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_academic_sources_stay_out_of_unrelated_searches() {
        let names = ["doaj", "clinicaltrials", "datacite", "europepmc"];
        assert_eq!(
            route(SearchCategory::Academic, "asthma", &names, &[]),
            names
        );
        assert_eq!(
            route(SearchCategory::Auto, "ensayo clínico", &names, &[]),
            names
        );
        assert!(route(SearchCategory::Auto, "Madrid", &names, &[]).is_empty());
        assert!(route(SearchCategory::General, "trial", &names, &[]).is_empty());
    }
    #[test]
    fn routes_news_and_academic_appropriately() {
        let avail = [
            "ourrs",
            "marginalia",
            "wikipedia",
            "wikivoyage",
            "osm",
            "gdelt",
            "rss",
            "openalex",
            "hackernews",
        ];
        let news = route_providers(
            &["noticias hoy economía europea".into()],
            SearchCategory::Auto,
            Freshness::Any,
            &[],
            &[],
            &avail,
            &[],
        );
        assert!(news.contains(&"gdelt".to_string()));
        assert!(news.contains(&"rss".to_string()));

        let acad = route_providers(
            &["clinical trial meta-analysis medicine".into()],
            SearchCategory::Auto,
            Freshness::Any,
            &[],
            &[],
            &avail,
            &[],
        );
        assert!(acad.contains(&"openalex".to_string()));

        let place = route_providers(
            &["Hola Coffee Roastery Madrid".into()],
            SearchCategory::Auto,
            Freshness::Any,
            &[],
            &["openalex".into(), "rss".into()],
            &avail,
            &[],
        );
        assert!(place.contains(&"osm".to_string()));
        assert!(!place.contains(&"openalex".to_string()));
        assert!(!place.contains(&"rss".to_string()));
    }

    fn route(category: SearchCategory, query: &str, avail: &[&str], web: &[&str]) -> Vec<String> {
        route_providers(
            &[query.into()],
            category,
            Freshness::Any,
            &[],
            &[],
            avail,
            web,
        )
    }

    #[test]
    fn places_routes_web_engines_and_keeps_structured_providers() {
        let avail = ["osm", "wikidata", "heritage", "wikipedia", "web_engines"];
        let places = route(
            SearchCategory::Places,
            "Albarracín",
            &avail,
            &["web_engines"],
        );
        assert_eq!(
            places,
            vec!["osm", "wikidata", "heritage", "wikipedia", "web_engines"]
        );

        // `all` mode: the per-engine names of the places pool fill the slot.
        let avail_all = [
            "osm",
            "wikidata",
            "heritage",
            "duckduckgo",
            "bing",
            "rightdao",
            "mwmbl",
        ];
        let places = route(
            SearchCategory::Places,
            "Albarracín",
            &avail_all,
            &["duckduckgo", "rightdao"],
        );
        assert_eq!(
            places,
            vec!["osm", "wikidata", "heritage", "duckduckgo", "rightdao"]
        );
    }

    #[test]
    fn web_slot_follows_the_given_routes() {
        let avail = [
            "wikipedia",
            "duckduckgo",
            "bing",
            "mwmbl",
            "rightdao",
            "seznam",
        ];
        // No routes (add-on off or empty pool): no pooled engine is routed even if registered.
        // Mwmbl is a standalone provider, routed by the category lists.
        let general = route(SearchCategory::General, "x", &avail, &[]);
        assert_eq!(general, vec!["wikipedia", "mwmbl"]);
        let tech = route(
            SearchCategory::Tech,
            "rust",
            &avail,
            &["duckduckgo", "rightdao"],
        );
        assert_eq!(tech, vec!["mwmbl", "wikipedia", "duckduckgo", "rightdao"]);
        // Category `all` takes every available provider regardless of routes.
        let all = route(SearchCategory::All, "x", &avail, &[]);
        assert_eq!(all.len(), avail.len());
        // Academic has no web slot.
        let acad = route(SearchCategory::Academic, "x", &avail, &["web_engines"]);
        assert_eq!(acad, vec!["wikipedia"]);
    }
}
