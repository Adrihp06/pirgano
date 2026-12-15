//! Route a query and classify the observed public URLs for one host.
use super::{Kind, Kind::*, RawHit};
use pirgano_core::url_norm::{domain_matches_filter, normalize_url};
use std::borrow::Cow;
use url::Url;

pub(super) fn on(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|s| s.ends_with('.'))
}

fn is_stackexchange(host: &str) -> bool {
    on(host, "stackexchange.com")
        || on(host, "stackoverflow.com")
        || on(host, "superuser.com")
        || on(host, "serverfault.com")
        || on(host, "askubuntu.com")
        || on(host, "mathoverflow.net")
        || on(host, "stackapps.com")
}

fn is_primary_host(host: &str, domain: &str) -> bool {
    matches!(host.strip_suffix(domain), Some("" | "www." | "m."))
        || (domain == "reddit.com" && host == "old.reddit.com")
}

pub(super) fn exact_handle(kind: Kind, terms: &str) -> Option<&str> {
    (kind == People)
        .then(|| {
            terms
                .strip_prefix('@')
                .filter(|h| !h.is_empty() && !h.contains(char::is_whitespace))
        })
        .flatten()
}

fn wrap_for_or(terms: &str) -> Cow<'_, str> {
    if terms.split_whitespace().any(|t| t == "OR") {
        Cow::Owned(format!("({terms})"))
    } else {
        Cow::Borrowed(terms)
    }
}

pub(super) fn build_query(kind: Kind, host: &str, terms: &str) -> String {
    let handle = exact_handle(kind, terms);
    let primary = |domain| is_primary_host(host, domain);
    let path = match kind {
        People if on(host, "linkedin.com") => "/in/",
        People if primary("reddit.com") => "/user/",
        People if is_stackexchange(host) => "/users/",
        People if primary("bsky.app") => "/profile/",
        People if primary("youtube.com") && handle.is_none() => {
            return format!(
                "{} (site:{host}/@ OR site:{host}/c OR site:{host}/channel OR site:{host}/user)",
                wrap_for_or(terms)
            );
        }
        Discussions if is_stackexchange(host) => "/questions/",
        Discussions | Pages if primary("reddit.com") => "/r/",
        _ => "",
    };
    let keywords = if !path.is_empty()
        || ["github.com", "instagram.com", "x.com", "twitter.com"]
            .into_iter()
            .any(primary)
    {
        handle.unwrap_or(terms)
    } else {
        terms
    };
    format!("site:{host}{path} {keywords}")
}

const RESERVED_PROFILE_SLUGS: &[&str] = &[
    "login",
    "signin",
    "signup",
    "register",
    "logout",
    "search",
    "settings",
    "edit",
    "new",
    "all",
    "list",
    "index",
    "index.html",
    "index.php",
    "page",
    "feed",
    "rss",
    "about",
    "contact",
    "careers",
    "jobs",
    "join",
    "current",
    "me",
    "help",
    "privacy",
    "terms",
];

const RESERVED_ROOT_PATHS: &[&str] = &[
    "p",
    "reel",
    "reels",
    "explore",
    "stories",
    "accounts",
    "search",
    "login",
    "signup",
    "settings",
    "about",
    "privacy",
    "terms",
    "help",
    "home",
    "jobs",
    "topics",
    "features",
    "pricing",
    "trending",
    "i",
    "discover",
    "notifications",
    "messages",
    "orgs",
    "users",
    "marketplace",
    "sponsors",
    "enterprise",
    "security",
    "solutions",
    "resources",
    "customer-stories",
    "readme",
    "collections",
    "events",
    "issues",
    "pulls",
    "codespaces",
    "copilot",
    "mobile",
    "contact",
    "site",
    "join",
    "sessions",
    "new",
    "organizations",
    "stars",
    "watching",
    "dashboard",
    "edu",
    "team",
    "why-github",
    "open-source",
    "compose",
    "hashtag",
    "bookmarks",
    "lists",
    "communities",
    "tos",
    "download",
    "intent",
    "share",
    "direct",
    "tv",
    "legal",
    "developer",
    "directory",
    "lite",
    "nametag",
    "challenge",
    "api",
    "oauth",
    "web",
];

const YOUTUBE_TABS: &[&str] = &[
    "videos",
    "shorts",
    "featured",
    "streams",
    "about",
    "playlists",
    "community",
    "posts",
    "live",
    "podcasts",
    "releases",
    "courses",
    "channels",
    "store",
];

// Author archives often appear in indexes as /author/name/page/2/.
// Only collapse a numbered page below an actual author route.
fn author_archive(path: &str) -> Option<&str> {
    let (base, page) = path.trim_end_matches('/').rsplit_once('/')?;
    if page.parse::<u32>().ok()? == 0 || !page.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let base = base.strip_suffix("/page")?;
    let (parent, _) = base.rsplit_once('/')?;
    matches!(
        parent.rsplit('/').next()?,
        "author" | "authors" | "autor" | "autores"
    )
    .then_some(base)
}

fn profile_path(host: &str, path: &str) -> bool {
    let parts: Vec<_> = path.trim_matches('/').split('/').collect();
    let slug = |s: &str| {
        !s.is_empty()
            && s.len() <= 150
            && !s.starts_with('.')
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '%'))
    };
    if is_stackexchange(host) {
        return matches!(parts.as_slice(), ["users", id] | ["users", id, _]
            if !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit()));
    }
    if on(host, "linkedin.com") {
        return matches!(parts.as_slice(), ["in", id] if slug(id));
    }
    if on(host, "instagram.com")
        || on(host, "x.com")
        || on(host, "twitter.com")
        || on(host, "github.com")
    {
        return matches!(parts.as_slice(), [id] if slug(id) && !RESERVED_ROOT_PATHS.contains(id));
    }
    if on(host, "reddit.com") {
        return matches!(parts.as_slice(), ["u" | "user", id] if slug(id));
    }
    if on(host, "youtube.com") || on(host, "tiktok.com") {
        return matches!(parts.as_slice(), [id] if id.strip_prefix('@').is_some_and(slug))
            || (on(host, "youtube.com")
                && matches!(parts.as_slice(), ["channel" | "c" | "user", id] if slug(id)));
    }
    matches!(parts.as_slice(), [id] if id.strip_prefix('@').is_some_and(slug))
        || matches!(
            parts.as_slice(),
            [
                ..,
                "author"
                    | "authors"
                    | "autor"
                    | "autores"
                    | "user"
                    | "users"
                    | "u"
                    | "member"
                    | "members"
                    | "profile"
                    | "profiles"
                    | "perfil"
                    | "people"
                    | "team"
                    | "equipo"
                    | "speaker"
                    | "speakers",
                id
            ] if slug(id) && !RESERVED_PROFILE_SLUGS.contains(id)
        )
}

// Keep the original permalink and its attribution. Only recognize routes that
// identify a thread, not forum home pages, categories or profile activity.
fn discussion(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let path = url.path().trim_matches('/').to_ascii_lowercase();
    let parts: Vec<_> = path.split('/').collect();
    let number = |id: &str| !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit());
    let slug_with_id = |slug: &str| {
        number(slug)
            || slug.rsplit_once('.').is_some_and(|(_, id)| number(id))
            || slug.split_once('-').is_some_and(|(id, _)| number(id))
    };
    if on(host, "reddit.com") {
        return matches!(parts.as_slice(), ["r", sub, "comments", id, ..]
            if !sub.is_empty() && !id.is_empty() && id.bytes().all(|c| c.is_ascii_alphanumeric())
                && !path.ends_with("/.rss"));
    }
    if on(host, "github.com") {
        return matches!(parts.as_slice(), [org, repo, "issues" | "discussions", id]
            if !org.is_empty() && !repo.is_empty() && number(id));
    }
    if on(host, "news.ycombinator.com") {
        return path == "item"
            && url
                .query_pairs()
                .any(|(key, value)| key == "id" && number(&value));
    }
    match parts.as_slice() {
        [.., "viewtopic.php" | "showthread.php"] => url
            .query_pairs()
            .any(|(key, value)| matches!(key.as_ref(), "t" | "p") && number(&value)),
        ["questions" | "q", id, ..] => number(id),
        ["t", id] => number(id),
        ["t", slug, id, ..] => !slug.is_empty() && number(id),
        ["forum" | "community" | "discuss", "t", slug, id, ..] => !slug.is_empty() && number(id),
        [.., "threads" | "thread" | "topic" | "topics", slug] => slug_with_id(slug),
        [.., "threads" | "thread" | "topic" | "topics", id, slug]
            if number(id) && !slug.is_empty() =>
        {
            true
        }
        [.., "threads" | "thread" | "topic" | "topics", slug, page]
            if slug_with_id(slug)
                && ["page-", "post-"]
                    .iter()
                    .any(|prefix| page.strip_prefix(prefix).is_some_and(number)) =>
        {
            true
        }
        _ => false,
    }
}

pub(super) fn candidate(hit: &RawHit, host: &str, deny: &[String], kind: Kind) -> Option<Url> {
    let mut url = Url::parse(&hit.url).ok()?;
    // Channel tabs can be indexed separately. Keep the case of the original ID.
    if url.host_str().is_some_and(|host| on(host, "youtube.com"))
        && let Some((base, tab)) = url.path().trim_end_matches('/').rsplit_once('/')
        && YOUTUBE_TABS.contains(&tab.to_ascii_lowercase().as_str())
        && profile_path("youtube.com", &base.to_ascii_lowercase())
    {
        let base = base.to_owned();
        url.set_path(&base);
    }
    if let Some(base) = author_archive(url.path())
        && profile_path(url.host_str()?, &base.to_ascii_lowercase())
    {
        let base = base.to_owned();
        url.set_path(&base);
    }
    let domain = url.host_str()?;
    if !matches!(url.scheme(), "https" | "http")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !on(domain, host)
        || !domain_matches_filter(domain, &[], deny)
    {
        return None;
    }
    let path = url.path().to_ascii_lowercase();
    let path = path.trim_matches('/');
    if path.is_empty() && url.query().is_none()
        || path.contains("%2f")
        || path.contains("%5c")
        || matches!(
            path.split('/').next(),
            Some(
                "login"
                    | "signin"
                    | "auth"
                    | "search"
                    | "redirect"
                    | "logout"
                    | "accounts"
                    | "results"
            )
        )
        || profile_path(domain, path) != (kind == People)
        || (kind == Discussions && !discussion(&url))
    {
        return None;
    }
    if kind == People {
        // Help pages and products on sibling hosts can also have one-segment paths.
        if [
            "instagram.com",
            "x.com",
            "twitter.com",
            "github.com",
            "youtube.com",
            "tiktok.com",
            "reddit.com",
            "bsky.app",
        ]
        .iter()
        .any(|site| on(domain, site) && !is_primary_host(domain, site))
        {
            return None;
        }
        url.set_query(None);
        url.set_fragment(None);
    }
    Some(url)
}

pub(super) fn slug(url: &Url) -> &str {
    url.path()
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .trim_start_matches('@')
}

// Only collapse aliases for platforms with known profile routes. An arbitrary
// site may serve distinct people on different subdomains or case-sensitive paths.
pub(super) fn dedupe_key(url: &Url, kind: Kind) -> Option<String> {
    if kind == People {
        let host = url.host_str()?;
        let path = url.path().trim_end_matches('/');
        if is_stackexchange(host) {
            return Some(format!("{host}/users/{}", path.split('/').nth(2)?));
        }
        if let Some(domain) = [
            "youtube.com",
            "reddit.com",
            "github.com",
            "twitter.com",
            "x.com",
            "tiktok.com",
            "instagram.com",
            "bsky.app",
        ]
        .into_iter()
        .find(|domain| is_primary_host(host, domain))
        {
            let lower = path.to_ascii_lowercase();
            if domain == "youtube.com" && lower.starts_with("/channel/") {
                return Some(format!("{domain}{path}"));
            }
            if domain == "reddit.com"
                && let Some(user) = lower.strip_prefix("/u/")
            {
                return Some(format!("{domain}/user/{user}"));
            }
            return Some(format!("{domain}{lower}"));
        }
    }
    normalize_url(url.as_str())
}
