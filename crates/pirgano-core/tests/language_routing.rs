//! Regression floors on the frozen search inputs. Development data, not a held-out test.
use pirgano_core::tokens::detect_language;
use std::collections::BTreeMap;

#[test]
fn short_query_language_by_locale() {
    let mut scores = BTreeMap::<String, (usize, Vec<String>)>::new();
    for corpus in [
        include_str!("../../../tools/bench-search/data/agents_queries.json"),
        include_str!("../../../tools/bench-search/data/agents_languages.json"),
    ] {
        let data: serde_json::Value = serde_json::from_str(corpus).unwrap();
        for row in data["queries"].as_array().unwrap() {
            let expected = row["lang"].as_str().unwrap();
            let found = detect_language(row["query"].as_str().unwrap());
            let (n, misses) = scores.entry(expected.to_string()).or_default();
            *n += 1;
            if found != expected {
                misses.push(format!("{} -> {found}", row["id"]));
            }
        }
    }
    for (lang, expected, max_misses) in [
        ("en", 110, 0),
        ("es", 110, 1),
        ("fr", 10, 0),
        ("it", 10, 0),
        ("pt", 10, 0),
        ("de", 10, 1),
    ] {
        let (n, misses) = &scores[lang];
        assert_eq!(
            *n, expected,
            "new {lang} sample size, check language coverage"
        );
        assert!(misses.len() <= max_misses, "{lang} misses: {misses:?}");
    }
}
