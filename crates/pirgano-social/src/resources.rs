//! Catalogue of publicly advertised assets. Sensitive links may leave this module
//! only through an explicit handoff or the guarded social-source transport.
mod handoff;
pub use handoff::{check_public_fields, handoff, read_input};
use serde_json::{Value as V, json};
use std::collections::BTreeSet;
use url::Url;
fn number(v: &V) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}
fn item(duration: &V) -> V {
    let secs = number(duration)
        .or_else(|| duration.as_f64().map(|n| n.ceil() as u64))
        .filter(|n| (1..=604800).contains(n));
    json!({"duration":secs,"variants":[]})
}
fn rows(v: &V) -> impl Iterator<Item = &V> {
    v.as_array().into_iter().flatten()
}
fn truth(v: &V) -> bool {
    match v {
        V::Null => false,
        V::Bool(x) => *x,
        V::Number(x) => x.as_f64() != Some(0.),
        V::String(s) => !s.is_empty(),
        V::Array(a) => !a.is_empty(),
        V::Object(o) => !o.is_empty(),
    }
}
fn allowed(site: &str, id: &str, kind: &str, link: &str) -> bool {
    if !matches!(kind, "thumbnail" | "video" | "audio" | "combined")
        || link.len() > 16384
        || !link.is_ascii()
        || link.bytes().any(|b| b <= 32 || b == 92)
    {
        return false;
    }
    let Ok(u) = Url::parse(link) else {
        return false;
    };
    let Some(host) = u.domain() else { return false };
    if u.fragment().is_some()
        || !link.starts_with(&format!("https://{host}/"))
        || link
            .split('?')
            .next()
            .unwrap_or("")
            .split('/')
            .any(|p| matches!(p, "." | ".."))
    {
        return false;
    }
    let path = u.path();
    let image = kind == "thumbnail";
    let tiktok = [".tiktokcdn.com", ".tiktokcdn-us.com", ".tiktokcdn-eu.com"]
        .iter()
        .any(|s| host.ends_with(s));
    match site {
        "tiktok" if image => tiktok && path.contains("/tos-") && !path.contains("/video/"),
        "tiktok" if kind == "combined" => {
            (tiktok || host == "v16-webapp-prime.tiktok.com") && path.contains("/video/")
        }
        "youtube" if image => {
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
                .any(|folder| path.starts_with(&format!("/{folder}/{id}/")))
                && (path.ends_with(".jpg") || path.ends_with(".webp"))
        }
        "youtube" => {
            host.ends_with(".googlevideo.com")
                && path == "/videoplayback"
                && u.query().is_some_and(|s| !s.is_empty())
        }
        "instagram" => {
            (host.ends_with(".cdninstagram.com") || host.ends_with(".fbcdn.net"))
                && if image {
                    [".jpg", ".jpeg", ".png", ".webp"]
                        .iter()
                        .any(|s| path.ends_with(s))
                } else {
                    path.ends_with(".mp4") || (kind == "audio" && path.ends_with(".m4a"))
                }
        }
        _ => false,
    }
}
pub fn media_link(link: &str) -> bool {
    allowed("tiktok", "", "combined", link)
}

fn add(entry: &mut V, site: &str, id: &str, kind: &str, link: &V, info: &V) {
    let Some(raw) = link.as_str() else { return };
    let variants = entry["variants"].as_array_mut().unwrap();
    if variants.len() >= 64
        || variants.iter().any(|r| r["url"] == raw)
        || !allowed(site, id, kind, raw)
    {
        return;
    }
    let mut row = json!({"kind":kind,"url":raw});
    for k in ["width", "height", "bitrate"] {
        if let Some(n) = number(&info[k]).filter(|n| (1..(1 << 31)).contains(n)) {
            row[k] = json!(n)
        }
    }
    variants.push(row);
}
pub fn tiktok(post: &V, media: &mut V) {
    let video = &post["video"];
    let mut entry = item(&video["duration"]);
    for key in ["cover", "originCover"] {
        add(&mut entry, "tiktok", "", "thumbnail", &video[key], &V::Null)
    }
    for key in ["playAddr", "downloadAddr"] {
        if video[key].as_str().is_some_and(media_link) {
            media["url"] = video[key].clone();
            media["duration"] = entry["duration"].clone();
            break;
        }
    }
    media["items"] = json!([entry]);
}
pub fn youtube(player: &V, id: &str, media: &mut V) {
    let details = &player["videoDetails"];
    media["items"] = json!([item(&details["lengthSeconds"])]);
    if player["playabilityStatus"]["status"] != "OK" || truth(&details["isPrivate"]) {
        return;
    }
    let entry = &mut media["items"][0];
    for t in rows(&details["thumbnail"]["thumbnails"]) {
        add(entry, "youtube", id, "thumbnail", &t["url"], t)
    }
    if let Some(flag) = player["playabilityStatus"]["playableInEmbed"].as_bool() {
        entry["embeddable"] = json!(flag)
    }
    let data = &player["streamingData"];
    if truth(&details["isLive"]) || truth(&data["licenseInfos"]) {
        return;
    }
    let mut heights = BTreeSet::new();
    for group in ["formats", "adaptiveFormats"] {
        for r in rows(&data[group]) {
            if let Some(h) = number(&r["height"]).filter(|n| (1..=16384).contains(n)) {
                heights.insert(h);
            }
            if ["signatureCipher", "cipher", "drmFamilies", "licenseInfos"]
                .iter()
                .any(|&k| truth(&r[k]))
            {
                continue;
            }
            let kind = match r["mimeType"].as_str().unwrap_or_default().split(';').next() {
                Some("audio/mp4" | "audio/webm") => "audio",
                Some("video/mp4" | "video/webm") => {
                    if group == "formats" {
                        "combined"
                    } else {
                        "video"
                    }
                }
                _ => continue,
            };
            add(entry, "youtube", id, kind, &r["url"], r);
        }
    }
    entry["player_heights"] = json!(heights.into_iter().take(64).collect::<Vec<_>>());
    if truth(&data["serverAbrStreamingUrl"]) {
        entry["server_abr"] = json!(true);
    }
}

fn dash(entry: &mut V, id: &str, xml: &str, has_audio: bool) {
    if xml.len() > 512 * 1024 || xml.contains("<!") {
        return;
    }
    let Ok(doc) = roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            nodes_limit: 16384,
            ..Default::default()
        },
    ) else {
        return;
    };
    let root = doc.root_element();
    let ns = root.tag_name().namespace();
    if root.tag_name().name() != "MPD"
        || !matches!(ns, None | Some("urn:mpeg:dash:schema:mpd:2011"))
        || root.attribute("type").unwrap_or("static") != "static"
    {
        return;
    }
    for (i, n) in root.descendants().filter(|n| n.is_element()).enumerate() {
        if i >= 4096
            || matches!(
                n.tag_name().name(),
                "ContentProtection"
                    | "SegmentTemplate"
                    | "SegmentList"
                    | "SegmentURL"
                    | "Location"
                    | "UTCTiming"
            )
            || n.attributes()
                .any(|a| matches!(a.name(), "href" | "sourceURL"))
        {
            return;
        }
    }
    let periods: Vec<_> = root
        .children()
        .filter(|n| n.has_tag_name("Period") && n.tag_name().namespace() == ns)
        .collect();
    if periods.len() != 1 {
        return;
    }
    for group in periods[0]
        .children()
        .filter(|n| n.has_tag_name("AdaptationSet") && n.tag_name().namespace() == ns)
    {
        for rep in group
            .children()
            .filter(|n| n.has_tag_name("Representation") && n.tag_name().namespace() == ns)
        {
            let attr = |k: &str| rep.attribute(k).or_else(|| group.attribute(k));
            let kind = match attr("mimeType")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "video/mp4" => "video",
                "audio/mp4" if has_audio => "audio",
                _ => continue,
            };
            let mut urls = rep
                .children()
                .filter(|n| n.has_tag_name("BaseURL") && n.tag_name().namespace() == ns);
            let Some(link) = urls.next().and_then(|n| n.text()) else {
                continue;
            };
            if urls.next().is_some()
                || attr("contentType").unwrap_or(kind) != kind
                || attr("codecs").unwrap_or_default().contains(',')
                || link.contains('$')
            {
                continue;
            }
            add(
                entry,
                "instagram",
                id,
                kind,
                &json!(link.trim()),
                &json!({"width":attr("width"),"height":attr("height"),"bitrate":rep.attribute("bandwidth")}),
            );
        }
    }
}
fn private(post: &V) -> bool {
    [
        &post["is_private"],
        &post["is_gated"],
        &post["owner"]["is_private"],
        &post["user"]["is_private"],
    ]
    .into_iter()
    .any(truth)
}
pub fn instagram(post: &V, id: &str, media: &mut V, warnings: &mut V) {
    if private(post) {
        media["items"] = json!([item(&V::Null)]);
        return;
    }
    let mut children: Vec<_> = rows(&post["edge_sidecar_to_children"]["edges"])
        .map(|e| &e["node"])
        .collect();
    if children.is_empty() {
        children.extend(rows(&post["carousel_media"]));
    }
    if children.is_empty() {
        children.push(post);
    }
    if children.len() > 20 {
        warnings
            .as_array_mut()
            .unwrap()
            .push(json!("Only the first 20 carousel items were inspected."));
    }
    let mut items = vec![];
    for child in children.into_iter().take(20) {
        items.push(item(&child["video_duration"]));
        let index = items.len();
        let entry = items.last_mut().unwrap();
        if !child.is_object() || private(child) {
            continue;
        }
        if child["is_video"] == false || child["media_type"] == 1 {
            entry["image"] = json!(true);
        }
        let mut push =
            |kind: &str, link: &V, info: &V| add(entry, "instagram", id, kind, link, info);
        push("thumbnail", &child["display_url"], &child["dimensions"]);
        for k in ["thumbnail_src", "display_src"] {
            push("thumbnail", &child[k], &V::Null);
        }
        for img in rows(&child["display_resources"]).chain(rows(&child["thumbnail_resources"])) {
            push(
                "thumbnail",
                &img["src"],
                &json!({"width":img["config_width"],"height":img["config_height"]}),
            );
        }
        for img in rows(&child["image_versions2"]["candidates"]) {
            push("thumbnail", &img["url"], img);
        }
        if child["is_video"] == false
            || child["media_type"] == 1
            || post["can_download"] == false
            || child["can_download"] == false
        {
            continue;
        }
        let kind = if child["has_audio"] == false {
            "video"
        } else {
            "combined"
        };
        for v in rows(&child["video_versions"]) {
            push(
                if v["has_audio"] == false {
                    "video"
                } else {
                    kind
                },
                &v["url"],
                v,
            );
        }
        push(kind, &child["video_url"], &child["dimensions"]);
        if let Some(xml) = child["video_dash_manifest"]
            .as_str()
            .or_else(|| child["dash_info"]["video_dash_manifest"].as_str())
        {
            let n = rows(&entry["variants"]).count();
            dash(entry, id, xml, kind != "video");
            if n == rows(&entry["variants"]).count() {
                warnings.as_array_mut().unwrap().push(json!(format!(
                    "Item {index} has no additional supported standalone DASH files."
                )));
            }
        }
    }
    media["items"] = V::Array(items);
}
pub fn preview(meta: &V, platform: &str, id: &str, media: &mut V) {
    let mut entry = item(&meta["video:duration"]);
    add(
        &mut entry,
        platform,
        id,
        "thumbnail",
        &meta["og:image"],
        &V::Null,
    );
    if platform == "instagram" {
        add(
            &mut entry,
            platform,
            id,
            "combined",
            meta.get("og:video:secure_url").unwrap_or(&meta["og:video"]),
            &V::Null,
        );
    }
    media["items"] = json!([entry]);
}
pub fn choose(entry: &V, kind: &str, quality: &str) -> Option<V> {
    let mut list = rows(&entry["variants"])
        .filter(|v| v["kind"] == kind)
        .collect::<Vec<_>>();
    let score = |r: &&V| ["height", "width", "bitrate"].map(|k| r[k].as_u64().unwrap_or(0));
    list.sort_by_key(score);
    let first = *list.first()?;
    if quality == "low" {
        return Some(first.clone());
    }
    let best = list
        .iter()
        .rev()
        .find(|r| {
            quality != "auto"
                || !matches!(kind, "video" | "combined")
                || matches!(r["height"].as_u64(), Some(1..=720))
        })
        .unwrap_or(&first);
    list.iter()
        .find(|r| score(r) == score(best))
        .map(|&r| r.clone())
}
pub fn summary(doc: &V, media: &V) -> V {
    let fallback = json!([item(&media["duration"])]);
    let entries = media.get("items").filter(|v| truth(v)).unwrap_or(&fallback);
    let mut items = vec![];
    for (i, e) in rows(entries).enumerate() {
        let mut variants = rows(&e["variants"]).cloned().collect::<Vec<_>>();
        for row in &mut variants {
            if let Some(row) = row.as_object_mut() {
                row.remove("url");
            }
        }
        if doc["platform"] == "tiktok" && truth(&media["url"]) {
            variants.push(json!({"kind":"combined"}))
        }
        let has = |kind: &str| variants.iter().any(|r| r["kind"] == kind);
        items.push(json!({"item":i+1,"image":e["image"]==true,"embeddable":e["embeddable"],"player_heights":e.get("player_heights").cloned().unwrap_or(json!([])),"server_abr":e["server_abr"]==true,"duration":e["duration"],"variants":variants,"audio":has("audio")||has("combined"),"video":has("video")||has("combined"),"thumbnails":has("thumbnail")}));
    }
    let mut available = json!({"description":truth(&doc["description"]),"subtitles":truth(&doc["tracks"])||truth(&doc["subtitles"])});
    for k in ["video", "audio", "thumbnails"] {
        available[k] = json!(items.iter().any(|i| i[k] == true));
    }
    let languages = rows(&doc["tracks"])
        .filter_map(|t| t["language"].as_str())
        .filter(|s| !s.is_empty())
        .collect::<BTreeSet<_>>();
    json!({"platform":doc["platform"],"source":doc["source"],"duration":if items.len()==1{items[0]["duration"].clone()}else{V::Null},"available":available,"items":items,"languages":languages,"availability":"advertised","default_item":media["default_item"].as_u64().unwrap_or(1)})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_links_never_appear_in_summary() {
        let mut media = json!({});
        youtube(
            &json!({"videoDetails":{"lengthSeconds":"3"},"playabilityStatus":{"status":"OK"},"streamingData":{"adaptiveFormats":[{"url":"https://v.googlevideo.com/videoplayback?sig=PRIVATE","mimeType":"audio/mp4"},{"url":"https://x.googlevideo.com/videoplayback?sig=PRIVATE","mimeType":"video/mp4","cipher":"ignore"}]}}),
            "abcdefghijk",
            &mut media,
        );
        let info = summary(&json!({"platform":"youtube"}), &media);
        assert_eq!(info["available"]["audio"], true);
        assert_eq!(info["available"]["video"], false);
        assert!(!info.to_string().contains("PRIVATE"));
        for raw in [
            "https://v.googlevideo.com/videoplayback?sig=PRIVATE",
            "https%253A%252F%252Fx.cdninstagram.com%252Fa.mp4",
            "https://v.tiktokcdn.com/video/1?x=y&amp;z=1",
        ] {
            assert!(check_public_fields(&json!({"comments":[{"text":raw}]})).is_err());
        }
    }
    #[test]
    fn avoid_segmented_or_protected_dash() {
        for denied in [
            "ContentProtection",
            "SegmentTemplate",
            "SegmentList",
            "SegmentURL",
            "UTCTiming",
        ] {
            let xml = format!(
                r#"<MPD><Period><AdaptationSet mimeType="video/mp4"><Representation><BaseURL>https://v.cdninstagram.com/a.mp4</BaseURL></Representation></AdaptationSet><{denied}/></Period></MPD>"#
            );
            let mut entry = item(&V::Null);
            dash(&mut entry, "id", &xml, true);
            assert_eq!(entry["variants"], json!([]));
        }
    }
    #[test]
    fn invalid_hosts_and_unsupported_qualities() {
        for url in [
            "https://bad.example/v.mp4",
            "https://x.cdninstagram.com@bad.example/x.mp4",
            "https://x.cdninstagram.com/../x.mp4",
        ] {
            assert!(!allowed("instagram", "id", "video", url));
        }
        let entry = json!({"variants":[{"kind":"combined","height":1080},{"kind":"combined","height":720},{"kind":"combined","height":360}]});
        for (choice, expected) in [("high", 1080), ("auto", 720), ("low", 360)] {
            assert_eq!(
                choose(&entry, "combined", choice).unwrap()["height"],
                expected
            );
        }
    }
}
