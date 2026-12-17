//! Search a small set of publishers' own indexes locally. No query is sent to the publisher.
#[cfg(test)]
mod catalogue_tests;
mod html;
use super::{ProviderQuery, RawHit, SearchProvider};
use crate::query_focus::localize_technical_query;
use async_trait::async_trait;
use pirgano_core::Result;
use pirgano_fetch::Fetcher;
use std::cmp::Reverse;
use std::collections::HashSet;
use url::Url;

pub struct OfficialDocs(pub Fetcher);

const MAX_TERMS: usize = 16;
const MAX_RESULTS: usize = 3;

fn source(word: &str) -> Option<&'static str> {
    Some(match word {
        "python" | "python3" => "https://docs.python.org/3/searchindex.js",
        "docker" => "https://docs.docker.com/sitemap.xml",
        "git" => "https://git-scm.com/sitemap.xml",
        "kubernetes" | "k8s" | "kubectl" => "https://kubernetes.io/en/sitemap.xml",
        "nodejs" | "node.js" => "https://nodejs.org/llms.txt",
        "redis" => "https://redis.io/llms.txt",
        "react" | "reactjs" => "https://react.dev/llms.txt",
        "pandas" => "https://pandas.pydata.org/docs/searchindex.js",
        "numpy" => "https://numpy.org/doc/stable/searchindex.js",
        "mcp" => "https://modelcontextprotocol.io/llms.txt",
        "owasp" => "https://cheatsheetseries.owasp.org/sitemap.xml",
        "gitlab" => "https://docs.gitlab.com/llms.txt",
        "next.js" | "nextjs" => "https://nextjs.org/docs/llms.txt",
        "vue" | "vuejs" | "vue.js" => "https://vuejs.org/llms.txt",
        "mariadb" => "https://mariadb.com/docs/llms.txt",
        "kotlin" => "https://kotlinlang.org/docs/sitemap.xml",
        "flask" => "https://flask.palletsprojects.com/en/stable/searchindex.js",
        "openssl" => "https://docs.openssl.org/master/sitemap.xml",
        "postgres" | "postgresql" => "https://www.postgresql.org/docs/current/bookindex.html",
        "sqlite" | "sqlite3" => "https://www.sqlite.org/doclist.html",
        "nginx" => "https://nginx.org/en/docs/",
        "typescript" => "https://www.typescriptlang.org/docs/",
        "rust" => "https://doc.rust-lang.org/std/all.html",
        "php" => "https://www.php.net/manual/en/indexes.functions.php",
        "golang" => "https://pkg.go.dev/std",
        "bash" => "https://www.gnu.org/software/bash/manual/html_node/",
        "curl" => "https://curl.se/docs/manpage.html",
        _ => return None,
    })
}

pub(crate) fn project_name(word: &str) -> bool {
    source(&word.to_ascii_lowercase()).is_some()
}

pub(crate) fn index(raw: &str) -> Option<&'static str> {
    // An excluded project or a flag such as --git must never select a host.
    let stripped = super::strip_search_operators(raw);
    let query = stripped.as_str();
    // Prefer a library's own index to its underlying language.
    if crate::providers::releases::relevant(query)
        && !query.split_whitespace().any(|w| {
            matches!(
                crate::engine::fold_basic(w).as_str(),
                "docs" | "documentation" | "documentacion"
            )
        })
    {
        return None;
    }
    let lower = query.to_ascii_lowercase();
    if lower.contains("model context protocol") {
        return source("mcp");
    }
    if query
        .split_whitespace()
        .any(|w| w.trim_matches(['?', ',', '.']) == "Go")
        && query.split_whitespace().any(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "package"
                    | "func"
                    | "funcion"
                    | "module"
                    | "stdlib"
                    | "context"
                    | "goroutine"
                    | "interface"
                    | "struct"
                    | "imports"
            )
        })
    {
        return source("golang");
    }
    let mut fallback = None;
    let preferred = query.split_whitespace().find_map(|raw| {
        let token = raw
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_ascii_lowercase();
        let index = source(&token).or_else(|| token.split(['-', '_', '.']).find_map(source))?;
        if matches!(
            token.as_str(),
            "python" | "python3" | "rust" | "php" | "bash" | "typescript"
        ) {
            fallback.get_or_insert(index);
            return None;
        }
        Some(index)
    });
    preferred.or(fallback)
}

fn looks_like_html(body: &str) -> bool {
    let head: String = body.trim_start().chars().take(64).collect();
    let head = head.to_ascii_lowercase();
    head.starts_with("<!doctype html") || head.starts_with("<html")
}

fn decode_basic_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn describe(index: &Url, raw_url: &str) -> String {
    let host = index.host_str().unwrap_or_default();
    let Some(parsed) = Url::parse(raw_url).ok() else {
        return format!("Official documentation on {host}");
    };
    let mut parts: Vec<String> = parsed
        .path()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| {
            segment
                .trim_end_matches(".html")
                .trim_end_matches(".md")
                .replace(['-', '_'], " ")
        })
        .filter(|segment| !segment.trim().is_empty())
        .collect();
    if parts.len() > 6 {
        parts = parts.split_off(parts.len() - 6);
    }
    if parts.is_empty() {
        format!("Official documentation on {host}")
    } else {
        format!("Documentation path on {host} · {}", parts.join(" › "))
    }
}

fn entries(index: &Url, body: &str) -> Vec<RawHit> {
    if !matches!(
        index.path().rsplit_once('.'),
        Some((_, "txt" | "xml" | "js"))
    ) {
        return html::links(index, body);
    }
    if index.path().ends_with(".js") {
        return pirgano_fetch::map::sphinx_pages(body, index)
            .into_iter()
            .map(|p| RawHit::simple(p.url, p.title.unwrap_or_default(), String::new(), None))
            .collect();
    }
    if index.path().ends_with(".xml") {
        let host = index.host_str().unwrap_or_default();
        return pirgano_fetch::map::parse_sitemap_xml(body)
            .0
            .into_iter()
            .filter_map(|(raw_url, _)| {
                let parsed = Url::parse(&raw_url).ok()?;
                if parsed.origin() != index.origin()
                    || !matches!(parsed.scheme(), "http" | "https")
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                {
                    return None;
                }
                let path = parsed.path();
                if host == "git-scm.com"
                    && (!path.starts_with("/docs/") || path.matches('/').count() != 2)
                {
                    return None;
                }
                if host == "kubernetes.io"
                    && !(path.starts_with("/docs/") || path.starts_with("/en/docs/"))
                {
                    return None;
                }
                let title = path
                    .trim_end_matches('/')
                    .trim_end_matches(".html")
                    .rsplit('/')
                    .find(|segment| !segment.is_empty())?
                    .replace(['-', '_'], " ");
                Some(RawHit::simple(parsed.into(), title, String::new(), None))
            })
            .collect();
    }
    // Some generated navigation catalogues publish one bare Markdown link
    // per line. Prefer an explicit list when present so introductory links
    // in a regular llms.txt do not turn into additional search results.
    let listed_link = |s: &str| s.starts_with("- [") || s.starts_with("* [");
    let list = body.lines().any(|line| listed_link(line.trim_start()));
    body.lines()
        .filter_map(|line| {
            let line = line.trim();
            let rest = if list {
                line.strip_prefix("- [")
                    .or_else(|| line.strip_prefix("* ["))?
            } else {
                line.strip_prefix('[')?
            };
            let (title, link) = rest.split_once("](")?;
            let (href, desc) = link.split_once(')')?;
            if !list
                && (!desc.trim().is_empty() && !desc.trim_start().starts_with(':')
                    || title.trim().is_empty()
                    || href.trim().is_empty()
                    || href.trim_start().starts_with('#'))
            {
                return None;
            }
            let url = index.join(href).ok()?;
            if url.origin() != index.origin()
                || !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return None;
            }
            let title = collapse_ws(&decode_basic_entities(title.trim()));
            let desc = collapse_ws(decode_basic_entities(desc).trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, ':' | '-' | '–' | '—')
            }));
            let snippet = if desc.is_empty() {
                String::new()
            } else {
                desc.chars().take(400).collect()
            };
            Some(RawHit::simple(url.into(), title, snippet, None))
        })
        .collect()
}

fn flush_token(current: &mut String, out: &mut Vec<String>) {
    if current.is_empty() {
        return;
    }
    let folded = crate::engine::fold_basic(current);
    if !folded.is_empty() {
        out.push(folded);
    }
    current.clear();
}

fn fold_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for ch in input.chars() {
        if !ch.is_alphanumeric() {
            flush_token(&mut current, &mut tokens);
            prev_lower = false;
            continue;
        }
        if prev_lower && ch.is_uppercase() {
            flush_token(&mut current, &mut tokens);
        }
        current.push(ch);
        prev_lower = ch.is_lowercase();
    }
    flush_token(&mut current, &mut tokens);
    tokens
}

// Keep only the name of a long command line option. Values may be sensitive,
// and neither the option nor its value should select a publisher to contact.
fn long_options(raw: &str) -> impl Iterator<Item = &str> {
    raw.split_whitespace().filter_map(|token| {
        let name = token.split('=').next()?.strip_prefix("--")?;
        (name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
        .then_some(name)
    })
}

fn query_terms(raw: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut seen = HashSet::new();
    let mut query = super::strip_search_operators(raw);
    for flag in long_options(raw) {
        query.push_str(" --");
        query.push_str(flag);
    }
    let normalized = localize_technical_query(&query);
    let is_protocol = query
        .to_ascii_lowercase()
        .contains("model context protocol");
    for token in normalized.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if source(&lower).is_some()
            || is_protocol && matches!(lower.as_str(), "model" | "context" | "protocol")
        {
            continue;
        }
        // Paired abbreviations such as CI/CD and IP/ID distinguish otherwise
        // identical titles. Keep filtering unrelated two-letter words.
        let pair = token.split_once('/').is_some_and(|(a, b)| {
            [a, b]
                .iter()
                .all(|s| (2..=4).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_alphabetic()))
        });
        for word in fold_tokens(token) {
            if !pair && word.chars().count() < 3 {
                continue;
            }
            if crate::general_rank::is_stopword(&word) {
                continue;
            }
            if matches!(
                word.as_str(),
                "node" | "nodejs" | "docs" | "documentation" | "latest" | "html" | "official"
            ) {
                continue;
            }
            if seen.insert(word.clone()) {
                terms.push(word);
                if terms.len() >= MAX_TERMS {
                    return terms;
                }
            }
        }
    }
    terms
}

fn token_matches(term: &str, word: &str) -> bool {
    if term == word {
        return true;
    }
    if term.len() < 3 {
        return false;
    }
    let (short, long) = if term.len() <= word.len() {
        (term, word)
    } else {
        (word, term)
    };
    long.strip_suffix('s') == Some(short)
        || long.strip_suffix("ing").is_some_and(|stem| {
            stem == short
                || short.strip_suffix('e') == Some(stem)
                || stem
                    .strip_prefix(short)
                    .is_some_and(|suffix| suffix.chars().count() == 1 && short.ends_with(suffix))
        })
}

// Keep a fixed-size bitset per field instead of retaining a second copy of
// the entire tokenized sitemap while computing document frequencies.
fn matches(text: &str, terms: &[String]) -> u16 {
    let words = fold_tokens(text);
    terms.iter().enumerate().fold(0, |mask, (i, t)| {
        if words.iter().any(|w| token_matches(t, w)) {
            mask | (1 << i)
        } else {
            mask
        }
    })
}

// Match parameter names literally. Splitting on '_' makes 'client_port'
// look like the server's 'port', and English stemming can match 'porting'.
fn has_name(text: &str, name: &str, plural: bool) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| {
            word.eq_ignore_ascii_case(name)
                || (plural
                    && word
                        .strip_suffix(['s', 'S'])
                        .is_some_and(|s| s.eq_ignore_ascii_case(name)))
        })
}

// A publisher can put all its connection flags under a single client
// reference while listing the network ports of individual products by name.
// Recognize only a guide for this exact project, never a third-party client.
fn connection_guide(title: &str, setting: &crate::query_focus::ProjectSetting<'_>) -> bool {
    let Some((name, section)) = title.split_once(' ') else {
        return false;
    };
    matches!(setting.attribute, "port" | "protocol" | "timeout" | "user")
        && name.eq_ignore_ascii_case(setting.project)
        && matches!(
            section.to_ascii_lowercase().as_str(),
            "cli"
                | "command line interface"
                | "command-line interface"
                | "connection settings"
                | "connection parameters"
        )
}

// A lexical URL tie-break puts /2023-01-01/ before /2024-01-01/. Group
// otherwise identical paths by the non-date portions, then prefer an
// explicitly requested edition, or the newest date when none is specified.
// The key gives a total order even when unrelated paths tie.
fn edition_key<'a>(url: &'a str, query: &str) -> (&'a str, &'a str, bool, Reverse<&'a str>) {
    let mut start = 0;
    for part in url.split(['?', '#']).next().unwrap_or_default().split('/') {
        if part.len() == 10
            && part.as_bytes()[4] == b'-'
            && part.as_bytes()[7] == b'-'
            && chrono::NaiveDate::parse_from_str(part, "%Y-%m-%d").is_ok()
        {
            return (
                &url[..start],
                &url[start + part.len()..],
                !query.contains(part),
                Reverse(part),
            );
        }
        start += part.len() + 1;
    }
    (url, "", false, Reverse(""))
}

fn rank(index: &Url, body: &str, query: &str, limit: usize) -> Vec<RawHit> {
    let terms = query_terms(query);
    if terms.is_empty() || limit == 0 {
        return vec![];
    }
    // “Default” alone describes unrelated defaults across the whole manual.
    // When the user names a setting, require its name in the index entry.
    let plain = super::strip_search_operators(query);
    let setting = crate::query_focus::project_setting(&plain);
    // Keep the setting constraint for operator queries, but only broaden
    // natural-language searches to the complementary client reference.
    let allow_guide = limit > 1 && crate::query_focus::project_setting(query).is_some();
    let identifiers: Vec<_> = plain
        .split_whitespace()
        .filter(|word| word.contains('_') && word.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .collect();
    let mut df = [0usize; MAX_TERMS];
    let entries = if index.host_str() == Some("curl.se") {
        let mut sections = html::manual(index, body, &terms.join(" "));
        let options: HashSet<_> = long_options(query).collect();
        if !options.is_empty() {
            sections.retain(|section| {
                section
                    .title
                    .split(|c: char| c.is_whitespace() || c == ',')
                    .filter_map(|word| word.strip_prefix("--"))
                    .any(|name| options.contains(name))
            });
        }
        sections
    } else {
        entries(index, body)
    };
    let corpus = entries.len() as f64;
    let mut guide = None;
    let prepared: Vec<_> = entries
        .into_iter()
        .filter_map(|hit| {
            let url = Url::parse(&hit.url).ok()?;
            if url.origin() != index.origin()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return None;
            }
            if guide.is_none()
                && allow_guide
                && url.query().is_none()
                && setting
                    .as_ref()
                    .is_some_and(|s| connection_guide(&hit.title, s))
            {
                guide = Some(hit.clone());
            }
            let masks = [
                matches(&hit.title, &terms),
                matches(url.path(), &terms),
                matches(&hit.snippet, &terms),
            ];
            let union = masks[0] | masks[1] | masks[2];
            if union == 0 {
                return None;
            }
            let named = |name, plural| {
                [&*hit.title, url.path(), &hit.snippet]
                    .iter()
                    .any(|field| has_name(field, name, plural))
            };
            if setting.as_ref().is_some_and(|s| !named(s.attribute, true))
                || !identifiers.is_empty() && !identifiers.iter().any(|id| named(id, false))
            {
                return None;
            }
            for (i, count) in df.iter_mut().enumerate().take(terms.len()) {
                *count += usize::from(union & (1 << i) != 0);
            }
            Some((hit, masks, union.count_ones()))
        })
        .collect();
    // Rarer terms matter more, and earlier query terms usually name the topic
    // while later ones are qualifiers. URL paths are strongly descriptive in
    // official documentation indexes (for example library/asyncio-task).
    let idf: Vec<f64> = df
        .iter()
        .enumerate()
        .map(|(i, &count)| {
            let base = ((corpus + 1.0) / (count as f64 + 1.0)).ln() + 1.0;
            base / (1.0 + 0.25 * i as f64)
        })
        .collect();

    let mut ranked: Vec<_> = prepared
        .into_iter()
        .map(|(hit, masks, matched)| {
            let score: f64 = masks
                .iter()
                .zip([3.0, 2.0, 2.0])
                .map(|(mask, weight)| {
                    weight
                        * idf
                            .iter()
                            .enumerate()
                            .filter(|(i, _)| mask & (1 << i) != 0)
                            .map(|(_, value)| value)
                            .sum::<f64>()
                })
                .sum();
            let coverage = matched as f64 / terms.len() as f64;
            // Prefer a stable reference over a draft copy of the same item.
            let stage = if hit.url.contains("/draft/") {
                0.75
            } else {
                1.0
            };
            let parameter = setting.as_ref().is_some_and(|s| {
                has_name(&hit.title, s.attribute, false) && has_name(&hit.title, "parameter", false)
            });
            (
                stage * score * (0.55 + 0.45 * coverage) * if parameter { 1.15 } else { 1.0 },
                hit,
            )
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.url.len().cmp(&b.1.url.len()))
            .then_with(|| edition_key(&a.1.url, query).cmp(&edition_key(&b.1.url, query)))
    });
    let mut seen = HashSet::new();
    ranked.retain(|(_, hit)| seen.insert(hit.url.clone()));
    // Supplement a lone literal result. Do not displace a named parameter,
    // fill an empty search, or make another request to discover the guide.
    if ranked.len() == 1
        && let Some(guide) = guide
        && !seen.contains(&guide.url)
    {
        ranked.push((0.0, guide));
    }
    ranked.truncate(limit.min(MAX_RESULTS));

    let host = index.host_str().unwrap_or_default();
    // A short entry such as "Transports" can lose its product identity when
    // results from different sources are merged. Keep the publisher's H1
    // when it is a plain project name mentioned in this query.
    let heading = body
        .trim_start()
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("# "))
        .map(str::trim)
        .filter(|s| {
            index.path().ends_with(".txt")
                && (2..=80).contains(&s.chars().count())
                && s.chars()
                    .all(|c| c.is_alphanumeric() || " .+-_".contains(c))
                && {
                    let name = fold_tokens(s);
                    !name.is_empty() && fold_tokens(query).windows(name.len()).any(|w| w == name)
                }
        });
    ranked
        .into_iter()
        .map(|(_, mut hit)| {
            if hit.snippet.trim().is_empty() {
                hit.snippet = describe(index, &hit.url);
            }
            hit.title = match (hit.title.trim(), heading) {
                ("", _) => host.to_string(),
                (title, Some(h)) if !title.to_lowercase().contains(&h.to_lowercase()) => {
                    format!("{title} · {h} · {host}")
                }
                (title, _) => format!("{title} · {host}"),
            };
            hit
        })
        .collect()
}

#[async_trait]
impl SearchProvider for OfficialDocs {
    fn name(&self) -> &'static str {
        "official_docs"
    }
    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let Some(address) = index(&q.query) else {
            return Ok(vec![]);
        };
        let url = Url::parse(address).expect("fixed documentation index");
        if query_terms(&q.query).is_empty() || q.limit == 0 {
            return Ok(vec![]);
        }
        let key = format!("docs-index:v2:{address}");
        let (base, body) = if let Some(raw) = self.0.cache().get_kv(&key).await
            && let Some((origin, content)) = raw.split_once('\n')
            && let Ok(base) = Url::parse(origin)
            && base.origin() == url.origin()
            && base.username().is_empty()
            && base.password().is_none()
        {
            (base, content.to_string())
        } else {
            let (base, body) = self.0.documentation_index(&url).await?;
            // An HTML challenge served for a machine-readable index is not data.
            if looks_like_html(&body)
                && [".txt", ".js", ".xml"]
                    .iter()
                    .any(|s| url.path().ends_with(s))
            {
                return Ok(vec![]);
            }
            if !body.trim().is_empty() {
                self.0
                    .cache()
                    .put_kv(&key, &format!("{base}\n{body}"), 86400)
                    .await;
            }
            (base, body)
        };
        Ok(rank(&base, &body, &q.query, q.limit))
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_guide_supplements_but_cannot_replace_the_named_setting() {
        let base = Url::parse("https://docs.docker.com/llms.txt").unwrap();
        let body = "- [Default values](/default)\n\
                    - [ThirdParty CLI](/third)\n\
                    - [Docker CLI](https://other.invalid/bad)\n\
                    - [Docker CLI](https://user@docs.docker.com/private)\n\
                    - [Docker CLI](/client?ticket=private)\n\
                    - [Docker CLI](/cli): Local client options.\n\
                    - [Network ports (Cloud)](/cloud): Firewall setup.\n";
        for query in [
            "Docker default port",
            "Puerto predeterminado de Docker",
            "Standardport von Docker",
            "Porta padrão do Docker",
        ] {
            let hits = rank(&base, body, query, 3);
            assert_eq!(hits.len(), 2, "{query}");
            assert!(hits[0].url.ends_with("/cloud"));
            assert_eq!(hits[1].url, "https://docs.docker.com/cli");
            assert_eq!(hits[1].snippet, "Local client options.");
            assert_eq!(rank(&base, body, query, 1)[0].url, hits[0].url);
        }
        assert!(rank(&base, body, "Docker default protocol", 3).is_empty());
        assert!(rank(&base, body, "Docker default encoding", 3).is_empty());
        for query in [
            "Docker default port -proxy",
            "+Docker default port",
            "\"Docker\" default port",
        ] {
            let hits = rank(&base, body, query, 3);
            assert_eq!(hits.len(), 1, "{query}");
            assert!(hits[0].url.ends_with("/cloud"), "{query}");
        }
        let with_more = format!("{body}- [Other ports](/more)");
        let hits = rank(&base, &with_more, "Docker default port", 3);
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|h| !h.url.ends_with("/cli")));
        let named = "- [Docker CLI](/cli): Port and user flags.";
        assert_eq!(rank(&base, named, "Docker default port", 3).len(), 1);
    }

    #[test]
    fn matching_only_default_is_insufficient_for_all_known_projects() {
        let source = "- [Default values](/default)\n- [Certificate format](/format)";
        for project in ["MariaDB", "OpenSSL", "GitLab", "Node.js", "Vue"] {
            let u = Url::parse("https://manual.test/llms.txt").unwrap();
            let q = format!("{project} default port");
            assert!(rank(&u, source, &q, 3).is_empty(), "{q}");
            let query = format!("Formato predeterminado de {project}");
            let hits = rank(&u, source, &query, 3);
            assert_eq!(hits.len(), 1, "{query}");
            assert!(hits[0].url.ends_with("/format"));
        }
    }

    #[test]
    fn paired_abbreviations_preserve_the_topic() {
        let index = Url::parse("https://docs.gitlab.com/llms.txt").unwrap();
        let body = "[Environment variables](/admin/environment_variables): Manage variables.\n\
                    [CI/CD variables](/ci/variables): Manage variables.\n\
                    [CIS variables](/admin/cis): Manage variables.";
        for q in ["GitLab CI/CD variables", "GitLab ci/cd variables"] {
            assert_eq!(
                rank(&index, body, q, 3)[0].url,
                "https://docs.gitlab.com/ci/variables"
            );
        }
        assert!(!token_matches("ci", "cis"));
        assert!(query_terms("GitLab is on it").is_empty());
    }

    #[test]
    fn dated_editions_break_ties_by_recency_or_explicit_request() {
        let index = Url::parse("https://docs.test/llms.txt").unwrap();
        let a = "- [Installation](/ref/2024-03-05/install)";
        let b = "- [Installation](/ref/2024-12-01/install)";
        let c = "- [Installation](/ref/2023-04-04/install)";
        for body in [format!("{a}\n{b}\n{c}"), format!("{c}\n{b}\n{a}")] {
            let hits = rank(&index, &body, "installation", 3);
            assert!(hits[0].url.ends_with("/2024-12-01/install"));
            assert!(hits[1].url.ends_with("/2024-03-05/install"));
            let pinned = rank(&index, &body, "installation 2024-03-05", 3);
            assert!(pinned[0].url.ends_with("/2024-03-05/install"));
        }
        for invalid in [
            "/ref/2025-02-29/guide",
            "/ref/guide?date=2020-01-01",
            "/ref/2024-03-13x/guide",
        ] {
            assert_eq!(edition_key(invalid, "").0, invalid);
        }
    }

    #[test]
    fn generated_navigation_without_bullets_still_requires_a_standalone_same_origin_link() {
        let u = Url::parse("https://docs.gitlab.com/llms.txt").unwrap();
        let raw = "# Example documentation\n\
            [CI/CD variables](https://docs.gitlab.com/ci/variables): Manage variables.\n\
            [Pipeline schedules](/ci/schedules)\n\
            Read [intro](/intro) for details.\n\
            [Read this](/intro) if you have time.\n\
            [Link](https://unrelated.test/external): No\n\
            [Login](https://token@docs.gitlab.com/secret): No\n\
            [Internal](#page): No\n\
            [](/empty): No\n\
            [Blank](): No\n";
        assert_eq!(entries(&u, raw).len(), 2);
        let hits = rank(&u, raw, "GitLab CI/CD variables", 3);
        assert_eq!(hits[0].url, "https://docs.gitlab.com/ci/variables");
        assert_eq!(hits[0].snippet, "Manage variables.");
        let regular = format!("{raw}* [Official guide](/guide)\n");
        let items = entries(&u, &regular);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://docs.gitlab.com/guide");
    }

    #[test]
    fn markdown_catalogues_retain_project_identity_without_inventing_a_snippet() {
        let index = Url::parse("https://manual.test/llms.txt").unwrap();
        let body = "# Atlas DB\n\n- [Deployment](https://manual.test/deployment)\n";
        let result = rank(&index, body, "Atlas DB deployment", 2);
        assert_eq!(result[0].title, "Deployment · Atlas DB · manual.test");
        assert!(result[0].snippet.starts_with("Documentation path"));
        for modified in [
            "# [Link](https://other.invalid)",
            "# Deployment",
            "# Other project",
        ] {
            let result = rank(
                &index,
                &body.replace("# Atlas DB", modified),
                "Atlas DB deployment",
                2,
            );
            assert_eq!(result[0].title, "Deployment · manual.test");
        }
    }

    #[test]
    fn docs_require_a_product_and_an_index_match() {
        assert!(!token_matches("redis", "rediscover"));
        assert!(token_matches("running", "run"));
        assert!(index("digital copyright").is_none());
        let u = Url::parse(index("Node.js Buffer").unwrap()).unwrap();
        let fixture = "- [Buffer](https://nodejs.org/api/buffer.md): Binary data\n- [Buffer](https://other.invalid/buffer): external";
        let hits = rank(&u, fixture, "Node.js Buffer", 3);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].snippet, "Binary data");
        assert!(rank(&u, fixture, "Node.js", 3).is_empty());
    }

    #[test]
    fn book_index_keeps_each_parameter_with_its_own_section() {
        let url = Url::parse(index("PostgreSQL").unwrap()).unwrap();
        let body = r#"<dl>
        <dt>Default, <a class="indexterm" href="ddl-default.html">Default Values</a></dt>
        <dt>inet_client_port, <a class="indexterm" href="info.html">Session Information</a></dt>
        <dt>Oracle, <a class="indexterm" href="porting.html">Porting a Database</a></dt>
        <dt>idle_in_transaction_session_timeout configuration parameter, <a class="indexterm" href="runtime-config-client.html">Statement Behavior</a></dt>
        <dt>listen_addresses configuration parameter, <a class="indexterm" href="runtime-config-connection.html#conn">Connection Settings</a></dt>
        <dt>port configuration parameter, <a class="indexterm" href="runtime-config-connection.html#conn">Connection Settings</a></dt>
        <dt>statement_timeout configuration parameter, <a class="indexterm" href="runtime-config-client.html">Statement Behavior</a></dt>
        </dl>"#;
        for q in [
            "PostgreSQL default port",
            "puerto por defecto de PostgreSQL",
        ] {
            let hits = rank(&url, body, q, 3);
            assert_eq!(hits.len(), 1);
            assert!(
                hits[0]
                    .title
                    .starts_with("port configuration parameter · Connection")
            );
            assert!(hits[0].url.ends_with("/runtime-config-connection.html"));
        }
        let hits = rank(&url, body, "PostgreSQL statement_timeout", 1);
        assert!(hits[0].title.starts_with("statement_timeout"));
        assert!(rank(&url, body, "PostgreSQL default encoding", 3).is_empty());
        assert!(!rank(&url, body, "PostgreSQL default values", 3).is_empty());
    }

    #[test]
    fn html_indexes_keep_scope_and_best_link_text() {
        let q = "PostgreSQL crear indice";
        let url = Url::parse(index(q).unwrap()).unwrap();
        let body = r##"<html><body>
        <a href="#create">CREATE INDEX</a>
        <a href="/blog/post">CREATE INDEX</a>
        <a href="https://attacker.invalid/sql-createindex.html">CREATE INDEX</a>
        <a href="sql-createindex.html#opt">Index parameters</a>
        <a href="sql-createindex.html">CREATE INDEX</a>
        <a href="https://user@www.postgresql.org/docs/current/not.html">CREATE INDEX</a></body></html>"##;
        let result = rank(&url, body, q, 3);
        assert_eq!(result.len(), 1);
        assert_eq!(
            result[0].url,
            "https://www.postgresql.org/docs/current/sql-createindex.html"
        );
        assert!(result[0].title.starts_with("CREATE INDEX"));
        let go = Url::parse(index("Go package context").unwrap()).unwrap();
        let body =
            r#"<a href="/strings@go1.22.1">strings</a><a href="/strings@garbage">strings</a>"#;
        let entries = rank(&go, body, "Go package strings", 3);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].url, "https://pkg.go.dev/strings");
        assert!(index("Go to Florence").is_none());
        assert_eq!(index("Git deshacer el ultimo commit"), source("git"));
        assert_eq!(index("Python pandas merge"), source("pandas"));
        assert_eq!(index("Model Context Protocol tool"), source("mcp"));
        assert_eq!(query_terms("stdio Model Context Protocol"), ["stdio"]);
        assert!(index("latest Python version").is_none());
    }

    #[test]
    fn long_options_select_exact_manual_sections_but_never_publishers() {
        for query in [
            "default port -Redis",
            "client --git",
            "client --config=redis",
        ] {
            assert_eq!(index(query), None, "{query}");
        }
        assert_eq!(index("curl --git=redis"), source("curl"));
        assert_eq!(index("curl -Redis --config=git"), source("curl"));
        assert_eq!(
            long_options("a -- - --9 ---data --a:b --foo=1").collect::<Vec<_>>(),
            ["foo"]
        );
        assert_eq!(
            query_terms("curl --connect-timeout=SECRET"),
            ["connect", "timeout"]
        );
        let url = Url::parse(index("curl").unwrap()).unwrap();
        let body = r#"<html><p class="level0"><span class="nroffip">--connect-timeout-extra</span></p>
            <p class="level1">An entirely different flag.</p>
            <p class="level0"><span class="nroffip">-c, --connect-timeout &lt;seconds&gt;</span></p>
            <p class="level1">Limit connection time.</p></html>"#;
        let hits = rank(&url, body, "curl --connect-timeout=SECRET", 3);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].snippet, "Limit connection time.");
        assert!(rank(&url, body, "curl --connect", 3).is_empty());
    }

    #[test]
    fn manual_excerpt_comes_from_one_section_only() {
        let url = Url::parse(index("curl").unwrap()).unwrap();
        let body = r#"<html><p class="level0"><span class="nroffip">--alpha</span></p>
            <p class="level1">Random first unrelated material</p>
            <p class="level0"><span class="nroffip">--list-only</span></p>
            <p class="level1">Get a directory listing.</p></html>"#;
        let hits = rank(&url, body, "curl directory listing", 3);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].snippet, "Get a directory listing.");
        assert!(hits[0].title.contains("--list-only"));
    }

    #[test]
    fn recognizes_product_aliases_and_rejects_html() {
        assert_eq!(
            index("docker-compose"),
            Some("https://docs.docker.com/sitemap.xml")
        );
        assert_eq!(
            index("Python 3.12 asyncio"),
            Some("https://docs.python.org/3/searchindex.js")
        );
        assert_eq!(index("node.js buffer"), Some("https://nodejs.org/llms.txt"));
        assert!(index("digital copyright").is_none());
        assert!(looks_like_html("  <!DOCTYPE html><html>blocked</html>"));
        assert!(!looks_like_html("<?xml version=\"1.0\"?><urlset/>"));
    }

    #[test]
    fn sitemap_ranks_translated_spanish_queries_with_official_snippets() {
        let u = Url::parse(index("Docker compose").unwrap()).unwrap();
        let fixture = r#"<?xml version="1.0"?><urlset>
            <url><loc>https://docs.docker.com/compose/how-tos/startup-order/</loc></url>
            <url><loc>https://docs.docker.com/engine/install/ubuntu/</loc></url>
            <url><loc>https://other.invalid/compose/how-tos/startup-order/</loc></url>
        </urlset>"#;
        let hits = rank(
            &u,
            fixture,
            "docker compose esperar a que la base de datos este lista antes de arrancar",
            3,
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].url,
            "https://docs.docker.com/compose/how-tos/startup-order/"
        );
        assert!(hits[0].title.ends_with(" · docs.docker.com"));
        assert!(
            hits[0]
                .snippet
                .contains("Documentation path on docs.docker.com")
        );
        assert!(hits[0].snippet.contains("startup order"));
    }

    #[test]
    fn sphinx_pages_keep_relevance_and_source_in_snippet() {
        let u = Url::parse(index("python asyncio").unwrap()).unwrap();
        let fixture = r#"Search.setIndex({"docnames":["library/asyncio-task","tutorial/introduction"],"titles":["Coroutines and Tasks","Introduction"]});"#;
        let hits = rank(&u, fixture, "python asyncio run tasks", 3);
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].url,
            "https://docs.python.org/3/library/asyncio-task.html"
        );
        assert!(hits[0].snippet.contains("docs.python.org"));
        assert!(hits[0].snippet.contains("library"));
    }

    #[test]
    fn named_module_outranks_generic_parallel_tasks() {
        let u = Url::parse(index("python asyncio").unwrap()).unwrap();
        let fixture = r#"Search.setIndex({"docnames":["library/asyncio-task","library/concurrent.futures"],"titles":["Coroutines and Tasks","concurrent.futures — Launching parallel tasks"]});"#;
        for query in [
            "python asyncio ejecutar tareas en paralelo y recoger resultados",
            "python asyncio run tasks concurrently and collect results",
        ] {
            let hits = rank(&u, fixture, query, 3);
            assert_eq!(hits.len(), 2, "{query}");
            assert_eq!(
                hits[0].url,
                "https://docs.python.org/3/library/asyncio-task.html",
                "{query}: {:?}",
                hits.iter().map(|h| &h.url).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn query_terms_translate_spanish_without_keeping_fillers() {
        let terms = query_terms(
            "docker compose esperar a que la base de datos este lista antes de arrancar",
        );
        assert_eq!(
            terms,
            vec!["compose", "wait", "database", "ready", "before", "start"]
        );
        let terms = query_terms("docker compose wait for database healthcheck before starting app");
        assert!(terms.contains(&"compose".to_string()));
        assert!(terms.contains(&"wait".to_string()));
        assert!(terms.contains(&"database".to_string()));
    }
}
