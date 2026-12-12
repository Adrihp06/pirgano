//! Smart deterministic query cleaning, filler removal, and entity/keyword extraction
//! so strict-AND APIs (GitHub, MediaWiki/Wikivoyage, Algolia HN, OpenAlex) never return
//! 0 hits on natural-language or bilingual queries.

use std::collections::HashSet;

const FILLER_WORDS: &[&str] = &[
    // Spanish conversational / travel / question fillers
    "que",
    "qué",
    "cual",
    "cuál",
    "cuales",
    "cuáles",
    "como",
    "cómo",
    "donde",
    "dónde",
    "cuando",
    "cuándo",
    "quien",
    "quién",
    "por",
    "para",
    "con",
    "sin",
    "sobre",
    "entre",
    "desde",
    "hasta",
    "ver",
    "hacer",
    "visitar",
    "mejor",
    "mejores",
    "buenos",
    "buenas",
    "dia",
    "día",
    "dias",
    "días",
    "hora",
    "horas",
    "semana",
    "mes",
    "ano",
    "año",
    "guia",
    "guía",
    "ruta",
    "plan",
    "ultimas",
    "últimas",
    "ultimos",
    "últimos",
    "recientes",
    "reciente",
    "actual",
    "actuales",
    "avances",
    "noticias",
    "noticia",
    "hoy",
    "tecnicas",
    "técnicas",
    "historia",
    "del",
    "los",
    "las",
    "una",
    "uno",
    "unos",
    "unas",
    "este",
    "esta",
    "estos",
    "estas",
    "todo",
    "toda",
    // English conversational / travel / question fillers
    "what",
    "which",
    "where",
    "when",
    "who",
    "how",
    "does",
    "do",
    "did",
    "can",
    "could",
    "should",
    "best",
    "top",
    "good",
    "great",
    "guide",
    "day",
    "days",
    "trip",
    "from",
    "near",
    "around",
    "things",
    "visit",
    "see",
    "latest",
    "recent",
    "new",
    "news",
    "world",
    "today",
    "current",
    "breakthrough",
    "breakthroughs",
    "work",
    "works",
    "working",
    "explain",
    "about",
    "into",
    "with",
    "without",
    "for",
    "and",
    "the",
    "that",
    "this",
    "these",
    "those",
    "your",
    "our",
    "mechanism",
    "overview",
    "introduction",
    "intro",
];

#[derive(Debug, Clone)]
struct RankedTerm {
    raw: String,
    score: u32,
    pos: usize,
}

/// Normalize place-catalogue abbreviations and punctuation quirks before sending queries to
/// Wikipedia/Wikidata/Heritage providers or computing entity_match:
/// - Glued saint abbreviations: `S.sebastiano` -> `San Sebastiano`, `S.Maria` -> `Santa Maria`,
///   `Sta.Catalina` -> `Santa Catalina`, `St.Joachim` -> `St Joachim`.
/// - Dot-separated redundant town prefixes: `Sant Esteve de Palautordera. Circ Cric.` -> keeps clean words.
pub fn normalize_place_abbreviations(query: &str) -> String {
    const FEM_SAINTS: &[&str] = &[
        "maria",
        "lucia",
        "chiara",
        "teresa",
        "rita",
        "anna",
        "ana",
        "caterina",
        "catalina",
        "sofia",
        "barbara",
        "elena",
        "agnese",
        "ines",
        "inés",
        "clara",
        "rosa",
        "marta",
        "margarita",
        "margherita",
        "cecilia",
        "eulalia",
        "cristina",
        "isabel",
        "elisabetta",
        "madalena",
        "maddalena",
        "justa",
        "rufina",
        "croce",
        "cruz",
        "fe",
        "fede",
    ];
    let mut out = Vec::new();
    for raw in query.split_whitespace() {
        let trimmed = raw.trim_end_matches('.');
        let lc = raw.to_ascii_lowercase();
        if let Some(rest) = lc.strip_prefix("s.").filter(|r| r.len() >= 3) {
            let orig_rest = &raw[2..].trim_end_matches('.');
            let prefix = if FEM_SAINTS.iter().any(|f| rest.starts_with(f)) {
                "Santa"
            } else {
                "San"
            };
            out.push(prefix.to_string());
            out.push(orig_rest.to_string());
            continue;
        }
        if let Some(rest) = lc.strip_prefix("sta.").filter(|r| r.len() >= 3) {
            let orig_rest = &raw[4..].trim_end_matches('.');
            let _ = rest;
            out.push("Santa".to_string());
            out.push(orig_rest.to_string());
            continue;
        }
        if lc == "sta." || lc == "sta" {
            out.push("Santa".to_string());
            continue;
        }
        if let Some(rest) = lc.strip_prefix("st.").filter(|r| r.len() >= 3) {
            let orig_rest = &raw[3..].trim_end_matches('.');
            let _ = rest;
            out.push("St".to_string());
            out.push(orig_rest.to_string());
            continue;
        }
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
    }
    if out.is_empty() {
        query.trim().to_string()
    } else {
        out.join(" ")
    }
}

/// Normalizes catalogue-style place queries (e.g. `"Glasgow, Saint Georges Square"` ->
/// `"Saint Georges Square Glasgow"`) in addition to saint/dot abbreviations, while leaving
/// Portuguese trailing civil parishes (`"Jardim X Aldoar, Foz do Douro e Nevogilde"`) untouched.
pub fn normalize_catalogue_place_query(query: &str) -> String {
    let reordered = if let Some((before, after)) = query.split_once(',') {
        let bw: Vec<&str> = before.split_whitespace().collect();
        let aw: Vec<&str> = after.split_whitespace().collect();
        // Leading "City, Place Name" has 1-2 short city words before the comma and >=2 words after.
        if (1..=2).contains(&bw.len()) && aw.len() >= 2 {
            format!("{} {}", after.trim(), before.trim())
        } else {
            query.to_string()
        }
    } else {
        query.to_string()
    };
    normalize_place_abbreviations(&reordered)
}

/// Strips descriptive architectural sub-part prefixes to uncover the parent monument when the
/// full catalogue label has no direct article (e.g. `"Portada Romànica Dins l'Església de Sant Hilari"`
/// -> `"Església de Sant Hilari"`).
pub fn extract_parent_monument_query(query: &str) -> Option<String> {
    const SUBPART_PREFIXES: &[&str] = &[
        "portada romànica dins l'",
        "portada romanica dins l'",
        "portada romànica dins de ",
        "portada romanica dins de ",
        "portada romànica de ",
        "portada romanica de ",
        "portada de ",
        "interior de l'",
        "interior de la ",
        "interior del ",
        "interior de ",
        "interior of the ",
        "interior of ",
        "fachada de la ",
        "fachada del ",
        "fachada de ",
        "façana de l'",
        "façana de la ",
        "façana del ",
        "façana de ",
        "facade of the ",
        "facade of ",
        "facciata della ",
        "facciata di ",
        "retablo de ",
        "retaule de ",
        "claustro de ",
        "claustre de ",
        "campanario de ",
        "campanar de ",
        "campanile di ",
        "puerta de ",
        "porta de ",
        "portal of ",
        "portal de ",
        "restos de ",
        "restes de ",
        "ruinas de ",
        "ruïnes de ",
        "ruins of ",
    ];
    let lower = query.to_lowercase();
    for p in SUBPART_PREFIXES {
        if lower.starts_with(p) {
            let skip_chars = p.chars().count();
            let rest: String = query.chars().skip(skip_chars).collect();
            let rest = rest.trim();
            if rest.chars().count() >= 4 {
                return Some(rest.to_string());
            }
        }
    }
    None
}

/// Translates common generic place-type words into the target regional language so strict-AND
/// local encyclopedias and registries (`fr`, `de`, `nl`, `gl`, `ca`, `eu`, `pt`, `it`, `es`)
/// match native titles even when the caller sends an English/Spanish translated place type
/// (e.g. `"Castle Chambord"` -> `"Château Chambord"` for `fr`, `"Playa Arealonga"` -> `"Praia Arealonga"` for `gl`).
pub fn localize_place_query_for_lang(query: &str, target_lang: &str) -> String {
    let mapped: Vec<String> = query
        .split_whitespace()
        .map(|w| {
            let lc = w.to_lowercase();
            let repl = match target_lang {
                "fr" => match lc.as_str() {
                    "castle" | "castillo" | "castello" | "castelo" | "castell" => Some("Château"),
                    "church" | "iglesia" | "chiesa" | "igreja" | "església" | "esglesia"
                    | "kirche" => Some("Église"),
                    "cathedral" | "catedral" | "cattedrale" => Some("Cathédrale"),
                    "abbey" | "abadía" | "abadia" | "abbazia" => Some("Abbaye"),
                    "chapel" | "capilla" | "capella" | "cappella" | "capela" => Some("Chapelle"),
                    "bridge" | "puente" | "ponte" | "brücke" => Some("Pont"),
                    "beach" | "playa" | "praia" | "spiaggia" | "platja" => Some("Plage"),
                    "square" | "plaza" | "piazza" | "praça" | "plaça" | "platz" => Some("Place"),
                    "museum" | "museo" | "museu" => Some("Musée"),
                    "palace" | "palacio" | "palazzo" | "palácio" | "palau" => Some("Palais"),
                    "garden" | "jardín" | "jardin" | "jardim" | "giardino" | "garten" => {
                        Some("Jardin")
                    }
                    "tower" | "torre" | "turm" => Some("Tour"),
                    "fountain" | "fuente" | "fontana" | "fonte" => Some("Fontaine"),
                    "street" | "calle" | "via" | "rua" | "carrer" => Some("Rue"),
                    "lake" | "lago" => Some("Lac"),
                    "cave" | "cueva" | "gruta" | "grotta" => Some("Grotte"),
                    _ => None,
                },
                "de" => match lc.as_str() {
                    "castle" | "castillo" | "château" | "chateau" | "castello" => Some("Schloss"),
                    "church" | "iglesia" | "église" | "eglise" | "chiesa" => Some("Kirche"),
                    "cathedral" | "catedral" | "cathédrale" => Some("Dom"),
                    "chapel" | "capilla" | "chapelle" | "cappella" => Some("Kapelle"),
                    "bridge" | "puente" | "pont" | "ponte" => Some("Brücke"),
                    "square" | "plaza" | "place" | "piazza" => Some("Platz"),
                    "garden" | "jardín" | "jardin" | "giardino" => Some("Garten"),
                    "tower" | "torre" | "tour" => Some("Turm"),
                    "lake" | "lago" | "lac" => Some("See"),
                    "cave" | "cueva" | "grotte" | "grotta" => Some("Höhle"),
                    _ => None,
                },
                "nl" => match lc.as_str() {
                    "castle" | "castillo" | "château" => Some("Kasteel"),
                    "church" | "iglesia" | "église" => Some("Kerk"),
                    "bridge" | "puente" | "pont" => Some("Brug"),
                    "square" | "plaza" | "place" => Some("Plein"),
                    "tower" | "torre" | "tour" => Some("Toren"),
                    _ => None,
                },
                "gl" => match lc.as_str() {
                    "playa" | "beach" => Some("Praia"),
                    "iglesia" | "church" => Some("Igrexa"),
                    "plaza" | "square" => Some("Praza"),
                    "puente" | "bridge" => Some("Ponte"),
                    "calle" | "street" => Some("Rúa"),
                    "castillo" | "castle" => Some("Castelo"),
                    "fuente" | "fountain" => Some("Fonte"),
                    _ => None,
                },
                "ca" => match lc.as_str() {
                    "iglesia" | "esglesia" | "church" => Some("Església"),
                    "plaza" | "square" => Some("Plaça"),
                    "playa" | "beach" => Some("Platja"),
                    "puente" | "bridge" => Some("Pont"),
                    "calle" | "street" => Some("Carrer"),
                    "castillo" | "castle" => Some("Castell"),
                    "parroquia" | "parish" => Some("Parròquia"),
                    _ => None,
                },
                "pt" => match lc.as_str() {
                    "playa" | "beach" => Some("Praia"),
                    "iglesia" | "church" => Some("Igreja"),
                    "plaza" | "square" => Some("Praça"),
                    "puente" | "bridge" => Some("Ponte"),
                    "calle" | "street" => Some("Rua"),
                    "castillo" | "castle" => Some("Castelo"),
                    "garden" | "jardín" | "jardin" => Some("Jardim"),
                    _ => None,
                },
                "it" => match lc.as_str() {
                    "iglesia" | "church" | "église" => Some("Chiesa"),
                    "plaza" | "square" => Some("Piazza"),
                    "castillo" | "castle" | "château" => Some("Castello"),
                    "playa" | "beach" | "plage" => Some("Spiaggia"),
                    "bridge" | "puente" | "pont" => Some("Ponte"),
                    "palace" | "palacio" | "palais" => Some("Palazzo"),
                    "fountain" | "fuente" | "fontaine" => Some("Fontana"),
                    _ => None,
                },
                "es" => match lc.as_str() {
                    "esglesia" | "església" | "igrexa" | "igreja" | "church" | "église" => {
                        Some("Iglesia")
                    }
                    "praia" | "platja" | "beach" | "plage" => Some("Playa"),
                    "castle" | "château" | "castello" | "castell" => Some("Castillo"),
                    "bridge" | "pont" | "ponte" => Some("Puente"),
                    "square" | "piazza" | "plaça" | "praça" => Some("Plaza"),
                    _ => None,
                },
                "eu" => match lc.as_str() {
                    "iglesia" | "church" => Some("Eliza"),
                    "puente" | "bridge" => Some("Zubia"),
                    _ => None,
                },
                _ => None,
            };
            repl.map(ToString::to_string)
                .unwrap_or_else(|| w.to_string())
        })
        .collect();
    mapped.join(" ")
}

/// Remove conversational filler words while keeping domain terms and proper nouns intact.
pub fn clean_query(query: &str) -> String {
    let norm = normalize_catalogue_place_query(query);
    let mut out = Vec::new();
    for raw in norm.split_whitespace() {
        let tok =
            raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_' && c != '.');
        if tok.len() < 2 {
            continue;
        }
        let lc = tok.to_ascii_lowercase();
        if FILLER_WORDS.contains(&lc.as_str()) {
            continue;
        }
        out.push(tok.to_string());
    }
    if out.is_empty() {
        query.trim().to_string()
    } else {
        out.join(" ")
    }
}

/// Extract the `max_terms` highest-specificity terms (acronyms, CamelCase, proper nouns,
/// technical identifiers, long content words) preserving original order.
pub fn extract_focused_terms(query: &str, max_terms: usize) -> Vec<String> {
    let mut ranked: Vec<RankedTerm> = Vec::new();
    let mut seen = HashSet::new();

    for (pos, raw_word) in query.split_whitespace().enumerate() {
        let tok = raw_word
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_' && c != '.');
        if tok.len() < 2 {
            continue;
        }
        let lc = tok.to_ascii_lowercase();
        if FILLER_WORDS.contains(&lc.as_str()) || !seen.insert(lc.clone()) {
            continue;
        }
        // Skip pure numbers like "3" or "2026" as primary anchors unless nothing else exists
        if tok.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }

        let is_all_caps =
            tok.len() >= 2 && tok.chars().all(|c| !c.is_alphabetic() || c.is_uppercase());
        let has_upper_mid = !is_all_caps && tok.chars().skip(1).any(|c| c.is_uppercase());
        let is_capitalized =
            pos > 0 && !is_all_caps && tok.chars().next().is_some_and(|c| c.is_uppercase());
        let has_digit_and_alpha =
            tok.chars().any(|c| c.is_ascii_digit()) && tok.chars().any(|c| c.is_alphabetic());

        let mut score = 10u32;
        if has_upper_mid || has_digit_and_alpha {
            // e.g. ModernBERT, Model2Vec, mRNA, GPT-4
            score += 50;
        }
        if is_all_caps {
            // 3+ letter acronyms (CRISPR, ITER, MCP, RAG, SDK) beat generic 2-letter ones (IA, AI, UE)
            score += if tok.len() >= 3 { 38 } else { 14 };
        }
        if is_capitalized {
            // Proper nouns mid-sentence: Kioto, Hakone, Tokyo, Alhambra, Granada, Rust
            score += 32;
        }
        if tok.len() >= 6 {
            score += 12;
        }
        // Specific short tech/place names like "rmcp", "onsen"
        if tok.len() >= 4 && tok.len() <= 5 && !is_common_short(&lc) {
            score += 14;
        }

        ranked.push(RankedTerm {
            raw: tok.to_string(),
            score,
            pos,
        });
    }

    ranked.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.pos.cmp(&b.pos)));
    ranked.truncate(max_terms);
    // Restore natural reading order
    ranked.sort_by_key(|t| t.pos);
    ranked.into_iter().map(|t| t.raw).collect()
}

/// Extract likely proper-noun destination/entity anchors (e.g. "Kioto", "Hakone", "Alhambra").
pub fn extract_proper_nouns(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (pos, raw_word) in query.split_whitespace().enumerate() {
        let tok = raw_word.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
        if tok.len() < 3 {
            continue;
        }
        let lc = tok.to_ascii_lowercase();
        if FILLER_WORDS.contains(&lc.as_str()) {
            continue;
        }
        let starts_upper = tok.chars().next().is_some_and(|c| c.is_uppercase());
        if starts_upper && (pos > 0 || tok.chars().skip(1).any(|c| c.is_uppercase())) {
            if seen.insert(lc) {
                out.push(tok.to_string());
            }
        }
    }
    out
}

fn is_common_short(s: &str) -> bool {
    matches!(
        s,
        "para"
            | "como"
            | "pero"
            | "solo"
            | "mas"
            | "más"
            | "muy"
            | "bien"
            | "todo"
            | "from"
            | "that"
            | "this"
            | "with"
            | "have"
            | "been"
            | "will"
            | "into"
            | "more"
            | "some"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_travel_destinations_and_tech_entities() {
        let kyoto = extract_focused_terms("qué ver en Kioto en 3 días transporte y templos", 2);
        assert!(kyoto.iter().any(|t| t == "Kioto"), "got {kyoto:?}");

        let hakone = extract_focused_terms("best onsen in Hakone day trip from Tokyo", 2);
        assert!(hakone.iter().any(|t| t == "Hakone"), "got {hakone:?}");

        let rerank = extract_focused_terms("reranking RAG agentes IA ModernBERT Model2Vec", 3);
        assert!(rerank.iter().any(|t| t == "ModernBERT"), "got {rerank:?}");
        assert!(rerank.iter().any(|t| t == "Model2Vec"), "got {rerank:?}");
    }

    #[test]
    fn normalizes_catalogue_subparts_and_regional_languages() {
        assert_eq!(
            normalize_catalogue_place_query("Glasgow, Saint Georges Square"),
            "Saint Georges Square Glasgow"
        );
        assert_eq!(
            normalize_catalogue_place_query(
                "Jardim Antero de Figueiredo Aldoar, Foz do Douro e Nevogilde"
            ),
            "Jardim Antero de Figueiredo Aldoar, Foz do Douro e Nevogilde"
        );
        assert_eq!(
            extract_parent_monument_query("Portada Romànica Dins l'Església de Sant Hilari")
                .as_deref(),
            Some("Església de Sant Hilari")
        );
        assert_eq!(
            localize_place_query_for_lang("Playa Arealonga Redondela", "gl"),
            "Praia Arealonga Redondela"
        );
        assert_eq!(
            localize_place_query_for_lang("Esglesia de Sant Pere de Ripoll", "ca"),
            "Església de Sant Pere de Ripoll"
        );
        assert_eq!(
            localize_place_query_for_lang("Castle Chambord", "fr"),
            "Château Chambord"
        );
        assert_eq!(
            localize_place_query_for_lang("Iglesia Saint-Sulpice Paris", "fr"),
            "Église Saint-Sulpice Paris"
        );
        assert_eq!(
            localize_place_query_for_lang("Castle Neuschwanstein", "de"),
            "Schloss Neuschwanstein"
        );
    }
}
