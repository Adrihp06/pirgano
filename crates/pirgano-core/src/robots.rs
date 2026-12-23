//! Parsing and evaluating robots.txt rules, with no transport dependencies.

#[derive(Debug, Clone, Default)]
pub struct RobotsRules {
    rules: Vec<Rule>,
    pub sitemaps: Vec<String>,
}

#[derive(Debug, Clone)]
struct Rule {
    allow: bool,
    pattern: String,
}

impl RobotsRules {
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

        Self { rules, sitemaps }
    }

    /// RFC 9309 longest-match Allow/Disallow check (Allow wins ties).
    pub fn is_allowed(&self, path_and_query: &str) -> bool {
        let mut best_len: Option<usize> = None;
        let mut best_allow = true;

        for rule in &self.rules {
            if pattern_matches(&rule.pattern, path_and_query) {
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
