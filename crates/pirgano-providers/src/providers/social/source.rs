//! Private transport for the optional local extension. Never follow links to
//! arbitrary origins, send cookies, persist page bodies or log signed tracks.
use super::*;

fn target(raw: &str, track: Option<&str>) -> Option<(Site, Url, Url)> {
    let (site, page) = [Youtube, Tiktok, Instagram, Reddit]
        .into_iter()
        .find_map(|s| Some((s, s.indexed_url(raw, "")?)))?;
    let Some(track) = track else {
        return Some((site, page.clone(), page));
    };
    let url = Url::parse(track).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    match site {
        Youtube if host == "www.youtube.com" && url.path() == "/api/timedtext" => {
            let ids = |u: &Url| {
                u.query_pairs()
                    .filter(|(k, _)| k == "v")
                    .map(|(_, v)| v.into_owned())
                    .collect::<Vec<_>>()
            };
            if ids(&url) != ids(&page) {
                return None;
            }
        }
        Tiktok
            if [
                ".tiktokcdn.com",
                ".tiktokcdn-us.com",
                ".tiktokcdn-eu.com",
                ".tiktokv.com",
            ]
            .iter()
            .any(|suffix| host.ends_with(suffix))
                && (url.path().ends_with(".vtt")
                    || url.path().contains("/subtitle/")
                    || url.path().contains("/tos-")) => {}
        _ => return None,
    }
    Some((site, page, url))
}

/// Return one public page or subtitle file. Reuse search's origin lock,
/// cooldown, byte limit, robots checks and request timeout.
pub async fn extract_source(
    raw: &str,
    track: Option<&str>,
    agent: &str,
    cache: CacheStore,
) -> Result<(String, String)> {
    let (site, page, url) = target(raw, track)
        .ok_or_else(|| PirganoError::Config("unsupported public post or subtitle URL".into()))?;
    let social = Social {
        site,
        client: public_client(agent)?,
        gate: Gate::new(cache.clone(), agent),
        index_scope: String::new(),
        index: index::Index::new(&cache),
        indexes: vec![],
    };
    let mut turn = social.gate.enter(site).await?;
    social.check_robots(&mut turn, &url).await?;
    let Download::Body(bytes) = social.download(&mut turn, &url, false).await? else {
        return Err(social.error("unexpected redirect"));
    };
    if track.is_some() && (bytes.contains(&0) || std::str::from_utf8(&bytes).is_err()) {
        return Err(social.error("expected a UTF-8 subtitle track"));
    }
    let body = String::from_utf8_lossy(&bytes);
    if track.is_none() && pages::extract(site, &page, &body, 1).0.is_empty() {
        turn.failed(0, None)?;
        return Err(social.error("no readable public post at this URL"));
    }
    turn.success()?;
    Ok((page.to_string(), body.into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_fixed_platform_targets_and_matching_caption_tracks() {
        let page = "https://youtu.be/0123456789A";
        assert_eq!(
            target(page, None).unwrap().1.as_str(),
            "https://www.youtube.com/watch?v=0123456789A"
        );
        assert!(
            target(
                page,
                Some("https://www.youtube.com/api/timedtext?v=0123456789A")
            )
            .is_some()
        );
        for track in [
            "https://www.youtube.com/api/timedtext?v=0123456789B",
            "https://www.youtube.com/api/timedtext?v=0123456789A&v=foo",
            "https://127.0.0.1/x",
            "https://www.youtube.com.evil/api/timedtext?v=0123456789A",
        ] {
            assert!(target(page, Some(track)).is_none());
        }
        let tik = "https://www.tiktok.com/@a/video/123";
        assert!(target(tik, Some("https://v1.tiktokcdn.com/x.vtt")).is_some());
        assert!(
            target(
                tik,
                Some("https://v16-webapp.tiktokcdn-eu.com/key/video/tos/a/tos-alis/x/")
            )
            .is_some()
        );
        assert!(target(tik, Some("https://v1.tiktokcdn.com.evil/x.vtt")).is_none());
        assert!(target("https://reddit.com/r/abc", None).is_none());
        assert!(target("rust", None).is_none());
    }
}
