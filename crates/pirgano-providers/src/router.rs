use pirgano_core::{Freshness, SearchCategory};

/// Social providers maintain shorter per-source caches and an on-demand index.
pub(crate) fn requests_social(providers: &[String]) -> bool {
    providers.iter().any(|p| {
        matches!(
            p.to_ascii_lowercase().as_str(),
            "social" | "social_local" | "youtube" | "tiktok" | "instagram" | "reddit"
        )
    })
}

pub(crate) fn requests_scoped(providers: &[String]) -> bool {
    providers.iter().any(|p| {
        p.eq_ignore_ascii_case("people")
            || p.eq_ignore_ascii_case("pages")
            || p.eq_ignore_ascii_case("discussions")
    })
}
const NEWS_HINTS: &[&str] = &[
    "news",
    "today",
    "latest",
    "breaking",
    "yesterday",
    "this week",
    "election",
    "elections",
    "war",
    "crisis",
    "announcement",
    "noticias",
    "noticia",
    "hoy",
    "ultima hora",
    "ultimas noticias",
    "actualidad",
    "reciente",
    "elecciones",
    "guerra",
    "anuncio",
    "notizie",
    "notizia",
    "oggi",
    "ultima ora",
    "ultim ora",
    "ultime notizie",
    "attualita",
    "elezioni",
    "annuncio",
    "actualite",
    "actualites",
    "aujourd hui",
    "derniere heure",
    "dernieres nouvelles",
    "nouvelles",
    "recent",
    "recente",
    "guerre",
    "annonce",
    "nachrichten",
    "nachricht",
    "heute",
    "aktuell",
    "aktuelle",
    "neueste",
    "eilmeldung",
    "meldung",
    "wahl",
    "wahlen",
    "krieg",
    "krise",
    "ankundigung",
    "hoje",
    "atualidade",
    "atualidades",
    "eleicoes",
    "eleicao",
    "crise",
    "2025",
    "2026",
];

const ACADEMIC_HINTS: &[&str] = &[
    "paper",
    "study",
    "arxiv",
    "pubmed",
    "clinical",
    "trial",
    "trials",
    "theorem",
    "meta analysis",
    "systematic review",
    "literature review",
    "cohort",
    "randomized",
    "randomised",
    "preprint",
    "peer reviewed",
    "peer review",
    "doi",
    "journal",
    "benchmark",
    "biology",
    "physics",
    "medicine",
    "algorithm",
    "neural",
    "transformer",
    "quantum",
    "crispr",
    "vaccine",
    "mrna",
    "modernbert",
    "model2vec",
    "rerank",
    "reranking",
    "rag",
    "estudio",
    "estudios",
    "articulo cientifico",
    "investigacion",
    "meta analisis",
    "metaanalisis",
    "revision sistematica",
    "revision de literatura",
    "aleatorizado",
    "cuantica",
    "cuantico",
    "genetica",
    "genetico",
    "terapia",
    "ensayo",
    "ensayos",
    "clinico",
    "clinicos",
    "fusion",
    "vacuna",
    "tratamiento",
    "studi",
    "studio clinico",
    "studio scientifico",
    "studio randomizzato",
    "ricerca",
    "articolo scientifico",
    "rassegna sistematica",
    "revisione sistematica",
    "sperimentazione",
    "sperimentale",
    "rivista",
    "pubblicazione",
    "dottorato",
    "tesi di laurea",
    "clinica",
    "vaccino",
    "etude",
    "etudes",
    "recherche",
    "article scientifique",
    "revue systematique",
    "essai clinique",
    "essai randomise",
    "revue de litterature",
    "prepublication",
    "evaluation par les pairs",
    "these de doctorat",
    "traitement",
    "vaccin",
    "genetique",
    "randomise",
    "randomisee",
    "studie",
    "studien",
    "forschung",
    "wissenschaftliche arbeit",
    "systematische ubersicht",
    "klinische studie",
    "literaturubersicht",
    "begutachtet",
    "zeitschrift",
    "behandlung",
    "impfstoff",
    "genetik",
    "randomisiert",
    "untersuchung",
    "estudo",
    "estudos",
    "pesquisa",
    "artigo cientifico",
    "revisao sistematica",
    "ensaio clinico",
    "revisao de literatura",
    "pre print",
    "revisao por pares",
    "periodico",
    "tese de doutorado",
    "dissertacao",
    "tratamento",
    "vacina",
    "randomizado",
    "medicina",
];

const TECH_HINTS: &[&str] = &[
    "rust",
    "python",
    "typescript",
    "javascript",
    "js",
    "linux",
    "docker",
    "kubernetes",
    "api",
    "apis",
    "sdk",
    "crate",
    "crates",
    "github",
    "compiler",
    "database",
    "sql",
    "mysql",
    "sqlite",
    "postgres",
    "postgresql",
    "mariadb",
    "nosql",
    "http",
    "mcp",
    "llm",
    "onnx",
    "cve",
    "bug",
    "error",
    "framework",
    "library",
    "libraries",
    "react",
    "nextjs",
    "nodejs",
    "deno",
    "golang",
    "wasm",
    "agent",
    "protocol",
    "model context",
    "rerank",
    "reranking",
    "embedding",
    "rmcp",
    "rag",
    "modernbert",
    "model2vec",
    "programacion",
    "lenguaje de programacion",
    "desarrollo",
    "biblioteca",
    "compilador",
    "base de datos",
    "informatica",
    "algoritmo",
    "agente",
    "agentes",
    "programmazione",
    "linguaggio di programmazione",
    "linguaggio",
    "sviluppo",
    "errore",
    "libreria",
    "compilatore",
    "base di dati",
    "programmation",
    "langage de programmation",
    "langage",
    "developpement",
    "erreur",
    "bibliotheque",
    "compilateur",
    "base de donnees",
    "informatique",
    "algorithme",
    "programmierung",
    "programmiersprache",
    "entwicklung",
    "fehler",
    "bibliothek",
    "datenbank",
    "schnittstelle",
    "algorithmus",
    "programacao",
    "linguagem de programacao",
    "linguagem",
    "desenvolvimento",
    "erro",
    "banco de dados",
    "git",
    "kubectl",
    "redis",
    "k8s",
    "python3",
];

const TRAVEL_HINTS: &[&str] = &[
    "travel",
    "trip",
    "itinerary",
    "flight",
    "rail pass",
    "jr pass",
    "shinkansen",
    "onsen",
    "things to do",
    "tourism",
    "restaurant",
    "district",
    "museum",
    "beach",
    "vacation",
    "holiday",
    "sightseeing",
    "lodging",
    "viaje",
    "viajes",
    "viajar",
    "itinerario",
    "ruta",
    "vuelo",
    "tren",
    "aeropuerto",
    "alojamiento",
    "billete",
    "que ver",
    "que hacer",
    "visitar",
    "turismo",
    "restaurante",
    "barrio",
    "museo",
    "playa",
    "viaggio",
    "viaggi",
    "viaggiare",
    "volo",
    "voli",
    "treno",
    "treni",
    "aeroporto",
    "albergo",
    "alloggio",
    "biglietto",
    "cosa vedere",
    "da vedere",
    "voyage",
    "voyages",
    "voyager",
    "itineraire",
    "vol",
    "vols",
    "train",
    "gare",
    "aeroport",
    "hotel",
    "billet",
    "billets",
    "que voir",
    "a voir",
    "sejour",
    "hebergement",
    "excursion",
    "reise",
    "reisen",
    "route",
    "flug",
    "fluge",
    "zug",
    "zuge",
    "flughafen",
    "unterkunft",
    "unterkunfte",
    "fahrkarte",
    "bahn",
    "was sehen",
    "sehenswurdigkeiten",
    "viagem",
    "viagens",
    "voo",
    "voos",
    "trem",
    "comboio",
    "alojamento",
    "bilhete",
    "o que ver",
    "o que visitar",
    "estadia",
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
    "hostel",
    "metro",
    "airport",
];

const PLACE_HINTS: &[&str] = &[
    "park",
    "monument",
    "cafe",
    "coffee",
    "roastery",
    "church",
    "castle",
    "market",
    "restaurant",
    "bakery",
    "bar",
    "pub",
    "bistro",
    "theater",
    "stadium",
    "garden",
    "library",
    "shrine",
    "temple",
    "cathedral",
    "basilica",
    "palace",
    "gallery",
    "opening hours",
    "address",
    "parque",
    "monumento",
    "iglesia",
    "castillo",
    "torre",
    "mirador",
    "mercado",
    "restaurante",
    "panaderia",
    "jardin",
    "biblioteca",
    "templo",
    "catedral",
    "santuario",
    "palacio",
    "casa",
    "villa",
    "calle",
    "avenida",
    "playa",
    "museo",
    "galeria",
    "horario",
    "direccion",
    "parco",
    "chiesa",
    "parrocchia",
    "rocca",
    "mercato",
    "trattoria",
    "pizzeria",
    "gelateria",
    "taverna",
    "osteria",
    "teatro",
    "estadio",
    "giardino",
    "duomo",
    "palazzo",
    "viale",
    "spiaggia",
    "galleria",
    "enoteca",
    "eglise",
    "paroisse",
    "chateau",
    "chateaux",
    "marche",
    "boulangerie",
    "patisserie",
    "brasserie",
    "cathedrale",
    "basilique",
    "palais",
    "plage",
    "hotel",
    "auberge",
    "quartier",
    "parc",
    "opera",
    "pont",
    "rue",
    "musee",
    "kirche",
    "gemeinde",
    "burg",
    "schloss",
    "markt",
    "backerei",
    "bahnhof",
    "rathaus",
    "brucke",
    "strasse",
    "platz",
    "garten",
    "galerie",
    "museum",
    "dom zu",
    "igreja",
    "castelo",
    "padaria",
    "museu",
    "jardim",
    "praca",
    "estacao",
    "rua",
    "ponte",
    "mosteiro",
    "miradouro",
    "praia",
    "caffe",
    "plaza",
    "piazza",
    "esglesia",
    "parroquia",
    "carrer",
    "via",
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
    "navigateur",
    "navegador",
    "navigatore",
];

const DISCUSSION_HINTS: &[&str] = &[
    "review",
    "reviews",
    "opinion",
    "opinions",
    "forum",
    "worth it",
    "recommend",
    "recommended",
    "alternatives",
    "experience",
    "vs",
    "compare",
    "comparison",
    "issue",
    "error",
    "bug",
    "opiniones",
    "foro",
    "merece la pena",
    "recomiendan",
    "recomendacion",
    "recomendaciones",
    "alternativas",
    "experiencia",
    "comparativa",
    "comparacion",
    "resena",
    "resenas",
    "recensione",
    "recensioni",
    "opinione",
    "opinioni",
    "parere",
    "pareri",
    "vale la pena",
    "consigli",
    "consigliato",
    "alternative",
    "esperienza",
    "esperienze",
    "confronto",
    "avis",
    "vaut le coup",
    "recommandation",
    "recommandations",
    "comparatif",
    "retour d experience",
    "bewertung",
    "bewertungen",
    "meinung",
    "meinungen",
    "lohnt sich",
    "empfehlung",
    "empfehlungen",
    "alternativen",
    "erfahrung",
    "erfahrungen",
    "vergleich",
    "avaliacao",
    "avaliacoes",
    "opiniao",
    "opinioes",
    "vale a pena",
    "recomendacao",
    "recomendacoes",
    "comparacao",
];

// Use word boundaries for Latin hints. A substring like "api" in "capital" used
// to fan out to code search. Scripts without word separators still need substring search.
fn hint_matches(hint: &str, text: &str) -> bool {
    if hint.chars().any(
        |c| matches!(c,'\u{3040}'..='\u{30ff}'|'\u{3400}'..='\u{9fff}'|'\u{ac00}'..='\u{d7af}'),
    ) {
        return text.contains(hint);
    }
    text.match_indices(hint).any(|(i, _)| {
        let after = &text[i + hint.len()..];
        (i == 0 || text.as_bytes()[i - 1] == b' ')
            && (after.is_empty()
                || after.starts_with(' ')
                || (hint.len() >= 4
                    && matches!(after.split(' ').next(), Some("s" | "es" | "n" | "en"))))
    })
}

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
        let mut selected = Vec::new();
        for requested in explicit {
            let name = requested.to_ascii_lowercase();
            if excluded.contains(&name) {
                continue;
            }
            let candidates: &[&str] = if name == "social" {
                &["youtube", "tiktok", "instagram", "reddit"]
            } else {
                &[name.as_str()]
            };
            for &site in candidates {
                if available.contains(&site)
                    && !excluded.contains(site)
                    && !selected.iter().any(|s| s == site)
                {
                    selected.push(site.to_owned());
                }
            }
        }
        return selected;
    }

    let folded = crate::engine::fold_basic(&queries.join(" ")).replace('ß', "ss");
    let query_words = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let has = |hints: &[&str]| hints.iter().any(|h| hint_matches(h, &query_words));
    let is_web_dev = has(WEB_DEV_HINTS);

    let mut wanted: Vec<&str> = match category {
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
            let mut picks: Vec<&str> = Vec::new();

            // A country alone does not imply a venue search ("Italy tax rate").
            // Explicit Places and Travel routing remain independent of these hints.
            let is_place = has(PLACE_HINTS);
            let is_travel = has(TRAVEL_HINTS);
            let is_release = !queries.is_empty()
                && available.contains(&"releases")
                && !excluded.contains("releases")
                && queries
                    .iter()
                    .all(|q| crate::providers::releases::relevant(q));
            let is_news = freshness != Freshness::Any || (has(NEWS_HINTS) && !is_release);
            let is_academic = has(ACADEMIC_HINTS);
            let is_tech = (has(TECH_HINTS) || is_web_dev) && !is_release;
            let is_discussion = has(DISCUSSION_HINTS);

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
            // Broad science terms are not proof that the user wants only papers.
            let paper_lookup = has(&[
                "doi",
                "preprint",
                "arxiv",
                "pubmed",
                "meta analysis",
                "systematic review",
                "peer reviewed",
                "revista cientifica",
                "ensayo clinico",
            ]);
            if !is_place && (!paper_lookup || is_tech || is_news) {
                picks.push("mwmbl");
            }
            picks.push("web_engines");

            if is_web_dev && !is_release {
                picks.push("mdn");
            }
            if (is_travel || is_tech || crate::query_focus::technical(&query_words))
                && !is_place
                && !is_release
            {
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
                // Registry searches are expensive and match product names even
                // when the user is asking how a program works. Keep short name
                // lookups, installation questions and explicit package intent.
                if queries.iter().any(|q| q.split_whitespace().count() <= 2)
                    || has(&[
                        "package",
                        "packages",
                        "library",
                        "libraries",
                        "sdk",
                        "registry",
                        "crate",
                        "crates",
                        "cargo",
                        "npm",
                        "pypi",
                        "pip",
                        "dependency",
                        "dependencies",
                        "install",
                        "module",
                        "plugin",
                        "paquete",
                        "paquetes",
                        "libreria",
                        "biblioteca",
                        "dependencia",
                        "dependencias",
                        "instalar",
                        "modulo",
                        "pacote",
                        "pacotes",
                        "pacchetto",
                        "paquet",
                        "bibliotheque",
                        "installer",
                        "paket",
                        "bibliothek",
                        "installieren",
                        "bindings",
                        "wrapper",
                        "client",
                        "cliente",
                        "driver",
                        "adapter",
                    ])
                {
                    picks.push("packages");
                }
                picks.push("osv");
                picks.push("ietf");
                picks.push("huggingface");
                picks.push("devto");
                picks.push("mastodon");
                // Ordinary implementation questions should not exhaust the
                // academic APIs. Explicit Tech and Academic keep full coverage.
                if has(&[
                    "model",
                    "llm",
                    "rag",
                    "embedding",
                    "machine learning",
                    "deep learning",
                    "research",
                ]) {
                    picks.push("openalex");
                    picks.push("arxiv");
                }
                picks.push("rss");
            }

            // No breadth fallback for queries without a signal: openalex, archive_org, openlibrary,
            // lemmy and rss sent "what to pack for Iceland in October" to bird papers, and
            // dropping them changed DCG@10 by +0.01 for five fewer requests (bench 2026-12-11).
            picks
        }
    };

    if matches!(
        category,
        SearchCategory::Tech | SearchCategory::Auto | SearchCategory::General
    ) {
        if queries
            .iter()
            .any(|q| crate::providers::official_docs::index(q).is_some())
        {
            wanted.push("official_docs");
        }
        if queries
            .iter()
            .any(|q| crate::providers::releases::relevant(q))
        {
            wanted.push("releases");
        }
    }
    if available.contains(&"medlineplus")
        && matches!(category, SearchCategory::General | SearchCategory::Auto)
        && queries
            .iter()
            .any(|q| crate::providers::medlineplus::relevant(q))
    {
        wanted.push("medlineplus");
    }
    const BUILTIN_PROVIDERS: &[&str] = &[
        "people",
        "pages",
        "discussions",
        "official_docs",
        "releases",
        "medlineplus",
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
    // Social and domain searches are explicit, even for "all". Never broadcast unrelated queries.
    out.retain(|p| {
        !matches!(
            p.as_str(),
            "youtube"
                | "tiktok"
                | "instagram"
                | "reddit"
                | "social_local"
                | "people"
                | "pages"
                | "discussions"
        )
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn experimental_discovery_requires_explicit_selection_even_for_all() {
        let names = ["people", "pages", "discussions"];
        for category in [
            SearchCategory::Auto,
            SearchCategory::General,
            SearchCategory::All,
        ] {
            assert!(route(category, "travel", &names, &[]).is_empty());
        }
        let selected = route_providers(
            &["travel".into()],
            SearchCategory::All,
            Freshness::Any,
            &["People".into(), "pages".into()],
            &["pages".into()],
            &names,
            &[],
        );
        assert_eq!(selected, ["people"]);
    }

    #[test]
    fn package_registries_follow_lookup_intent() {
        let names = ["packages", "github", "official_docs"];
        for query in [
            "PostgreSQL connection timeout",
            "Configurar servidor de Docker",
            "JavaScript date format",
        ] {
            assert!(
                !route(SearchCategory::Auto, query, &names, &[])
                    .iter()
                    .any(|p| p == "packages"),
                "{query}"
            );
            assert!(
                route(SearchCategory::Tech, query, &names, &[])
                    .iter()
                    .any(|p| p == "packages"),
                "{query}"
            );
        }
        for query in [
            "python httpx",
            "rust async client",
            "paquete de Python para fechas",
            "JavaScript npm plugin",
        ] {
            assert!(
                route(SearchCategory::Auto, query, &names, &[])
                    .iter()
                    .any(|p| p == "packages"),
                "{query}"
            );
        }
    }

    #[test]
    fn multilingual_routing_uses_words_and_named_products() {
        let avail = ["github", "gdelt", "official_docs", "osm", "wikivoyage"];
        for (q, name) in [
            ("ultime notizie oggi", "gdelt"),
            ("dernières nouvelles", "gdelt"),
            ("heute nachrichten", "gdelt"),
            ("viagem a Lisboa", "wikivoyage"),
            ("Docker compose", "official_docs"),
        ] {
            assert!(
                route(SearchCategory::Auto, q, &avail, &[]).contains(&name.to_string()),
                "{q}"
            );
        }
        assert!(
            route(
                SearchCategory::Auto,
                "capital of Australia software Warsaw",
                &avail,
                &[]
            )
            .is_empty()
        );
    }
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
    fn keyless_documentation_does_not_require_the_html_pool() {
        let available = ["official_docs", "mwmbl", "stackexchange", "web_engines"];
        let docs = route(
            SearchCategory::General,
            "Git configuración",
            &available,
            &[],
        );
        assert!(docs.contains(&"official_docs".into()));
        assert!(docs.contains(&"mwmbl".into()));
        assert!(!docs.contains(&"web_engines".into()));
        let server = route(SearchCategory::Auto, "nginx proxy inverso", &available, &[]);
        assert!(server.contains(&"stackexchange".into()));
        let excluded = route_providers(
            &["Git config".into()],
            SearchCategory::General,
            Freshness::Any,
            &[],
            &["official_docs".into()],
            &available,
            &[],
        );
        assert!(!excluded.contains(&"official_docs".into()));
    }

    #[test]
    fn health_catalogue_is_not_a_catch_all() {
        let names = ["medlineplus"];
        assert_eq!(
            route(SearchCategory::Auto, "diabetes symptoms", &names, &[]),
            names
        );
        assert!(route(SearchCategory::Auto, "comida en Tokio", &names, &[]).is_empty());
        assert!(route(SearchCategory::Tech, "diabetes data", &names, &[]).is_empty());
    }

    #[test]
    fn country_and_science_hints_preserve_general_sources() {
        let names = [
            "osm",
            "mwmbl",
            "gdelt",
            "releases",
            "openalex",
            "github",
            "stackexchange",
            "arxiv",
        ];
        for q in [
            "tax return deadline in Italy",
            "salario en España",
            "latest physics award",
        ] {
            let r = route(SearchCategory::Auto, q, &names, &[]);
            assert!(
                r.contains(&"mwmbl".into()) && !r.contains(&"osm".into()),
                "{q}: {r:?}"
            );
        }
        let r = route(SearchCategory::Auto, "latest Erlang version", &names, &[]);
        assert!(!r.contains(&"gdelt".into()));
        let fallback = route_providers(
            &["latest Python version".into()],
            SearchCategory::Auto,
            Freshness::Any,
            &[],
            &["releases".into()],
            &names,
            &[],
        );
        assert!(
            fallback.contains(&"stackexchange".into()) && !fallback.contains(&"releases".into()),
            "{fallback:?}"
        );
        let r = route(SearchCategory::Auto, "latest Ruby release", &names, &[]);
        assert!(r.contains(&"releases".into()));
        let r = route(SearchCategory::Auto, "Python console output", &names, &[]);
        assert!(r.contains(&"stackexchange".into()) && !r.contains(&"openalex".into()));
        let r = route(SearchCategory::Auto, "park in Spain", &names, &[]);
        assert!(r.contains(&"osm".into()));
        let r = route(
            SearchCategory::Auto,
            "systematic review in biology",
            &names,
            &[],
        );
        assert!(r.contains(&"openalex".into()) && !r.contains(&"mwmbl".into()));
    }

    #[test]
    fn releases_are_scoped_and_excludable() {
        let names = ["releases"];
        assert_eq!(
            route(SearchCategory::Auto, "versión LTS de Ubuntu", &names, &[]),
            ["releases"]
        );
        assert!(route(SearchCategory::Auto, "Ubuntu systemd", &names, &[]).is_empty());
        assert!(route(SearchCategory::Places, "Rust release", &names, &[]).is_empty());
        assert!(
            route_providers(
                &["Rust release".into()],
                SearchCategory::General,
                Freshness::Any,
                &[],
                &["releases".into()],
                &names,
                &[]
            )
            .is_empty()
        );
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
    fn hints_match_words_not_substrings() {
        let avail = [
            "gdelt",
            "rss",
            "openalex",
            "arxiv",
            "github",
            "stackexchange",
            "osm",
            "heritage",
            "japan_search",
            "hotpepper",
            "wikivoyage",
            "lemmy",
            "discourse",
            "ourrs_conversations",
        ];
        // "war" in software / Warsaw used to route news providers.
        for q in ["software engineer salary", "Warsaw old town history"] {
            let r = route(SearchCategory::Auto, q, &avail, &[]);
            assert!(!r.contains(&"gdelt".to_string()), "{q}: {r:?}");
            assert!(!r.contains(&"rss".to_string()), "{q}: {r:?}");
        }
        // "api" in capital, "rag" in average, "crate" in desecrate, "rust" in trust.
        for q in [
            "capital gains tax brackets",
            "average rainfall in Europe",
            "desecrate meaning",
            "trust fund rules",
        ] {
            let r = route(SearchCategory::Auto, q, &avail, &[]);
            assert!(!r.contains(&"github".to_string()), "{q}: {r:?}");
            assert!(!r.contains(&"openalex".to_string()), "{q}: {r:?}");
        }
        // "park" in parking and "via" in trivia used to route place providers.
        for q in ["parking regulations", "trivia quiz questions"] {
            let r = route(SearchCategory::Auto, q, &avail, &[]);
            assert!(!r.contains(&"osm".to_string()), "{q}: {r:?}");
        }
        // A real whole word still matches, including its plural.
        let r = route(SearchCategory::Auto, "parking near the park", &avail, &[]);
        assert!(r.contains(&"osm".to_string()));
        let r = route(SearchCategory::Auto, "rust crates", &avail, &[]);
        assert!(r.contains(&"github".to_string()));
    }

    #[test]
    fn multilingual_hints_route_each_language() {
        let avail = [
            "gdelt",
            "rss",
            "openalex",
            "arxiv",
            "github",
            "stackexchange",
            "ourrs_conversations",
            "lemmy",
            "discourse",
            "wikivoyage",
            "osm",
            "heritage",
            "japan_search",
            "hotpepper",
        ];
        for (q, provider) in [
            ("ultime notizie economia", "gdelt"),
            ("dernieres nouvelles aujourd hui", "gdelt"),
            ("aktuelle nachrichten berlin", "gdelt"),
            ("ultimas noticias hoje", "gdelt"),
            ("ULTIMAS NOTICIAS HOJE", "gdelt"),
            ("studio clinico randomizzato", "openalex"),
            ("etude randomisee sur le sommeil", "openalex"),
            ("randomisierte studie zur ernahrung", "openalex"),
            ("ensaio clinico randomizado", "openalex"),
            ("programmazione in rust", "github"),
            ("programmation asynchrone", "github"),
            ("programmierung mit schnittstelle", "github"),
            ("programacao em rust", "github"),
            ("programacion en rust", "github"),
            ("voyage en train", "wikivoyage"),
            ("reise nach osterreich", "wikivoyage"),
            ("viagem de comboio", "wikivoyage"),
            ("viaggio in treno", "wikivoyage"),
            ("recensione del film", "ourrs_conversations"),
            ("avis sur le framework", "ourrs_conversations"),
            ("bewertung eines buches", "ourrs_conversations"),
            ("avaliacao do servico", "ourrs_conversations"),
        ] {
            let r = route(SearchCategory::Auto, q, &avail, &[]);
            assert!(r.contains(&provider.to_string()), "{q}: {r:?}");
        }
        // Place nouns in each language reach the structured place providers.
        for q in [
            "chateau de chambord",
            "schloss neuschwanstein tickets",
            "igreja do carmo",
            "duomo di milano",
        ] {
            let r = route(SearchCategory::Auto, q, &avail, &[]);
            assert!(r.contains(&"osm".to_string()), "{q}: {r:?}");
        }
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
