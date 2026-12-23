use moka::future::Cache;
use std::time::Duration;

pub use pirgano_core::robots::RobotsRules;

#[derive(Clone)]
pub struct RobotsCache {
    inner: Cache<String, RobotsRules>,
}

impl RobotsCache {
    pub fn new() -> Self {
        Self {
            inner: Cache::builder()
                .max_capacity(2_048)
                .time_to_live(Duration::from_secs(3_600))
                .build(),
        }
    }

    pub async fn get(&self, origin: &str) -> Option<RobotsRules> {
        self.inner.get(origin).await
    }

    pub async fn insert(&self, origin: String, rules: RobotsRules) {
        self.inner.insert(origin, rules).await;
    }
}

impl Default for RobotsCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_match_and_allow_precedence() {
        let body = r#"
User-agent: *
Disallow: /private/
Allow: /private/public-doc
Disallow: /*.pdf$
Sitemap: https://example.com/sitemap.xml
"#;
        let rules = RobotsRules::parse(body, "pirgano");
        assert!(rules.is_allowed("/articles/hello"));
        assert!(!rules.is_allowed("/private/secret"));
        assert!(rules.is_allowed("/private/public-doc"));
        assert!(!rules.is_allowed("/files/report.pdf"));
        assert_eq!(rules.sitemaps, vec!["https://example.com/sitemap.xml"]);
    }
}

#[test]
fn empty_specific_disallow_overrides_wildcard() {
    let rules = RobotsRules::parse(
        "User-agent: *\nDisallow: /\nUser-agent: pirgano\nDisallow:",
        "pirgano",
    );
    assert!(rules.is_allowed("/listing"));
}
