//! Static datasets exported once from the original Python scripts. The Rust tool
//! never invokes Python at runtime.

use serde::Deserialize;

const AGENTS_JSON: &str = include_str!("../data/agents_queries.json");
const LANGUAGES_JSON: &str = include_str!("../data/agents_languages.json");
const DISCOVERY_JSON: &str = include_str!("../data/discovery_cases.json");

pub const AGENTS_SET_HASH: &str = "e4cb14da4151";
pub const LANGUAGES_SET_HASH: &str = "58da176e1f49";
pub const FRESH_CATEGORIES: [&str; 2] = ["news", "release"];

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
pub struct Query {
    pub id: String,
    pub intent: i64,
    pub lang: String,
    pub cat: String,
    pub query: String,
    pub evidence: Vec<String>,
    pub domains: Vec<String>,
    pub fresh: bool,
}

#[derive(Debug, Deserialize)]
struct QueryFile {
    #[allow(dead_code)]
    source: String,
    set_hash: String,
    #[allow(dead_code)]
    fresh_categories: Vec<String>,
    queries: Vec<Query>,
}

#[derive(Clone, Debug)]
pub struct QuerySuite {
    pub queries: Vec<Query>,
    pub set_hash: String,
}

pub fn agents_suite() -> QuerySuite {
    let parsed: QueryFile = serde_json::from_str(AGENTS_JSON).expect("embedded agents queries");
    QuerySuite {
        queries: parsed.queries,
        set_hash: parsed.set_hash,
    }
}

pub fn multilingual_suite() -> QuerySuite {
    let parsed: QueryFile =
        serde_json::from_str(LANGUAGES_JSON).expect("embedded language queries");
    QuerySuite {
        queries: parsed.queries,
        set_hash: parsed.set_hash,
    }
}

pub fn suite(multilingual: bool) -> QuerySuite {
    if multilingual {
        multilingual_suite()
    } else {
        agents_suite()
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct DiscoveryCase {
    pub provider: String,
    pub domain: String,
    pub query: String,
    pub lang: String,
    pub patterns: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct DiscoveryFile {
    cases: Vec<DiscoveryCase>,
}

pub fn discovery_cases() -> Vec<DiscoveryCase> {
    let parsed: DiscoveryFile =
        serde_json::from_str(DISCOVERY_JSON).expect("embedded discovery cases");
    parsed.cases
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exported_hashes_match_originals() {
        assert_eq!(agents_suite().set_hash, AGENTS_SET_HASH);
        assert_eq!(multilingual_suite().set_hash, LANGUAGES_SET_HASH);
        assert_eq!(agents_suite().queries.len(), 200);
        assert_eq!(multilingual_suite().queries.len(), 60);

        assert_eq!(discovery_cases().len(), 7);
    }

    #[test]
    fn query_sets_keep_shape_and_domains() {
        let agents = agents_suite();
        assert_eq!(agents.queries.len(), 200);
        assert_eq!(
            agents
                .queries
                .iter()
                .map(|q| q.query.as_str())
                .collect::<std::collections::HashSet<_>>()
                .len(),
            200
        );
        assert_eq!(
            agents.queries.iter().filter(|q| q.lang == "es").count(),
            100
        );
        let domain_re = regex::Regex::new(r"^[a-z0-9.-]+\.[a-z]+$").unwrap();
        for query in &agents.queries {
            assert_eq!(
                query.fresh,
                FRESH_CATEGORIES.contains(&query.cat.as_str()),
                "{}",
                query.id
            );
            for domain in &query.domains {
                assert!(domain_re.is_match(domain), "{}: {domain}", query.id);
            }
        }
        let languages = multilingual_suite();
        assert_eq!(languages.queries.len(), 60);
        assert_eq!(
            languages
                .queries
                .iter()
                .map(|q| q.id.as_str())
                .collect::<std::collections::HashSet<_>>()
                .len(),
            60
        );
        for lang in ["en", "es", "it", "fr", "de", "pt"] {
            assert_eq!(
                languages.queries.iter().filter(|q| q.lang == lang).count(),
                10
            );
        }
    }
}
