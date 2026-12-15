use super::{RawHit, Site, Site::*, handle, index::Metrics, youtube};
use scraper::{Html, Selector};
use serde_json::Value;
use std::collections::HashSet;
use url::Url;

// Keep the platform's public byline distinct from the discovery engine
// and from internal channel IDs used to compare view counts.
pub(super) fn credit(mut hit: RawHit, site: Site, author: Option<String>) -> RawHit {
    let author = author
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty() && s.chars().count() <= 160 && !s.chars().any(char::is_control));
    hit.social = Some(Box::new(pirgano_core::SocialSource {
        site: site.name().into(),
        author,
        origin: site.name().into(),
        access: pirgano_core::SocialAccess::Direct,
        verified_at: None,
        stale: false,
    }));
    hit
}

fn meta(doc: &Html, selector: &str) -> Option<String> {
    let v = doc
        .select(&Selector::parse(selector).ok()?)
        .next()?
        .value()
        .attr("content")?
        .trim();
    (!v.is_empty()).then(|| v.to_owned())
}

fn canonical(doc: &Html) -> Option<&str> {
    doc.select(&Selector::parse("link[rel=canonical]").ok()?)
        .next()?
        .value()
        .attr("href")
}

fn published(doc: &Html) -> Option<chrono::DateTime<chrono::Utc>> {
    let date = meta(
        doc,
        "meta[itemprop='datePublished'], meta[property='article:published_time'], meta[itemprop='uploadDate']",
    )?;
    date.parse().ok()
}

fn instagram(url: &Url, doc: &Html) -> Option<RawHit> {
    let title = meta(doc, "meta[property='og:title']")?;
    let description = meta(doc, "meta[property='og:description']")?;
    if title.eq_ignore_ascii_case("Instagram")
        || (url.path().starts_with("/popular/") && !title.contains(" • "))
    {
        return None;
    }
    let og = meta(doc, "meta[property='og:url']");
    let mut identities = canonical(doc).into_iter().chain(og.as_deref()).peekable();
    identities.peek()?;
    for raw in identities {
        let identity = url.join(raw).ok()?;
        if !Instagram.accepts(&identity) {
            return None;
        }
        if url.path().starts_with("/p/") || url.path().starts_with("/reel/") {
            // Shortcodes are case sensitive. A canonical URL can include the author.
            let canonical = Instagram.target(identity.as_str())?;
            let shortcode = |u: &Url| {
                u.path()
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .map(str::to_owned)
            };
            if shortcode(&canonical) != shortcode(url) {
                return None;
            }
        } else if !identity
            .path()
            .trim_end_matches('/')
            .eq_ignore_ascii_case(url.path().trim_end_matches('/'))
        {
            return None;
        }
    }
    let author = meta(doc, "meta[name='author']").or_else(|| {
        let account = url.path().trim_matches('/');
        handle(account).then(|| format!("@{account}"))
    });
    Some(credit(
        RawHit::simple(url.to_string(), title, description, published(doc)),
        Instagram,
        author,
    ))
}

fn youtube_watch(url: &Url, html: &str, doc: &Html) -> Option<(RawHit, Option<Metrics>)> {
    let (_, id) = url.query_pairs().find(|(k, _)| k == "v")?;
    let data = youtube::assigned_json(html, "ytInitialPlayerResponse");
    let details = &data.as_ref().unwrap_or(&Value::Null)["videoDetails"];
    if let Some(status) = data
        .as_ref()
        .and_then(|d| d.pointer("/playabilityStatus/status"))
        .and_then(Value::as_str)
        && status != "OK"
    {
        return None;
    }
    let og = meta(doc, "meta[property='og:url']");
    let canonical_url = canonical(doc);
    let item_id = meta(doc, "meta[itemprop='videoId']");
    if canonical_url.is_none() && og.is_none() && item_id.is_none() && details.is_null() {
        return None;
    }
    for raw in canonical_url.into_iter().chain(og.as_deref()) {
        let canonical = Youtube.target(url.join(raw).ok()?.as_str())?;
        if !canonical.query_pairs().any(|(k, v)| k == "v" && v == id) {
            return None;
        }
    }
    if item_id.as_deref().is_some_and(|v| v != id)
        || (!details.is_null() && details["videoId"].as_str() != Some(id.as_ref()))
    {
        return None;
    }
    let field = |key: &str| {
        details[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let title = field("title")
        .map(str::to_owned)
        .or_else(|| meta(doc, "meta[property='og:title']"))?;
    if title.eq_ignore_ascii_case("YouTube") {
        return None;
    }
    let description = field("shortDescription")
        .map(str::to_owned)
        .or_else(|| meta(doc, "meta[property='og:description']"))
        .or_else(|| field("author").map(str::to_owned))?;
    let stats = field("channelId")
        .filter(|a| handle(a))
        .zip(counter(&details["viewCount"]))
        .map(|(author, views)| Metrics {
            author: author.to_owned(),
            views,
        });
    Some((
        credit(
            RawHit::simple(
                url.to_string(),
                title,
                description.chars().take(1600).collect(),
                published(doc),
            ),
            Youtube,
            field("author")
                .map(str::to_owned)
                .or_else(|| meta(doc, "meta[name='author']")),
        ),
        stats,
    ))
}

fn metrics(v: &Value, fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .filter_map(|(key, label)| counter(&v[key]).map(|n| format!("{n} {label}")))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn video(item: &Value) -> Option<RawHit> {
    let author = item.pointer("/author/uniqueId")?.as_str()?;
    let id = item["id"].as_str()?;
    if !handle(author) || id.is_empty() || !id.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let date = item["createTime"]
        .as_i64()
        .or_else(|| item["createTime"].as_str()?.parse().ok())
        .and_then(|secs| chrono::DateTime::from_timestamp(secs, 0));
    let caption = item["desc"].as_str().unwrap_or_default();
    let stats = metrics(
        &item["stats"],
        &[
            ("playCount", "views"),
            ("diggCount", "likes"),
            ("commentCount", "comments"),
            ("shareCount", "shares"),
        ],
    );
    Some(credit(
        RawHit::simple(
            format!("https://www.tiktok.com/@{author}/video/{id}"),
            format!(
                "@{author} · {}",
                caption.chars().take(160).collect::<String>()
            ),
            stats,
            date,
        ),
        Tiktok,
        Some(format!("@{author}")),
    ))
}

fn tiktok(url: &Url, doc: &Html, limit: usize, stats: &mut Option<Metrics>) -> Vec<RawHit> {
    let selector = Selector::parse("script#__UNIVERSAL_DATA_FOR_REHYDRATION__").unwrap();
    let Some(data) = doc
        .select(&selector)
        .next()
        .and_then(|s| s.text().next())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
    else {
        return vec![];
    };
    let scope = &data["__DEFAULT_SCOPE__"];
    if url.path().contains("/video/") {
        let item = &scope["webapp.video-detail"]["itemInfo"]["itemStruct"];
        let Some(mut hit) = video(item).filter(|v| v.url.eq_ignore_ascii_case(url.as_str())) else {
            return vec![];
        };
        hit.url = url.to_string();
        if let Some(views) = counter(&item["stats"]["playCount"]) {
            *stats = Some(Metrics {
                author: item["author"]["uniqueId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase(),
                views,
            });
        }
        return vec![hit];
    }
    if let Some(user) = url.path().strip_prefix("/@") {
        let info = &scope["webapp.user-detail"]["userInfo"];
        if !info["user"]["uniqueId"]
            .as_str()
            .is_some_and(|id| id.eq_ignore_ascii_case(user))
        {
            return vec![];
        }
        let stats = metrics(
            &info["stats"],
            &[
                ("followerCount", "followers"),
                ("videoCount", "videos"),
                ("heartCount", "likes"),
            ],
        );
        let bio = info["user"]["signature"].as_str().unwrap_or_default();
        let name = info["user"]["nickname"].as_str().unwrap_or_default();
        return vec![credit(
            RawHit::simple(
                url.to_string(),
                format!("{name} (@{user})"),
                format!("{stats} {bio}").trim().to_owned(),
                None,
            ),
            Tiktok,
            Some(format!("@{user}")),
        )];
    }
    let mut ids = HashSet::new();
    scope["webapp.search"]["itemList"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(video)
        .filter(|v| ids.insert(v.url.clone()))
        .take(limit)
        .collect()
}

fn reddit(url: &Url, doc: &Html, limit: usize) -> Vec<RawHit> {
    let mut seen = HashSet::new();
    let thread = url.path().contains("/comments/");
    let selector =
        Selector::parse("shreddit-post, a[data-testid=post-title], shreddit-comment").unwrap();
    let community = url
        .path()
        .strip_prefix("/r/")
        .and_then(|p| p.split('/').next());
    let comment_body = Selector::parse("[slot=comment]").unwrap();
    let post_body = Selector::parse("[slot=text-body]").unwrap();
    doc.select(&selector)
        .filter_map(|el| {
            let node = el.value();
            let link = url
                .join(node.attr("permalink").or_else(|| node.attr("href"))?)
                .ok()?;
            let link = Reddit.indexed_url(link.as_str(), "")?;
            if community.is_some_and(|sub| {
                !link
                    .path()
                    .split('/')
                    .nth(2)
                    .is_some_and(|s| s.eq_ignore_ascii_case(sub))
            }) {
                return None;
            }
            if thread
                && link
                    .path()
                    .split('/')
                    .take(5)
                    .ne(url.path().split('/').take(5))
            {
                return None;
            }
            let comment = node.name() == "shreddit-comment";
            let title = if comment {
                if !thread {
                    return None;
                }
                format!("Comment by u/{}", node.attr("author")?)
            } else {
                node.attr("post-title")
                    .map(str::to_owned)
                    .unwrap_or_else(|| el.text().collect::<String>().trim().to_owned())
            };
            let text = el
                .select(if comment { &comment_body } else { &post_body })
                .find(|body| {
                    body.ancestors()
                        .filter_map(scraper::ElementRef::wrap)
                        .find(|ancestor| {
                            matches!(
                                ancestor.value().name(),
                                "shreddit-comment" | "shreddit-post"
                            )
                        })
                        == Some(el)
                })
                .map(|s| {
                    s.text()
                        .flat_map(str::split_whitespace)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            if title.trim().is_empty()
                || (comment && text.is_empty())
                || !seen.insert(link.path().to_string())
            {
                return None;
            }
            let date = node.attr("created-timestamp").and_then(|v| {
                v.parse().ok().or_else(|| match v.len() {
                    10 => chrono::DateTime::from_timestamp(v.parse().ok()?, 0),
                    13 => chrono::DateTime::from_timestamp_millis(v.parse().ok()?),
                    _ => None,
                })
            });
            let author = node
                .attr("author")
                .filter(|s| handle(s))
                .map(|s| format!("u/{s}"));
            Some(credit(
                RawHit::simple(
                    link.to_string(),
                    title,
                    text.trim().chars().take(500).collect(),
                    date,
                ),
                Reddit,
                author,
            ))
        })
        .take(limit)
        .collect()
}

pub(super) fn extract(
    site: Site,
    url: &Url,
    html: &str,
    limit: usize,
) -> (Vec<RawHit>, Option<Metrics>) {
    if limit == 0 {
        return (vec![], None);
    }
    if site == Youtube && url.path() != "/watch" {
        return (youtube::parse(html, limit), None);
    }
    let doc = Html::parse_document(html);
    let mut stats = None;
    let hits = match site {
        Tiktok => tiktok(url, &doc, limit, &mut stats),
        Reddit => reddit(url, &doc, limit),
        Instagram => instagram(url, &doc).into_iter().collect(),
        Youtube => youtube_watch(url, html, &doc)
            .map(|(hit, metrics)| {
                stats = metrics;
                hit
            })
            .into_iter()
            .collect(),
    };
    (hits, stats)
}

fn counter(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|n| *n >= 0)
}

#[cfg(test)]
pub(super) fn parse(site: Site, url: &Url, html: &str, limit: usize) -> Vec<RawHit> {
    extract(site, url, html, limit).0
}
