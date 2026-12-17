//! Private transport for the optional local extension. Never follow links to
//! arbitrary origins, send cookies, persist page bodies or log signed tracks.
use super::*;

// RFC 9309 §2.3.1.3 distinguishes an unavailable policy from a denied
// resource. These two delivery hosts reject /robots.txt even for readable
// public assets. Real asset errors still go through the ordinary gate.
pub(super) fn cdn_policy_unavailable(
    url: &Url,
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
) -> bool {
    use reqwest::header::{RETRY_AFTER, WWW_AUTHENTICATE};
    status == reqwest::StatusCode::FORBIDDEN
        && matches!(
            url.as_str(),
            "https://v16-webapp.tiktokcdn-eu.com/robots.txt"
                | "https://v16-webapp-prime.tiktok.com/robots.txt"
        )
        && !headers.contains_key(RETRY_AFTER)
        && !headers.contains_key(WWW_AUTHENTICATE)
}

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

fn reader(site: Site, agent: &str, cache: CacheStore) -> Result<Social> {
    Ok(Social {
        site,
        client: public_client(agent)?,
        gate: Gate::new(cache.clone(), agent),
        index_scope: String::new(),
        index: index::Index::new(&cache),
        indexes: vec![],
    })
}

const MAX_MEDIA: usize = 128 * 1024 * 1024;

fn asset_target(raw: &str, media: &str, image: bool) -> Option<(Site, Url)> {
    let (site, page, _) = target(raw, None)?;
    let url = Url::parse(media).ok()?;
    let host = url.domain()?;
    if media.len() > 16384
        || !media.is_ascii()
        || media.bytes().any(|b| b <= 32 || b == 92)
        || url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path();
    let tiktok_cdn = [".tiktokcdn.com", ".tiktokcdn-us.com", ".tiktokcdn-eu.com"]
        .iter()
        .any(|suffix| host.ends_with(suffix));
    let ok = match (site, image) {
        (Tiktok, false) => {
            page.path().contains("/video/")
                && (host == "v16-webapp-prime.tiktok.com" || tiktok_cdn)
                && path.contains("/video/")
        }
        (Tiktok, true) => tiktok_cdn && path.contains("/tos-") && !path.contains("/video/"),
        (Youtube, false) => {
            host.ends_with(".googlevideo.com") && path == "/videoplayback" && url.query().is_some()
        }
        (Youtube, true) => {
            let (_, id) = page.query_pairs().find(|(k, _)| k == "v")?;
            matches!(
                host,
                "i.ytimg.com"
                    | "i1.ytimg.com"
                    | "i2.ytimg.com"
                    | "i3.ytimg.com"
                    | "i4.ytimg.com"
                    | "img.youtube.com"
            ) && ["vi", "vi_webp", "vi_live"]
                .iter()
                .any(|dir| path.starts_with(&format!("/{dir}/{id}/")))
                && (path.ends_with(".jpg") || path.ends_with(".webp"))
        }
        (Instagram, _) => {
            (host.ends_with(".cdninstagram.com") || host.ends_with(".fbcdn.net"))
                && if image {
                    [".jpg", ".jpeg", ".png", ".webp"]
                        .iter()
                        .any(|ext| path.ends_with(ext))
                } else {
                    path.ends_with(".mp4") || path.ends_with(".m4a")
                }
        }
        _ => false,
    };
    ok.then_some((site, url))
}

pub async fn stream_thumbnail(
    raw: &str,
    media: &str,
    agent: &str,
    cache: CacheStore,
    writer: &mut (dyn std::io::Write + Send),
) -> Result<()> {
    let (_, url) = asset_target(raw, media, true)
        .ok_or_else(|| PirganoError::Config("unsupported public thumbnail URL".into()))?;
    stream_pinned(url, agent, cache, writer, true).await
}

/// Pipe a single public stream to a local decoder. No redirects, cookies or disk cache.
pub async fn stream_media(
    raw: &str,
    media: &str,
    agent: &str,
    cache: CacheStore,
    writer: &mut (dyn std::io::Write + Send),
) -> Result<()> {
    let (site, url) = asset_target(raw, media, false)
        .ok_or_else(|| PirganoError::Config("unsupported public media URL".into()))?;
    if site != Tiktok {
        return stream_pinned(url, agent, cache, writer, false).await;
    }
    let social = reader(Tiktok, agent, cache)?;
    let mut turn = social.gate.enter(Tiktok).await?;
    social.check_robots(&mut turn, &url).await?;
    social.request(&mut turn, &url, false, Some(writer)).await?;
    turn.success()
}

fn file_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    let host = url.domain()?;
    let ext = url.path().rsplit_once('.')?.1.to_ascii_lowercase();
    (raw.len() <= 8192
        && url.scheme() == "https"
        && url.port().is_none()
        && !host.ends_with('.')
        && host.contains('.')
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.query().is_none()
        && matches!(
            ext.as_str(),
            "mp4" | "m4a" | "webm" | "wav" | "ogg" | "flac" | "mp3"
        )
        && ![
            "tiktok.com",
            "tiktokcdn.com",
            "tiktokcdn-us.com",
            "tiktokcdn-eu.com",
            "tiktokv.com",
        ]
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}"))))
    .then_some(url)
}

/// Explicit, unsigned file input only. Never resolve a post or follow a redirect here.
pub async fn stream_public_file(
    raw: &str,
    agent: &str,
    cache: CacheStore,
    writer: &mut (dyn std::io::Write + Send),
) -> Result<()> {
    let url =
        file_url(raw).ok_or_else(|| PirganoError::Config("unsupported public media URL".into()))?;
    stream_pinned(url, agent, cache, writer, false).await
}

async fn stream_pinned(
    url: Url,
    agent: &str,
    cache: CacheStore,
    writer: &mut (dyn std::io::Write + Send),
    image: bool,
) -> Result<()> {
    use std::time::Duration;
    let pinned = pirgano_fetch::SsrfGuard::new(false)?
        .validate_and_resolve(&url)
        .await?;
    let http_error = |e: reqwest::Error| PirganoError::Http(e.without_url().to_string());
    let client = Client::builder()
        .no_proxy()
        .user_agent(agent)
        .redirect(reqwest::redirect::Policy::none())
        .resolve(&pinned.host, pinned.pinned_addr)
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(http_error)?;
    let gate = Gate::new(cache, agent);
    let key = format!(
        "file-{}",
        hex::encode(Sha256::digest(pinned.host.as_bytes()))
    );
    let mut turn = gate.enter_key(&key).await?;
    let robots = url
        .join("/robots.txt")
        .map_err(|_| PirganoError::InvalidUrl("robots.txt".into()))?;
    for (policy, target) in [(true, robots), (false, url.clone())] {
        turn.before().await?;
        let mut request = client.get(target);
        if policy {
            request = request.timeout(Duration::from_secs(8));
        }
        let mut response = request.send().await.map_err(http_error)?;
        let retry = response.headers().get(reqwest::header::RETRY_AFTER);
        let status = response.status().as_u16();
        if policy && retry.is_none() && matches!(status, 204 | 404 | 410) {
            continue;
        }
        if status != 200 || retry.is_some() {
            turn.failed(
                status,
                retry
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| retry_after_duration(v, Utc::now())),
            )?;
            let stage = if policy {
                "robots.txt unavailable: "
            } else {
                ""
            };
            return Err(PirganoError::Http(format!("{stage}HTTP {status}")));
        }
        if !policy {
            if image {
                let mime = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.split(';').next());
                if !matches!(mime, Some("image/jpeg" | "image/png" | "image/webp")) {
                    return Err(PirganoError::Http("unsupported thumbnail type".into()));
                }
                let mut total = 0;
                while let Some(chunk) = response.chunk().await.map_err(http_error)? {
                    total += chunk.len();
                    if total > MAX_BYTES {
                        return Err(PirganoError::TooLarge {
                            max_bytes: MAX_BYTES,
                        });
                    }
                    writer.write_all(&chunk)?;
                }
                writer.flush()?;
            } else {
                copy_stream(&mut response, writer, &mut turn, false).await?;
            }
            return turn.success();
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(http_error)? {
            if body.len() + chunk.len() > MAX_BYTES {
                return Err(PirganoError::TooLarge {
                    max_bytes: MAX_BYTES,
                });
            }
            body.extend_from_slice(&chunk);
        }
        let text = std::str::from_utf8(&body)
            .map_err(|_| PirganoError::Http("robots.txt unavailable".into()))?
            .trim_start_matches('\u{feff}');
        if text.trim_start().starts_with('<')
            || !RobotsRules::parse(text, &gate.token).is_allowed(&url[url::Position::BeforePath..])
        {
            return Err(PirganoError::RobotsDisallowed(pinned.host));
        }
    }
    unreachable!()
}

pub(super) async fn copy_stream(
    response: &mut reqwest::Response,
    writer: &mut (dyn std::io::Write + Send),
    turn: &mut Turn<'_>,
    mp4: bool,
) -> Result<()> {
    let mime = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next());
    if !mp4
        && !matches!(
            mime,
            Some(
                "application/octet-stream"
                    | "application/ogg"
                    | "video/mp4"
                    | "video/webm"
                    | "audio/mp4"
                    | "audio/webm"
                    | "audio/wav"
                    | "audio/x-wav"
                    | "audio/mpeg"
                    | "audio/flac"
                    | "audio/ogg"
            )
        )
    {
        return Err(PirganoError::Http("unsupported public media type".into()));
    }
    if mp4 && !matches!(mime, Some("video/mp4" | "application/octet-stream")) {
        return Err(PirganoError::Http("expected MP4 content".into()));
    }
    let too_large = || PirganoError::TooLarge {
        max_bytes: MAX_MEDIA,
    };
    if response
        .content_length()
        .is_some_and(|n| n > MAX_MEDIA as u64)
    {
        return Err(too_large());
    }
    let mut header = Vec::with_capacity(12);
    let mut total = 0;
    let write_error = |_| PirganoError::Http("decoder closed the media pipe".into());
    loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(e) => {
                turn.failed(0, None)?;
                return Err(PirganoError::Http(e.without_url().to_string()));
            }
        };
        total += chunk.len();
        if total > MAX_MEDIA {
            return Err(too_large());
        }
        let mut bytes = &chunk[..];
        if header.len() < 12 {
            let take = bytes.len().min(12 - header.len());
            header.extend_from_slice(&bytes[..take]);
            if header.len() < 12 {
                continue;
            }
            if mp4 && &header[4..8] != b"ftyp" {
                return Err(PirganoError::Http("invalid MP4 signature".into()));
            }
            writer.write_all(&header).map_err(write_error)?;
            bytes = &bytes[take..];
        }
        writer.write_all(bytes).map_err(write_error)?;
    }
    if total < 12 {
        return Err(PirganoError::Http("empty or incomplete stream".into()));
    }
    writer.flush().map_err(write_error)
}

// A Relay payload can carry the full post without an Open Graph preview.
// Only pass candidate JSON to the local reader. It checks canonical URLs,
// selects the requested shortcode and evaluates visibility before resolution.
fn instagram_payload(page: &Url, body: &str) -> bool {
    let Some(id) = page.path().trim_end_matches('/').rsplit('/').next() else {
        return false;
    };
    if id.is_empty() || !body.contains(&format!("\"{id}\"")) {
        return false;
    }
    [
        "xig_polaris_media",
        "xdt_shortcode_media",
        "shortcode_media",
        "carousel_media",
        "video_versions",
    ]
    .iter()
    .any(|key| body.contains(&format!("\"{key}\"")))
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
    let social = reader(site, agent, cache)?;
    let mut turn = social.gate.enter(site).await?;
    social.check_robots(&mut turn, &url).await?;
    let Download::Body(bytes) = social.download(&mut turn, &url, false).await? else {
        return Err(social.error("unexpected redirect"));
    };
    if track.is_some() && (bytes.contains(&0) || std::str::from_utf8(&bytes).is_err()) {
        return Err(social.error("expected a UTF-8 subtitle track"));
    }
    let body = String::from_utf8_lossy(&bytes);
    if track.is_none()
        && pages::extract(site, &page, &body, 1).0.is_empty()
        && !(site == Instagram && instagram_payload(&page, &body))
    {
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
    fn only_a_bare_403_on_the_two_delivery_policies_is_unavailable() {
        use reqwest::{
            StatusCode,
            header::{HeaderMap, RETRY_AFTER, WWW_AUTHENTICATE},
        };
        let denied = StatusCode::FORBIDDEN;
        let empty = HeaderMap::new();
        for host in ["v16-webapp.tiktokcdn-eu.com", "v16-webapp-prime.tiktok.com"] {
            let policy = Url::parse(&format!("https://{host}/robots.txt")).unwrap();
            assert!(cdn_policy_unavailable(&policy, denied, &empty));
            for path in ["/video/test", "/track.vtt", "/robots.txt?x=1"] {
                assert!(!cdn_policy_unavailable(
                    &policy.join(path).unwrap(),
                    denied,
                    &empty
                ));
            }
            for code in [200, 401, 408, 429, 500, 503] {
                assert!(!cdn_policy_unavailable(
                    &policy,
                    StatusCode::from_u16(code).unwrap(),
                    &empty
                ));
            }
            for key in [RETRY_AFTER, WWW_AUTHENTICATE] {
                let mut headers = HeaderMap::new();
                headers.insert(key, "30".parse().unwrap());
                assert!(!cdn_policy_unavailable(&policy, denied, &headers));
            }
        }
        for host in [
            "www.tiktok.com",
            "www.youtube.com",
            "v1.tiktokcdn.com",
            "v16-webapp.tiktokcdn-eu.com.example.org",
        ] {
            let url = Url::parse(&format!("https://{host}/robots.txt")).unwrap();
            assert!(!cdn_policy_unavailable(&url, denied, &empty));
        }
    }

    #[test]
    fn file_inputs_are_explicit_unsigned_https_only() {
        assert!(file_url("https://media.example.org/clip.webm").is_some());
        for raw in [
            "https://127.0.0.1/a.mp4",
            "https://[::1]/a.mp4",
            "http://example.org/a.wav",
            "https://example.org:8080/a.mp4",
            "https://example.org/a.mp4?token=secret",
            "https://user@example.org/a.mp4",
            "https://v1.tiktokcdn.com/video/a.mp4",
            "https://example.org/live.m3u8",
            "https://example.org./a.mp4",
        ] {
            assert!(file_url(raw).is_none());
        }
    }

    #[test]
    fn media_is_limited_to_tiktok_video_hosts() {
        let post = "https://www.tiktok.com/@demo/video/1234";
        let cdn = "https://v16-webapp-prime.tiktok.com/key/video/tos/a/?token=demo";
        assert!(asset_target(post, cdn, false).is_some());
        assert!(asset_target("https://youtu.be/0123456789A", cdn, false).is_none());
        for url in [
            "https://127.0.0.1/video/a",
            "http://v1.tiktokcdn.com/video/a",
            "https://v1.tiktokcdn.com.evil/video/a",
            "https://user@v1.tiktokcdn.com/video/a",
            "https://v1.tiktokcdn.com:9999/video/a",
            "https://v1.tiktokcdn.com/video/a#fragment",
            "https://v1.tiktokcdn.com/profile/a",
        ] {
            assert!(asset_target(post, url, false).is_none());
        }
    }

    #[test]
    fn instagram_prefetch_without_preview_needs_the_requested_id() {
        let page = Url::parse("https://www.instagram.com/reel/Demo/").unwrap();
        let body = r#"<script type="application/json">{"data":{"xig_polaris_media":{"if_not_gated_logged_out":{"code":"Demo"}}}}</script>"#;
        assert!(instagram_payload(&page, body));
        assert!(!instagram_payload(&page, &body.replace("Demo", "demo")));
        assert!(!instagram_payload(&page, r#"{"code":"Demo","login":true}"#));
    }

    #[test]
    fn assets_are_scoped_by_platform_and_kind() {
        let yt = "https://youtube.com/shorts/0123456789A";
        let ig = "https://www.instagram.com/writer/reel/XYZ/";
        let clip = "https://rr1.googlevideo.com/videoplayback?id=example";
        let photo = "https://i.ytimg.com/vi/0123456789A/hqdefault.jpg";
        assert!(asset_target(yt, clip, false).is_some());
        assert!(asset_target(yt, photo, true).is_some());
        assert!(
            asset_target(
                ig,
                "https://scontent.cdninstagram.com/x.mp4?token=example",
                false
            )
            .is_some()
        );
        assert!(asset_target(ig, "https://scontent.fbcdn.net/images/x.jpg", true).is_some());
        assert!(
            asset_target(ig, "https://audio.cdninstagram.com/x.m4a?token=test", false).is_some()
        );
        assert!(asset_target(ig, "https://audio.cdninstagram.com/x.m4a", true).is_none());
        assert!(asset_target(ig, "https://audio.cdninstagram.com/x.mpd", false).is_none());
        for (page, link, img) in [
            (ig, clip, false),
            (yt, clip, true),
            (yt, photo, false),
            (yt, "https://i.ytimg.com/vi/0123456789B/x.jpg", true),
            (
                ig,
                "https://scontent.cdninstagram.com.evil.example/a.mp4",
                false,
            ),
            (
                yt,
                "https://rr1.googlevideo.com@127.0.0.1/videoplayback?id=abc",
                false,
            ),
        ] {
            assert!(asset_target(page, link, img).is_none());
        }
    }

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
