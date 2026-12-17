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

fn domain_rule(rule: &str) -> Option<url::Host<String>> {
    let name = rule.trim().trim_end_matches('.');
    let host = url::Host::parse(name).ok()?;
    if let url::Host::Domain(label) = &host
        && (label.len() > 253
            || label.split('.').any(|part| {
                part.is_empty()
                    || part.len() > 63
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            }))
    {
        return None;
    }
    Some(host)
}

pub fn valid_domain_filters(allow: &[String], deny: &[String]) -> bool {
    allow
        .iter()
        .chain(deny)
        .all(|rule| domain_rule(rule).is_some())
}

pub fn domain_matches_filter(domain: &str, allow: &[String], deny: &[String]) -> bool {
    if allow.is_empty() && deny.is_empty() {
        return true;
    }
    // Fail closed on malformed rules, including a URL accidentally supplied as
    // a denied domain. DNS absolute names and IDNA aliases share one identity.
    let d = domain.trim_end_matches('.').to_ascii_lowercase();
    let mut permitted = allow.is_empty();
    for (rules, positive) in [(deny, false), (allow, true)] {
        for rule in rules {
            let Some(host) = domain_rule(rule) else {
                return false;
            };
            let label = host.to_string();
            if d == label
                || (matches!(host, url::Host::Domain(_))
                    && d.strip_suffix(&label).is_some_and(|s| s.ends_with('.')))
            {
                if !positive {
                    return false;
                }
                permitted = true;
            }
        }
    }
    !d.is_empty() && permitted
}

fn decode_url_plus_segment(raw: &str) -> String {
    let mut bytes = Vec::with_capacity(raw.len());
    let src = raw.as_bytes();
    let mut i = 0;
    while i < src.len() {
        if src[i] == b'+' {
            bytes.push(b' ');
            i += 1;
        } else if src[i] == b'%' && i + 2 < src.len() {
            if let Ok(hex_str) = std::str::from_utf8(&src[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex_str, 16) {
                    bytes.push(b);
                    i += 3;
                    continue;
                }
            }
            bytes.push(src[i]);
            i += 1;
        } else {
            bytes.push(src[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&bytes)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Extracts `(name, address, Option<(lat, lon)>)` strictly from a resolved map redirect URL
/// (e.g. `https://www.google.com/maps/place/Johnny's+Karaage+Bar,+1+Chome-4-6+Ebisuhigashi,+Osaka/@34.649,135.503,17z/...`)
/// without downloading or scraping any map HTML.
pub fn parse_map_redirect_url(
    final_url: &str,
) -> Option<(String, Option<String>, Option<(f64, f64)>)> {
    let parsed = Url::parse(final_url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host.contains("google.") || !parsed.path().contains("/maps/place/") {
        return None;
    }
    let after_place = parsed.path().split_once("/maps/place/")?.1;
    let raw_place_seg = after_place.split('/').next()?;
    let decoded = decode_url_plus_segment(raw_place_seg);
    if decoded.is_empty() {
        return None;
    }

    let (name, address) = match decoded.split_once(',') {
        Some((n, rest)) => {
            let addr = rest.trim();
            (
                n.trim().to_string(),
                (!addr.is_empty()).then(|| addr.to_string()),
            )
        }
        None => (decoded, None),
    };

    // Parse optional `/@lat,lon` or `!3d<lat>!4d<lon>` coordinates from the URL
    let mut coords = None;
    if let Some((_, at_rest)) = parsed.path().split_once("/@") {
        let mut nums = at_rest.split(',');
        if let (Some(la_s), Some(lo_s)) = (nums.next(), nums.next()) {
            if let (Ok(la), Ok(lo)) = (la_s.parse::<f64>(), lo_s.parse::<f64>()) {
                if (-90.0..=90.0).contains(&la) && (-180.0..=180.0).contains(&lo) {
                    coords = Some((la, lo));
                }
            }
        }
    }
    if coords.is_none() {
        if let Some((_, d3)) = final_url.split_once("!3d") {
            if let Some((la_s, rest)) = d3.split_once("!4d") {
                let lo_s = rest
                    .split(|c: char| !c.is_ascii_digit() && c != '.' && c != '-')
                    .next()
                    .unwrap_or("");
                if let (Ok(la), Ok(lo)) = (la_s.parse::<f64>(), lo_s.parse::<f64>()) {
                    if (-90.0..=90.0).contains(&la) && (-180.0..=180.0).contains(&lo) {
                        coords = Some((la, lo));
                    }
                }
            }
        }
    }

    Some((name, address, coords))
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
        let allow = vec!["ExAmPle.Org.".into()];
        let deny = vec!["blocked.example.org".into()];
        assert!(domain_matches_filter("sub.example.org.", &allow, &deny));
        for rule in [
            "",
            "*.example.org",
            "https://example.org",
            "no..such",
            "localhost:80",
        ] {
            let bad = [rule.to_string()];
            assert!(!valid_domain_filters(&[], &bad));
            assert!(!domain_matches_filter("example.org", &[], &bad));
        }
        assert!(!domain_matches_filter(
            "www.example.org",
            &[],
            &["www.example.org".into()]
        ));
        assert!(domain_matches_filter(
            "example.org",
            &[],
            &["www.example.org".into()]
        ));
        assert!(!domain_matches_filter("otherexample.org", &allow, &deny));
        assert!(!domain_matches_filter(
            "www.BLOCKED.example.org.",
            &allow,
            &deny
        ));
        assert!(domain_matches_filter(
            "xn--bcher-kva.example",
            &["bücher.example".into()],
            &[]
        ));
        assert!(!domain_matches_filter("127.0.0.1", &[], &["127.1".into()]));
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
