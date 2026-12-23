//! Parsing and evaluating robots.txt rules, with no transport dependencies.

#[derive(Debug, Clone, Default)]
pub struct RobotsRules {
    rules: Vec<Rule>,
    strict_globs: bool,
    pub sitemaps: Vec<String>,
}

#[derive(Debug, Clone)]
struct Rule {
    allow: bool,
    pattern: String,
}

impl RobotsRules {
    /// A strict 200 response check for callers that must fail closed on an unavailable policy.
    /// An actual empty or comment-only text file is valid; JSON, HTML, and malformed bytes are not.
    pub fn from_http_200(content_type: &str, body: &[u8], agent: &str) -> Option<Self> {
        let mime = content_type.split(';').next()?.trim();
        if !mime.is_empty() && !mime.eq_ignore_ascii_case("text/plain") {
            return None;
        }
        let text = std::str::from_utf8(body)
            .ok()?
            .trim_start_matches('\u{feff}');
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
        {
            return None;
        }
        let mut group = false;
        let mut recognized = false;
        let mut nonempty = false;
        for raw in text.lines() {
            let line = raw.split('#').next()?.trim();
            if line.is_empty() {
                continue;
            }
            nonempty = true;
            let (key, value) = line.split_once(':')?;
            let key = key.trim();
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return None;
            }
            let value = value.trim();
            match key.to_ascii_lowercase().as_str() {
                "user-agent" if unambiguous_agent(value, agent) => {
                    group = true;
                    recognized = true;
                }
                "allow" | "disallow" if group && (value.is_empty() || value.starts_with('/')) => {}
                // Some publishers use an implicit any-path prefix. Keep the
                // entire glob in the matcher. Never extend Allow this way.
                "disallow" if group && value.starts_with('*') => {}
                "user-agent" | "allow" | "disallow" => return None,
                "sitemap" if value.starts_with("https://") || value.starts_with("http://") => {
                    recognized = true
                }
                _ => {}
            }
        }
        if nonempty && !recognized {
            return None;
        }
        let mut policy = Self::parse(text, agent);
        // A nonstandard denial must never lose a tie to Allow: /.
        policy.strict_globs = true;
        Some(policy)
    }

    /// Parse robots.txt selecting rules matching `agent_token` (e.g. "pirgano") or fallback "*".
    pub fn parse(body: &str, agent_token: &str) -> Self {
        let agent_lc = agent_token.to_ascii_lowercase();
        let mut sitemaps = Vec::new();
        let mut specific_rules = Vec::new();
        let mut matched_specific = false;
        let mut wildcard_rules = Vec::new();

        #[derive(PartialEq)]
        enum Scope {
            None,
            Specific,
            Wildcard,
            Other,
        }

        let mut scope = Scope::None;
        let mut seen_rule_in_group = false;

        for raw_line in body.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((key_raw, val_raw)) = line.split_once(':') else {
                continue;
            };
            let key = key_raw.trim().to_ascii_lowercase();
            let val = val_raw.trim();

            match key.as_str() {
                "sitemap" => {
                    if val.starts_with("http://") || val.starts_with("https://") {
                        sitemaps.push(val.to_string());
                    }
                }
                "user-agent" => {
                    if seen_rule_in_group {
                        scope = Scope::None;
                        seen_rule_in_group = false;
                    }
                    let ua = val.to_ascii_lowercase();
                    if ua == agent_lc || agent_lc.starts_with(&ua) && ua != "*" && !ua.is_empty() {
                        scope = Scope::Specific;
                        matched_specific = true;
                    } else if ua == "*" && scope != Scope::Specific {
                        scope = Scope::Wildcard;
                    } else if scope == Scope::None {
                        scope = Scope::Other;
                    }
                }
                "allow" | "disallow" => {
                    seen_rule_in_group = true;
                    if val.is_empty() {
                        continue;
                    }
                    let rule = Rule {
                        allow: key == "allow",
                        pattern: val.to_string(),
                    };
                    match scope {
                        Scope::Specific => specific_rules.push(rule),
                        Scope::Wildcard => wildcard_rules.push(rule),
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        let rules = if matched_specific {
            specific_rules
        } else {
            wildcard_rules
        };

        Self {
            rules,
            sitemaps,
            strict_globs: false,
        }
    }

    /// RFC 9309 longest-match Allow/Disallow check (Allow wins ties).
    pub fn is_allowed(&self, path_and_query: &str) -> bool {
        let mut best_len: Option<usize> = None;
        let mut best_allow = true;

        for rule in &self.rules {
            if pattern_matches(&rule.pattern, path_and_query) {
                if self.strict_globs && !rule.allow && rule.pattern.starts_with('*') {
                    return false;
                }
                let len = rule.pattern.len();
                match best_len {
                    None => {
                        best_len = Some(len);
                        best_allow = rule.allow;
                    }
                    Some(prev) if len > prev || (len == prev && rule.allow) => {
                        best_len = Some(len);
                        best_allow = rule.allow;
                    }
                    _ => {}
                }
            }
        }
        best_allow
    }
}

// Tolerate product names with vendor punctuation, versions, spaces or
// a terminal wildcard only if they cannot designate this crawler. Do not
// discard a malformed group and accidentally join it to the previous one.
fn unambiguous_agent(value: &str, agent: &str) -> bool {
    if value == "*"
        || (!value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    {
        return true;
    }
    let product = value.strip_suffix('*').unwrap_or(value);
    if product.is_empty()
        || product.len() > 256
        || !product.as_bytes()[0].is_ascii_alphanumeric()
        || !product
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b' '))
    {
        return false;
    }
    let token = agent.to_ascii_lowercase();
    !product
        .split([' ', '/', '.'])
        .filter(|p| !p.is_empty())
        .any(|part| {
            let part = part.to_ascii_lowercase();
            token.starts_with(&part) || part.contains(&token)
        })
}

#[cfg(test)]
mod strict_tests {
    use super::RobotsRules;

    #[test]
    fn extended_products_keep_group_boundaries_and_negative_globs() {
        for other in ["Other Spider", "vendor.bot", "Scanner/2.0", "OtherBot*"] {
            let text = format!(
                "User-agent: {other}\nAllow: /\nUser-agent: *\nAllow: /\nDisallow: */private/*\nDisallow: *?secret=\n"
            );
            let policy =
                RobotsRules::from_http_200("text/plain", text.as_bytes(), "pirgano").unwrap();
            assert!(policy.is_allowed("/news"));
            assert!(!policy.is_allowed("/news/private/file"));
            assert!(!policy.is_allowed("/news?secret=1"));
        }
        for invalid in [
            "pirgano/1.0",
            "Pirg*",
            "Other pirgano",
            "*bot",
            "Other, *",
            "Other\nAllow: *",
        ] {
            let text = format!("User-agent: {invalid}\nDisallow: /");
            assert!(RobotsRules::from_http_200("text/plain", text.as_bytes(), "pirgano").is_none());
        }
        let policy = RobotsRules::from_http_200(
            "text/plain",
            b"User-agent: *\nAllow: /\nDisallow: *",
            "pirgano",
        )
        .unwrap();
        assert!(!policy.is_allowed("/"));
    }

    #[test]
    fn invalid_bodies_do_not_imply_permission() {
        for (media, body) in [
            ("application/json", &b"{}"[..]),
            ("text/plain", b"{\"error\":\"down\"}"),
            ("text/plain", b"Service unavailable"),
            ("text/plain", b"Allow: /"),
            ("text/plain", b"User-agent: *\nDisallow: /\xff"),
        ] {
            assert!(RobotsRules::from_http_200(media, body, "pirgano").is_none());
        }
        assert!(
            RobotsRules::from_http_200("text/plain", b"\n# intentionally empty", "pirgano")
                .unwrap()
                .is_allowed("/")
        );
        assert!(
            !RobotsRules::from_http_200(
                "text/plain; charset=utf-8",
                b"User-agent: *\nDisallow: /closed\n",
                "pirgano"
            )
            .unwrap()
            .is_allowed("/closed/page")
        );
    }
}

fn pattern_matches(pattern: &str, path: &str) -> bool {
    let (pat, must_end) = match pattern.strip_suffix('$') {
        Some(p) => (p, true),
        None => (pattern, false),
    };

    if !pat.contains('*') {
        return if must_end {
            path == pat
        } else {
            path.starts_with(pat)
        };
    }

    let parts: Vec<&str> = pat.split('*').collect();
    let mut idx = 0usize;
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if i == 0 && !pattern.starts_with('*') {
            if !path[idx..].starts_with(part) {
                return false;
            }
            idx += part.len();
        } else if let Some(pos) = path[idx..].find(part) {
            idx += pos + part.len();
        } else {
            return false;
        }
    }

    if must_end {
        if let Some(last) = parts.last().filter(|s| !s.is_empty()) {
            return path.ends_with(last);
        }
    }
    true
}
