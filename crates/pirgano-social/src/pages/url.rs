use anyhow::{Result, bail};
use regex::Regex;
use std::sync::LazyLock;

const SITES: [&str; 4] = [
    "www.tiktok.com",
    "www.youtube.com",
    "www.instagram.com",
    "www.reddit.com",
];

#[derive(Debug, Clone)]
pub struct SplitUrl {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

fn clean_url(input: &str) -> String {
    let trimmed = input.trim_start_matches(|c: char| c <= '\u{20}');
    trimmed
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect()
}

fn is_scheme_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
}

pub fn split_url(
    input: &str,
    default_scheme: Option<&str>,
) -> std::result::Result<SplitUrl, String> {
    let mut url = clean_url(input);
    let mut scheme = default_scheme
        .unwrap_or("")
        .trim_matches(|c: char| c <= '\u{20}')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect::<String>();
    if let Some(colon) = url.find(':')
        && colon > 0
    {
        let candidate = &url[..colon];
        let mut chars = candidate.chars();
        if chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.all(is_scheme_char) {
            scheme = candidate.to_ascii_lowercase();
            url = url[colon + 1..].to_owned();
        }
    }
    let mut netloc = String::new();
    if url.starts_with("//") {
        let bytes = url.as_bytes();
        let mut delim = bytes.len();
        for (i, &b) in bytes.iter().enumerate().skip(2) {
            if matches!(b, b'/' | b'?' | b'#') {
                delim = i;
                break;
            }
        }
        netloc = url[2..delim].to_owned();
        url = url[delim..].to_owned();
        if netloc.contains('[') != netloc.contains(']') {
            return Err("Invalid IPv6 URL".to_owned());
        }
    }
    let mut fragment = String::new();
    if let Some((before, after)) = url.split_once('#') {
        fragment = after.to_owned();
        url = before.to_owned();
    }
    let mut query = String::new();
    if let Some((before, after)) = url.split_once('?') {
        query = after.to_owned();
        url = before.to_owned();
    }
    Ok(SplitUrl {
        scheme,
        netloc,
        path: url,
        query,
        fragment,
    })
}

fn urlunsplit(scheme: &str, netloc: &str, path: &str, query: &str, fragment: &str) -> String {
    let mut url = path.to_owned();
    if !netloc.is_empty() {
        if !url.is_empty() && !url.starts_with('/') {
            url.insert(0, '/');
        }
        url = format!("//{netloc}{url}");
    } else if url.starts_with("//") {
        url = format!("//{url}");
    }
    if !scheme.is_empty() {
        url = format!("{scheme}:{url}");
    }
    if !query.is_empty() {
        url.push('?');
        url.push_str(query);
    }
    if !fragment.is_empty() {
        url.push('#');
        url.push_str(fragment);
    }
    url
}

pub fn urljoin(base: &str, other: &str) -> std::result::Result<String, String> {
    if base.is_empty() {
        return Ok(other.to_owned());
    }
    if other.is_empty() {
        return Ok(base.to_owned());
    }
    let b = split_url(base, None)?;
    let u = split_url(other, Some(&b.scheme))?;
    if u.scheme != b.scheme || u.scheme != "https" {
        return Ok(other.to_owned());
    }
    let mut netloc = u.netloc.clone();
    if !netloc.is_empty() {
        return Ok(urlunsplit(
            &u.scheme,
            &netloc,
            &u.path,
            &u.query,
            &u.fragment,
        ));
    }
    netloc = b.netloc.clone();
    if u.path.is_empty() {
        let path = b.path.clone();
        let query = if u.query.is_empty() {
            b.query.clone()
        } else {
            u.query.clone()
        };
        return Ok(urlunsplit(&u.scheme, &netloc, &path, &query, &u.fragment));
    }
    let segments: Vec<&str> = if u.path.starts_with('/') {
        u.path.split('/').collect()
    } else {
        let mut base_parts: Vec<&str> = b.path.split('/').collect();
        if base_parts.last() != Some(&"") {
            base_parts.pop();
        }
        let mut combined = base_parts;
        combined.extend(u.path.split('/'));
        let n = combined.len();
        if n >= 2 {
            let middle: Vec<&str> = combined[1..n - 1]
                .iter()
                .copied()
                .filter(|s| !s.is_empty())
                .collect();
            let mut rebuilt = Vec::with_capacity(middle.len() + 2);
            rebuilt.push(combined[0]);
            rebuilt.extend(middle);
            rebuilt.push(combined[n - 1]);
            combined = rebuilt;
        }
        combined
    };
    let last_seg = segments.last().copied().unwrap_or("");
    let mut resolved: Vec<&str> = Vec::new();
    for seg in segments {
        if seg == ".." {
            resolved.pop();
        } else if seg == "." {
            continue;
        } else {
            resolved.push(seg);
        }
    }
    if last_seg == "." || last_seg == ".." {
        resolved.push("");
    }
    let path = if resolved.is_empty() {
        "/".to_owned()
    } else {
        resolved.join("/")
    };
    let path = if path.is_empty() {
        "/".to_owned()
    } else {
        path
    };
    Ok(urlunsplit(&u.scheme, &netloc, &path, &u.query, &u.fragment))
}

fn unquote_plus_bytes(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = hex_val(bytes[i + 1]);
                let lo = hex_val(bytes[i + 2]);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn query_values(query: &str, wanted: &str) -> Vec<String> {
    let mut out = Vec::new();
    if query.is_empty() {
        return out;
    }
    for segment in query.split('&') {
        if segment.is_empty() {
            continue;
        }
        let (raw_name, raw_value) = match segment.split_once('=') {
            Some((name, value)) => (name, value),
            None => (segment, ""),
        };
        let name = String::from_utf8_lossy(&unquote_plus_bytes(raw_name)).into_owned();
        if name != wanted {
            continue;
        }
        let value = String::from_utf8_lossy(&unquote_plus_bytes(raw_value)).into_owned();
        out.push(value);
    }
    out
}

static YOUTU_BE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A/([a-zA-Z0-9_-]{11})/?\z").expect("valid youtu.be pattern"));
static YOUTUBE_SHORT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A/(?:shorts|embed|live)/([a-zA-Z0-9_-]{11})/?\z")
        .expect("valid youtube short pattern")
});
static VIDEO_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[a-zA-Z0-9_-]{11}\z").expect("valid video id pattern"));
static TIKTOK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A/@([\w.-]+)/video/([0-9]+)/?\z").expect("valid tiktok pattern")
});
static INSTAGRAM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A/(?:[a-zA-Z0-9_.]+/)?(?:reel|p)/([A-Za-z0-9_-]+)/?\z")
        .expect("valid instagram pattern")
});
static REDDIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A/r/([\w.-]+)/comments/([a-zA-Z0-9]+)(?:/[^/]*)*/?\z")
        .expect("valid reddit pattern")
});

pub fn identity(url: &str) -> Result<Vec<String>> {
    let u = split_url(url, None).map_err(anyhow::Error::msg)?;
    if u.scheme == "https"
        && u.netloc == "youtu.be"
        && u.fragment.is_empty()
        && let Some(caps) = YOUTU_BE_RE.captures(&u.path)
    {
        return Ok(vec!["youtube".to_owned(), caps[1].to_owned()]);
    }
    if u.scheme != "https" || !SITES.contains(&u.netloc.as_str()) || !u.fragment.is_empty() {
        bail!("use a canonical public post URL");
    }
    match u.netloc.as_str() {
        "www.youtube.com" => {
            if let Some(caps) = YOUTUBE_SHORT_RE.captures(&u.path) {
                return Ok(vec!["youtube".to_owned(), caps[1].to_owned()]);
            }
            if u.path == "/watch" {
                let ids = query_values(&u.query, "v");
                if ids.len() == 1 && VIDEO_ID_RE.is_match(&ids[0]) {
                    return Ok(vec!["youtube".to_owned(), ids[0].clone()]);
                }
            }
        }
        "www.tiktok.com" => {
            if let Some(caps) = TIKTOK_RE.captures(&u.path) {
                return Ok(vec![
                    "tiktok".to_owned(),
                    caps[2].to_owned(),
                    crate::pages::util::casefold(&caps[1]),
                ]);
            }
        }
        "www.instagram.com" => {
            if let Some(caps) = INSTAGRAM_RE.captures(&u.path) {
                return Ok(vec!["instagram".to_owned(), caps[1].to_owned()]);
            }
        }
        "www.reddit.com" => {
            if let Some(caps) = REDDIT_RE.captures(&u.path) {
                return Ok(vec![
                    "reddit".to_owned(),
                    caps[2].to_ascii_lowercase(),
                    crate::pages::util::casefold(&caps[1]),
                ]);
            }
        }
        _ => {}
    }
    bail!("unsupported public post URL")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities() {
        assert_eq!(
            identity("https://youtu.be/0123456789A").unwrap(),
            vec!["youtube", "0123456789A"]
        );
        assert_eq!(
            identity("https://www.youtube.com/shorts/0123456789A/").unwrap(),
            vec!["youtube", "0123456789A"]
        );
        assert_eq!(
            identity("https://www.youtube.com/watch?v=0123456789A").unwrap(),
            vec!["youtube", "0123456789A"]
        );
        assert_eq!(
            identity("https://www.tiktok.com/@Sample/video/000123/").unwrap(),
            vec!["tiktok", "000123", "sample"]
        );
        assert_eq!(
            identity("https://www.instagram.com/Writer/reel/Ab34/").unwrap(),
            vec!["instagram", "Ab34"]
        );
        assert_eq!(
            identity("https://www.reddit.com/r/Travel/comments/AbC/example/").unwrap(),
            vec!["reddit", "abc", "travel"]
        );
        assert!(identity("https://www.youtube.com/watch?v=0123456789A&v=0123456789A").is_err());
        assert!(identity("https://www.youtu.be/0123456789A").is_err());
        assert!(identity("https://www.instagram.com/reel/Ab34/#x").is_err());
        assert!(identity("http://www.instagram.com/reel/Ab34/").is_err());
        assert!(identity("https://www.instagram.com/reel/Ab34/../x").is_err());
    }

    #[test]
    fn joins_like_python() {
        assert_eq!(
            urljoin("https://www.instagram.com/reel/Ab34/", "/p/Ab34/").unwrap(),
            "https://www.instagram.com/p/Ab34/"
        );
        assert_eq!(
            urljoin(
                "https://www.instagram.com/reel/Ab34/",
                "https://EVIL.example/x"
            )
            .unwrap(),
            "https://EVIL.example/x"
        );
        assert_eq!(
            urljoin("https://www.instagram.com/reel/Ab34/", "").unwrap(),
            "https://www.instagram.com/reel/Ab34/"
        );
        assert_eq!(
            urljoin("https://www.instagram.com/reel/Ab34/", "?x").unwrap(),
            "https://www.instagram.com/reel/Ab34/?x"
        );
    }
}
