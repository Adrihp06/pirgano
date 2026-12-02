use url::Url;

const TRACKING_PARAMS: &[&str] = &[
    "utm_source",
    "utm_medium",
    "utm_campaign",
    "utm_term",
    "utm_content",
    "utm_id",
    "fbclid",
    "gclid",
    "dclid",
    "msclkid",
    "mc_cid",
    "mc_eid",
    "ref",
    "ref_src",
    "igshid",
    "si",
];

/// Normalize a URL for deduplication: strip fragments, strip tracking query params,
/// sort remaining query params, lowercase scheme/host, trim redundant trailing slash.
pub fn normalize_url(raw: &str) -> Option<String> {
    let mut parsed = Url::parse(raw.trim()).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }

    parsed.set_fragment(None);

    let mut pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(k, _)| {
            let kl = k.to_ascii_lowercase();
            !TRACKING_PARAMS.iter().any(|t| *t == kl) && !kl.starts_with("utm_")
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    pairs.sort();

    if pairs.is_empty() {
        parsed.set_query(None);
    } else {
        let mut qp = parsed.query_pairs_mut();
        qp.clear();
        for (k, v) in pairs {
            qp.append_pair(&k, &v);
        }
    }

    let mut out = parsed.to_string();
    if out.ends_with('/') && parsed.path() != "/" && parsed.query().is_none() {
        out.pop();
    }
    Some(out)
}

pub fn extract_domain(raw: &str) -> String {
    Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .map(|h| h.strip_prefix("www.").unwrap_or(&h).to_string())
        .unwrap_or_default()
}

pub fn domain_matches_filter(domain: &str, allow: &[String], deny: &[String]) -> bool {
    let d = domain.to_ascii_lowercase();
    if deny.iter().any(|x| {
        let xl = x.to_ascii_lowercase();
        d == xl || d.ends_with(&format!(".{xl}"))
    }) {
        return false;
    }
    if allow.is_empty() {
        return true;
    }
    allow.iter().any(|x| {
        let xl = x.to_ascii_lowercase();
        d == xl || d.ends_with(&format!(".{xl}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_strips_tracking_and_fragment() {
        let norm = normalize_url(
            "https://Example.com/post/hello/?utm_source=x&b=2&a=1&fbclid=zzz#section",
        )
        .unwrap();
        assert_eq!(norm, "https://example.com/post/hello/?a=1&b=2");
    }

    #[test]
    fn test_domain_filter() {
        assert!(domain_matches_filter(
            "en.wikipedia.org",
            &["wikipedia.org".into()],
            &[]
        ));
        assert!(!domain_matches_filter(
            "spam.example.com",
            &[],
            &["example.com".into()]
        ));
    }
}
