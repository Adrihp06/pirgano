//! Public Atom feeds. Only build requests on the platform's fixed origin.
//! Feed entries are listings, never proof that an individual page was read.
use super::{RawHit, Site, Site::*, content_id, handle, pages, youtube};
use serde::Deserialize;
use std::collections::HashSet;
use url::Url;

fn channel_id(id: &str) -> bool {
    id.starts_with("UC") && id.len() == 24 && content_id(id)
}

fn channel_feed(id: &str) -> Option<Url> {
    if !channel_id(id) {
        return None;
    }
    let mut url = Url::parse("https://www.youtube.com/feeds/videos.xml").ok()?;
    url.query_pairs_mut().append_pair("channel_id", id);
    Some(url)
}

pub(super) fn is_feed(url: &Url) -> bool {
    url.path() == "/feeds/videos.xml" || url.path().ends_with("/.rss")
}

// Listing URLs are accepted as input only, never as individual indexed posts.
pub(super) fn target(site: Site, query: &str) -> Option<Url> {
    let input = Url::parse(query.trim()).ok()?;
    if !site.accepts(&input) || input.host_str() == Some("youtu.be") {
        return None;
    }
    let path = input.path().trim_matches('/');
    let parts: Vec<_> = path.split('/').collect();
    match (site, parts.as_slice()) {
        (Youtube, ["channel", id] | ["channel", id, "videos"]) if channel_id(id) => {
            Url::parse(&format!("https://www.youtube.com/channel/{id}/videos")).ok()
        }
        (Youtube, [who] | [who, "videos"]) if who.starts_with('@') => Youtube.target(who),
        (Youtube, ["feeds", "videos.xml"]) => {
            let mut ids = input.query_pairs().filter(|(k, _)| k == "channel_id");
            let (_, id) = ids.next()?;
            if ids.next().is_some() {
                return None;
            }
            channel_feed(&id)
        }
        (Reddit, ["r", sub]) if handle(sub) => Reddit.target(path),
        (Reddit, ["r", sub, ".rss"]) if handle(sub) => {
            Reddit.target(&format!("r/{sub}"))?.join(".rss").ok()
        }
        (Reddit, ["r", _, "comments", _, ..]) if path.ends_with("/.rss") => {
            let post = Reddit.target(input.as_str())?;
            post.join("../.rss").ok()
        }
        _ => None,
    }
}

pub(super) fn alternative(site: Site, url: &Url, html: &str) -> Option<Url> {
    if is_feed(url) {
        return None;
    }
    match site {
        Reddit if url.path().starts_with("/r/") => url.join(".rss").ok(),
        Youtube if url.path().starts_with("/channel/") => {
            channel_feed(url.path_segments()?.nth(1)?)
        }
        Youtube if url.path().starts_with("/@") => {
            let data = youtube::assigned_json(html, "ytInitialData")?;
            let metadata = data.pointer("/metadata/channelMetadataRenderer")?;
            if let Some(vanity) = metadata["vanityChannelUrl"].as_str()
                && target(Youtube, vanity)? != *url
            {
                return None;
            }
            channel_feed(metadata["externalId"].as_str()?)
        }
        _ => None,
    }
}

// One same-channel redirect between the channel home and its videos tab.
// Never forward cookies, consent, login, tracking or arbitrary redirect URLs.
pub(super) fn redirect(from: &Url, location: &str) -> Option<Url> {
    let to = from.join(location).ok()?;
    (from.host_str() == Some("www.youtube.com")
        && to.origin() == from.origin()
        && to.query().is_none()
        && to.fragment().is_none()
        && (from.path().starts_with("/@") || from.path().starts_with("/channel/"))
        && to != *from
        && target(Youtube, to.as_str())? == *from)
        .then_some(to)
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Feed {
    #[serde(rename = "channelId")]
    channel: String,
    #[serde(rename = "entry")]
    entries: Vec<Entry>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Entry {
    title: String,
    published: String,
    author: Author,
    link: Link,
    channel_id: String,
    video_id: String,
    group: Group,
    content: String,
}

#[derive(Default, Deserialize)]
struct Author {
    name: String,
}
#[derive(Default, Deserialize)]
struct Group {
    #[serde(default)]
    description: String,
}
#[derive(Default, Deserialize)]
struct Link {
    #[serde(rename = "@href")]
    href: String,
}

fn same_thread_or_community(feed: &Url, post: &Url) -> bool {
    let a: Vec<_> = feed.path().split('/').collect();
    let b: Vec<_> = post.path().split('/').collect();
    a.get(2)
        .zip(b.get(2))
        .is_some_and(|(x, y)| x.eq_ignore_ascii_case(y))
        && (a.get(3) != Some(&"comments") || a.get(4) == b.get(4))
}

pub(super) fn parse(site: Site, url: &Url, xml: &str, limit: usize) -> Vec<RawHit> {
    let Ok(feed) = quick_xml::de::from_str::<Feed>(xml) else {
        return vec![];
    };
    if site == Youtube && channel_feed(&feed.channel).as_ref() != Some(url) {
        return vec![];
    }
    let mut seen = HashSet::new();
    feed.entries
        .into_iter()
        .filter_map(|entry| {
            let post = site.indexed_url(&entry.link.href, "")?;
            let description = match site {
                Youtube
                    if entry.channel_id == feed.channel
                        && post
                            .query_pairs()
                            .any(|(k, v)| k == "v" && v == entry.video_id) =>
                {
                    entry.group.description
                }
                Reddit if same_thread_or_community(url, &post) => {
                    let doc = scraper::Html::parse_fragment(&entry.content);
                    doc.root_element().text().collect::<Vec<_>>().join(" ")
                }
                _ => return None,
            };
            let title = if site == Reddit
                && entry.title.trim().is_empty()
                && url.path().contains("/comments/")
                && !entry.author.name.is_empty()
                && !description.trim().is_empty()
            {
                format!("Comment by {}", entry.author.name)
            } else {
                entry.title.trim().to_owned()
            };
            if title.is_empty() || !seen.insert(post.clone()) {
                return None;
            }
            let snippet = description.split_whitespace().collect::<Vec<_>>().join(" ");
            Some(pages::credit(
                RawHit::simple(
                    post.into(),
                    title.chars().take(400).collect(),
                    snippet.chars().take(600).collect(),
                    entry.published.parse().ok(),
                ),
                site,
                Some(entry.author.name),
            ))
        })
        .take(limit)
        .collect()
}
