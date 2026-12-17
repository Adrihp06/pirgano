#![cfg(feature = "social-extract")]

mod common;

use common::{BIN, TempDir, isolated_env};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const YT_ID: &str = "0123456789A";
const YT_SHORT_URL: &str = "https://www.youtube.com/shorts/0123456789A";
const YT_WATCH_URL: &str = "https://www.youtube.com/watch?v=0123456789A";
const IG_URL: &str = "https://www.instagram.com/reel/Demo/";
const TT_URL: &str = "https://www.tiktok.com/@demo/video/1234";
const REDDIT_URL: &str = "https://www.reddit.com/r/travel/comments/abc/example/";
const CLIP: &str = "https://rr1.googlevideo.com/videoplayback?token=PRIVATE";
const PHOTO: &str = "https://i.ytimg.com/vi/0123456789A/hqdefault.jpg?token=PRIVATE";
const IGPHOTO: &str = "https://scontent.cdninstagram.com/pic.jpg?token=PRIVATE";
const IGVIDEO: &str = "https://scontent.fbcdn.net/movie.mp4?token=PRIVATE";
const AUDIO: &str = "https://audio.cdninstagram.com/track.m4a?token=PRIVATE&expires=1000";

struct CliOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run_cli(root: &Path, args: &[&str], input: Option<&str>) -> CliOutput {
    let mut cmd = Command::new(BIN);
    isolated_env(&mut cmd, root);
    cmd.arg("extract")
        .args(args)
        .current_dir(root)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn pirgano");
    if let Some(text) = input {
        let mut stdin = child.stdin.take().expect("stdin pipe");
        let _ = stdin.write_all(text.as_bytes());
        let _ = stdin.flush();
    }
    let output = child.wait_with_output().expect("wait for pirgano");
    CliOutput {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn ok(root: &Path, args: &[&str], input: Option<&str>) -> Value {
    let out = run_cli(root, args, input);
    assert_eq!(
        out.code,
        Some(0),
        "args {args:?}\nstdout: {}\nstderr: {}",
        out.stdout,
        out.stderr
    );
    serde_json::from_str(out.stdout.trim()).unwrap_or_else(|e| {
        panic!(
            "invalid JSON for {args:?}: {e}\nstdout: {}\nstderr: {}",
            out.stdout, out.stderr
        )
    })
}

fn err(root: &Path, args: &[&str], input: Option<&str>) -> String {
    let out = run_cli(root, args, input);
    assert_ne!(
        out.code,
        Some(0),
        "expected failure for {args:?}\nstdout: {}\nstderr: {}",
        out.stdout,
        out.stderr
    );
    if let Ok(value) = serde_json::from_str::<Value>(out.stdout.trim())
        && let Some(message) = value.get("error").and_then(Value::as_str)
    {
        return message.to_owned();
    }
    if out.stdout.trim().is_empty() {
        out.stderr.trim().to_owned()
    } else {
        out.stdout.trim().to_owned()
    }
}

fn assert_no_secret(value: &Value) {
    let text = value.to_string();
    assert!(!text.contains("PRIVATE"), "sensitive token leaked: {text}");
    assert!(!text.contains("secret"), "sensitive field leaked: {text}");
}

fn write_file(root: &Path, name: &str, body: impl AsRef<[u8]>) -> PathBuf {
    let path = root.join(name);
    fs::write(&path, body).expect("write test file");
    path
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf8 path")
}

fn yt_player(combined: bool, status: &str) -> Value {
    let formats = if combined {
        vec![
            json!({"url": format!("{CLIP}360"), "height": 360, "mimeType": "video/mp4"}),
            json!({"url": format!("{CLIP}720"), "height": 720, "mimeType": "video/mp4"}),
            json!({"url": format!("{CLIP}1080"), "height": 1080, "mimeType": "video/mp4"}),
        ]
    } else {
        vec![]
    };
    json!({
        "videoDetails": {
            "videoId": YT_ID,
            "lengthSeconds": "4",
            "title": "Testing",
            "author": "Creator",
            "shortDescription": "Travel #Japan @guide",
            "viewCount": "523",
            "thumbnail": {"thumbnails": [{"url": PHOTO, "height": 120}]}
        },
        "playabilityStatus": {"status": status, "playableInEmbed": true},
        "streamingData": {
            "formats": formats,
            "adaptiveFormats": [
                {"url": format!("{CLIP}a"), "mimeType": "audio/webm", "bitrate": 120000},
                {"url": format!("{CLIP}v"), "mimeType": "video/mp4", "height": 720},
                {"url": format!("{CLIP}bad"), "signatureCipher": "secret", "mimeType": "audio/mp4"}
            ]
        }
    })
}

fn yt_page(player: &Value, canonical: &str, initial: Option<&Value>) -> String {
    let mut html = format!(
        "<link rel=\"canonical\" href=\"{canonical}\"><script>var ytInitialPlayerResponse = {};</script>",
        serde_json::to_string(player).expect("serialize player")
    );
    if let Some(initial) = initial {
        html.push_str(&format!(
            "<script>var ytInitialData = {};</script>",
            serde_json::to_string(initial).expect("serialize initial data")
        ));
    }
    html
}

fn transcript_initial() -> Value {
    json!({
        "currentVideoEndpoint": {"watchEndpoint": {"videoId": YT_ID}},
        "engagementPanels": [{
            "engagementPanelSectionListRenderer": {
                "targetId": "engagement-panel-searchable-transcript",
                "content": {
                    "transcriptRenderer": {
                        "content": {
                            "transcriptSearchPanelRenderer": {
                                "body": {
                                    "transcriptSegmentListRenderer": {
                                        "initialSegments": [
                                            {"transcriptSegmentRenderer": {
                                                "startMs": "500",
                                                "endMs": "900",
                                                "snippet": {"simpleText": "Hello"}
                                            }},
                                            {"transcriptSegmentRenderer": {
                                                "startMs": "900",
                                                "endMs": "1500",
                                                "snippet": {"runs": [{"text": "World"}, {"text": "!"}]}
                                            }},
                                            {"transcriptSegmentRenderer": {
                                                "startMs": "500",
                                                "endMs": "500",
                                                "snippet": {"simpleText": "bad"}
                                            }}
                                        ]
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }]
    })
}

fn watch_initial(video_id: &str) -> Value {
    json!({
        "currentVideoEndpoint": {"watchEndpoint": {"videoId": video_id}},
        "contents": {
            "twoColumnWatchNextResults": {
                "results": {
                    "results": {
                        "contents": [
                            {
                                "videoPrimaryInfoRenderer": {
                                    "videoActions": {
                                        "menuRenderer": {
                                            "topLevelButtons": [{
                                                "segmentedLikeDislikeButtonViewModel": {
                                                    "likeButtonViewModel": {
                                                        "likeButtonViewModel": {
                                                            "toggleButtonViewModel": {
                                                                "toggleButtonViewModel": {
                                                                    "defaultButtonViewModel": {
                                                                        "buttonViewModel": {
                                                                            "title": "1.2K",
                                                                            "accessibilityText": "like this video along with 1,234 other people"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }]
                                        }
                                    }
                                }
                            },
                            {
                                "videoSecondaryInfoRenderer": {
                                    "attributedDescription": {"content": "Travel in Japan"}
                                }
                            },
                            {
                                "itemSectionRenderer": {
                                    "header": {
                                        "commentsHeaderRenderer": {
                                            "countText": {"runs": [{"text": "3"}, {"text": " comments"}]}
                                        }
                                    },
                                    "contents": [{
                                        "commentThreadRenderer": {
                                            "commentViewModel": {"commentViewModel": {"commentId": "a", "commentKey": "keya"}},
                                            "replies": {
                                                "commentRepliesRenderer": {
                                                    "contents": [
                                                        {"commentViewModel": {"commentId": "b", "commentKey": "keyb"}},
                                                        {"commentViewModel": {"commentId": "a", "commentKey": "keya"}},
                                                        {"commentViewModel": {"commentId": "bad", "commentKey": "keybad"}}
                                                    ]
                                                }
                                            }
                                        }
                                    }]
                                }
                            }
                        ]
                    }
                },
                "secondaryResults": {
                    "commentRenderer": {
                        "commentId": "other",
                        "contentText": {"simpleText": "ignore"}
                    }
                }
            }
        },
        "frameworkUpdates": {
            "entityBatchUpdate": {
                "mutations": [
                    {"entityKey": "keya", "payload": {"commentEntityPayload": {
                        "properties": {"commentId": "a", "content": {"content": "Text a"}},
                        "author": {"displayName": "User a"}
                    }}},
                    {"entityKey": "keyb", "payload": {"commentEntityPayload": {
                        "properties": {"commentId": "b", "content": {"content": "Text b"}},
                        "author": {"displayName": "User b"}
                    }}},
                    {"entityKey": "keybad", "payload": {"commentEntityPayload": {
                        "properties": {"commentId": "wrong", "content": {"content": "Text bad"}},
                        "author": {"displayName": "User bad"}
                    }}},
                    {"entityKey": "unrelated", "payload": {"commentEntityPayload": {
                        "properties": {"commentId": "unrelated", "content": {"content": "Text unrelated"}},
                        "author": {"displayName": "User unrelated"}
                    }}}
                ]
            }
        }
    })
}

fn dash_xml() -> String {
    format!(
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\">\n<Period>\n<AdaptationSet mimeType=\"audio/mp4\"><Representation bandwidth=\"64000\">\n<BaseURL>{}</BaseURL>\n<SegmentBase indexRange=\"500-899\"><Initialization range=\"0-499\"/></SegmentBase>\n</Representation></AdaptationSet>\n<AdaptationSet contentType=\"video\"><Representation mimeType=\"video/mp4\" width=\"720\" height=\"1280\" bandwidth=\"400000\">\n<BaseURL>{IGVIDEO}</BaseURL>\n</Representation></AdaptationSet>\n</Period></MPD>",
        AUDIO.replace('&', "&amp;")
    )
}

fn polaris_payload(mut post_overrides: Option<Value>, wrapper_can_download_false: bool) -> Value {
    let mut post = json!({
        "code": "Demo",
        "user": {"username": "Writer"},
        "caption": {"text": "Café 東京"},
        "taken_at": 1700000000,
        "video_duration": 3.6,
        "video_dash_manifest": dash_xml(),
        "media_type": 2,
        "like_count": 0,
        "play_count": 17,
        "comment_count": 2
    });
    if let Some(Value::Object(overrides)) = post_overrides.take() {
        for (key, value) in overrides {
            post.as_object_mut()
                .expect("post object")
                .insert(key, value);
        }
    }
    let mut wrapper = json!({
        "if_not_gated_logged_out": post,
        "comments_connection": {
            "edges": [
                {"node": {"pk": 511, "text": "One", "user": {"username": "Someone"}}},
                {"node": {"pk": 512, "text": "Two", "parent_id": 511}}
            ]
        }
    });
    if wrapper_can_download_false {
        wrapper["can_download"] = json!(false);
    }
    json!({"xig_polaris_media": wrapper})
}

fn relay_page(payloads: &[Value]) -> String {
    let entries: Vec<Value> = payloads
        .iter()
        .map(|row| {
            json!([
                "RelayPrefetchedStreamCache",
                "next",
                [],
                ["cache-key", {"__bbox": {"result": {"data": row}}}]
            ])
        })
        .collect();
    let data = json!({
        "require": [["ScheduledServerJS", "handle", [], [{"__bbox": {"require": entries}}]]]
    });
    format!(
        "<script data-sjs>{}</script>",
        serde_json::to_string(&data).expect("serialize relay")
    )
}

fn tiktok_item(description: &str) -> Value {
    json!({
        "id": "1234",
        "author": "demo",
        "desc": description,
        "createTime": "1700000000",
        "statsV2": {
            "playCount": "123",
            "diggCount": "-2",
            "commentCount": "5",
            "shareCount": "7"
        },
        "stats": {"collectCount": "4", "playCount": "999"},
        "comments": [
            {
                "cid": "111",
                "text": "first",
                "user": {"unique_id": "j"},
                "reply_comment": [{"cid": "222", "text": "reply"}]
            },
            {"cid": "333", "text": "other video", "aweme_id": "999"}
        ],
        "video": {
            "playAddr": "https://v16-webapp-prime.tiktok.com/key/video/tos/a/?token=PRIVATE",
            "cover": "https://p16-sign.tiktokcdn.com/tos-maliva/cover.jpeg?token=PRIVATE",
            "duration": 3,
            "subtitleInfos": [{
                "LanguageCodeName": "spa-ES",
                "Format": "webvtt",
                "Source": "ASR",
                "Url": "https://v1.tiktokcdn.com/test.vtt?key=PRIVATE"
            }]
        }
    })
}

fn tiktok_page(item: &Value, layout: &str) -> String {
    match layout {
        "sigi" => format!(
            "<script id=\"SIGI_STATE\">{}</script>",
            serde_json::to_string(&json!({"ItemModule": { "1234": item }})).expect("serialize")
        ),
        "next" => format!(
            "<script id=\"__NEXT_DATA__\">{}</script>",
            serde_json::to_string(&json!({
                "props": {"pageProps": {"itemInfo": {"itemStruct": item}}}
            }))
            .expect("serialize")
        ),
        "universal" => format!(
            "<script id=\"__UNIVERSAL_DATA_FOR_REHYDRATION__\">{}</script>",
            serde_json::to_string(&json!({
                "__DEFAULT_SCOPE__": {"webapp.video-detail": {"itemInfo": {"itemStruct": item}}}
            }))
            .expect("serialize")
        ),
        other => panic!("unknown layout {other}"),
    }
}

fn tiktok_handoff(media_url: Value, description: &str) -> Value {
    json!({
        "kind": "pirgano.media.v1",
        "source": TT_URL,
        "platform": "tiktok",
        "availability": "advertised",
        "media_url": media_url,
        "duration": 3,
        "post": {
            "source": TT_URL,
            "platform": "tiktok",
            "post_id": "1234",
            "author": "@demo",
            "title": "TikTok",
            "description": description,
            "language": null,
            "published_at": null,
            "metrics": {},
            "stickers": [],
            "hashtags": [],
            "mentions": [],
            "tracks": [],
            "comments": [],
            "warnings": [],
            "captured_at": "2026-01-01T00:00:00+00:00"
        }
    })
}

fn youtube_handoff(variant_url: &str, description: &str) -> Value {
    json!({
        "kind": "pirgano.media.v2",
        "source": YT_WATCH_URL,
        "platform": "youtube",
        "availability": "advertised",
        "media_url": null,
        "default_item": 1,
        "resources": [{
            "duration": 4,
            "variants": [{"kind": "combined", "url": variant_url}]
        }],
        "post": {
            "source": YT_WATCH_URL,
            "platform": "youtube",
            "post_id": YT_ID,
            "author": "Creator",
            "title": "Testing",
            "description": description,
            "language": null,
            "published_at": null,
            "metrics": {},
            "stickers": [],
            "hashtags": [],
            "mentions": [],
            "tracks": [],
            "comments": [],
            "warnings": [],
            "captured_at": "2026-01-01T00:00:00+00:00"
        }
    })
}

fn percent_encode(input: &str) -> String {
    let mut out = String::new();
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[test]
fn youtube_shorts_identity_and_declared_resources() {
    let tmp = TempDir::new("yt-shorts");
    let root = tmp.path();
    let page = write_file(
        root,
        "shorts.html",
        yt_page(&yt_player(true, "OK"), YT_SHORT_URL, None),
    );
    let cap = ok(
        root,
        &[YT_SHORT_URL, "--html", path_str(&page), "--capabilities"],
        None,
    );
    assert_eq!(cap["platform"], "youtube");
    assert_eq!(cap["source"], YT_SHORT_URL);
    assert_eq!(cap["duration"], 4);
    assert_eq!(cap["items"][0]["embeddable"], true);
    assert_eq!(cap["items"][0]["player_heights"], json!([360, 720, 1080]));
    assert_eq!(cap["available"]["video"], true);
    assert_eq!(cap["available"]["audio"], true);
    assert_eq!(cap["available"]["thumbnails"], true);
    let variants = cap["items"][0]["variants"].as_array().expect("variants");
    assert_eq!(variants.len(), 6);
    for variant in variants {
        assert!(
            variant.get("url").is_none(),
            "capabilities exposed {variant}"
        );
    }
    assert_no_secret(&cap);

    let plain = ok(root, &[YT_SHORT_URL, "--html", path_str(&page)], None);
    assert_eq!(plain["post_id"], YT_ID);
    assert_eq!(plain["author"], "Creator");
    assert_eq!(plain["title"], "Testing");
    assert_eq!(plain["description"], "Travel #Japan @guide");
    assert_eq!(plain["metrics"], json!({"views": 523}));
    assert_eq!(plain["hashtags"], json!(["Japan"]));
    assert_eq!(plain["mentions"], json!(["guide"]));
    assert_eq!(plain["origin"], "local_html");
    assert_eq!(plain["source"], YT_SHORT_URL);
    assert_eq!(plain["tracks"], json!([]));
    assert!(plain.get("subtitles").is_none());
    assert!(plain["evidence"].is_array());
    assert_no_secret(&plain);

    let denied = write_file(
        root,
        "denied.html",
        yt_page(&yt_player(true, "LOGIN_REQUIRED"), YT_SHORT_URL, None),
    );
    let cap = ok(
        root,
        &[YT_SHORT_URL, "--html", path_str(&denied), "--capabilities"],
        None,
    );
    assert_eq!(cap["duration"], 4);
    assert_eq!(cap["available"]["video"], false);
    assert_eq!(cap["available"]["audio"], false);
    assert_eq!(cap["available"]["thumbnails"], false);
    assert_eq!(cap["items"][0]["variants"], json!([]));
    assert_no_secret(&cap);

    let mut sabr = yt_player(false, "OK");
    sabr["streamingData"]["serverAbrStreamingUrl"] = json!(CLIP);
    for row in sabr["streamingData"]["adaptiveFormats"]
        .as_array_mut()
        .expect("adaptive")
    {
        row.as_object_mut().expect("format").remove("url");
    }
    let sabr_page = write_file(root, "sabr.html", yt_page(&sabr, YT_SHORT_URL, None));
    let cap = ok(
        root,
        &[
            YT_SHORT_URL,
            "--html",
            path_str(&sabr_page),
            "--capabilities",
        ],
        None,
    );
    assert_eq!(cap["items"][0]["server_abr"], true);
    assert_eq!(cap["available"]["video"], false);
    assert!(
        cap["items"][0]["variants"]
            .as_array()
            .expect("variants")
            .iter()
            .all(|variant| variant["kind"] == "thumbnail")
    );
    assert!(
        cap["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("server-managed playback")))
    );
    assert_no_secret(&cap);
}

#[test]
fn youtube_identity_rejections_and_watch_thread_scope() {
    let tmp = TempDir::new("yt-identity");
    let root = tmp.path();
    let player = yt_player(true, "OK");

    let wrong_canonical = write_file(
        root,
        "wrong-canonical.html",
        yt_page(&player, "https://www.youtube.com/shorts/0123456789B", None),
    );
    assert_eq!(
        err(
            root,
            &[YT_SHORT_URL, "--html", path_str(&wrong_canonical)],
            None
        ),
        "canonical identity mismatch"
    );

    let wrong_player = write_file(
        root,
        "wrong-player.html",
        yt_page(&player, "https://www.youtube.com/shorts/0123456789B", None),
    );
    let wrong_url = "https://www.youtube.com/shorts/0123456789B";
    assert_eq!(
        err(root, &[wrong_url, "--html", path_str(&wrong_player)], None),
        "YouTube item mismatch"
    );

    let meta_mismatch = write_file(
        root,
        "meta-mismatch.html",
        format!(
            "<meta name=\"videoId\" content=\"0123456789B\">{}",
            yt_page(&player, YT_SHORT_URL, None)
        ),
    );
    assert_eq!(
        err(
            root,
            &[YT_SHORT_URL, "--html", path_str(&meta_mismatch)],
            None
        ),
        "YouTube video ID mismatch"
    );

    let mut watch_player = player.clone();
    watch_player["videoDetails"]["shortDescription"] = json!("Travel");
    let watch = write_file(
        root,
        "watch.html",
        yt_page(&watch_player, YT_SHORT_URL, Some(&watch_initial(YT_ID))),
    );
    let doc = ok(
        root,
        &[YT_SHORT_URL, "--html", path_str(&watch), "--comments"],
        None,
    );
    assert_eq!(doc["description"], "Travel in Japan");
    assert_eq!(
        doc["metrics"],
        json!({"views": 523, "likes": 1234, "comments": 3})
    );
    assert_eq!(doc["comment_source"], "embedded");
    let comments = doc["comments"].as_array().expect("comments");
    assert_eq!(comments.len(), 2);
    assert_eq!(comments[0]["id"], "a");
    assert_eq!(comments[0]["parent_id"], Value::Null);
    assert_eq!(comments[0]["author"], "User a");
    assert_eq!(comments[0]["text"], "Text a");
    assert_eq!(comments[1]["id"], "b");
    assert_eq!(comments[1]["parent_id"], "a");
    assert_eq!(comments[1]["author"], "User b");
    let evidence = doc["evidence"].as_array().expect("evidence");
    let reply = evidence
        .iter()
        .find(|row| row["pointer"] == "/comments/1/text")
        .expect("comment evidence");
    assert_eq!(reply["author"], "User b");
    assert_eq!(reply["parent_id"], "a");
    assert_eq!(reply["method"], "embedded");
    assert!(
        doc["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("Only embedded public comments")))
    );
    assert_no_secret(&doc);

    let limited = ok(
        root,
        &[
            YT_SHORT_URL,
            "--html",
            path_str(&watch),
            "--comments",
            "--max-comments",
            "1",
        ],
        None,
    );
    assert_eq!(limited["comments"].as_array().expect("comments").len(), 1);

    let scoped = write_file(
        root,
        "scoped.html",
        yt_page(
            &watch_player,
            YT_SHORT_URL,
            Some(&watch_initial("0123456789B")),
        ),
    );
    let scoped_doc = ok(
        root,
        &[YT_SHORT_URL, "--html", path_str(&scoped), "--comments"],
        None,
    );
    assert_eq!(scoped_doc["description"], "Travel");
    assert_eq!(scoped_doc["metrics"], json!({"views": 523}));
    assert_eq!(scoped_doc["comments"], json!([]));
    assert_eq!(scoped_doc["comment_source"], "embedded");

    let compact_initial = json!({
        "currentVideoEndpoint": {"watchEndpoint": {"videoId": YT_ID}},
        "contents": {
            "twoColumnWatchNextResults": {
                "results": {
                    "results": {
                        "contents": [{
                            "videoPrimaryInfoRenderer": {
                                "videoActions": {
                                    "menuRenderer": {
                                        "topLevelButtons": [{
                                            "segmentedLikeDislikeButtonRenderer": {
                                                "likeButton": {
                                                    "toggleButtonRenderer": {
                                                        "defaultText": {"accessibility": {"accessibilityData": {"label": "1.2K"}}}
                                                    }
                                                }
                                            }
                                        }]
                                    }
                                }
                            }
                        }, {
                            "itemSectionRenderer": {
                                "header": {
                                    "commentsHeaderRenderer": {
                                        "countText": {"simpleText": "1.2K"}
                                    }
                                }
                            }
                        }]
                    }
                }
            }
        }
    });
    let compact_page = write_file(
        root,
        "compact.html",
        yt_page(&player, YT_SHORT_URL, Some(&compact_initial)),
    );
    let compact = ok(
        root,
        &[YT_SHORT_URL, "--html", path_str(&compact_page)],
        None,
    );
    assert_eq!(compact["metrics"], json!({"views": 523}));
}

#[test]
fn youtube_shorts_embedded_and_local_subtitles() {
    let tmp = TempDir::new("yt-subs");
    let root = tmp.path();
    let page = write_file(
        root,
        "transcript.html",
        yt_page(
            &yt_player(true, "OK"),
            YT_SHORT_URL,
            Some(&transcript_initial()),
        ),
    );

    let doc = ok(
        root,
        &[YT_SHORT_URL, "--html", path_str(&page), "--subtitles"],
        None,
    );
    assert_eq!(
        doc["subtitles"],
        json!([
            {"text": "Hello", "start_ms": 500, "end_ms": 900},
            {"text": "World!", "start_ms": 900, "end_ms": 1500}
        ])
    );
    assert_eq!(
        doc["subtitle_source"],
        json!({"language": "", "kind": "embedded", "format": "youtube_panel"})
    );
    assert_eq!(doc["tracks"][0]["kind"], "embedded");
    assert_eq!(doc["tracks"][0]["format"], "youtube_panel");
    assert!(doc["tracks"][0].get("cues").is_none());
    let evidence = doc["evidence"].as_array().expect("evidence");
    let cue = evidence
        .iter()
        .find(|row| row["pointer"] == "/subtitles/0/text")
        .expect("subtitle evidence");
    assert_eq!(cue["start_ms"], 500);
    assert_eq!(cue["end_ms"], 900);
    assert_eq!(cue["track"]["format"], "youtube_panel");
    assert_eq!(cue["track"]["kind"], "embedded");
    assert_no_secret(&doc);

    let wrong_language = ok(
        root,
        &[
            YT_SHORT_URL,
            "--html",
            path_str(&page),
            "--subtitles",
            "--language",
            "es",
        ],
        None,
    );
    assert!(wrong_language.get("subtitles").is_none());
    assert!(
        wrong_language["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("No downloadable subtitle track")))
    );
    assert!(!wrong_language.to_string().contains("public source failed"));

    let plain = ok(root, &[YT_SHORT_URL, "--html", path_str(&page)], None);
    assert!(plain.get("subtitles").is_none());
    assert_eq!(plain["tracks"].as_array().expect("tracks").len(), 1);
    assert!(plain["tracks"][0].get("cues").is_none());
    assert!(!plain.to_string().contains("initialSegments"));

    let mut captioned_player = yt_player(true, "OK");
    captioned_player["captions"] = json!({
        "playerCaptionsTracklistRenderer": {
            "captionTracks": [{
                "baseUrl": "https://www.youtube.com/api/timedtext?v=0123456789A&lang=en&token=PRIVATE",
                "languageCode": "en",
                "kind": "asr"
            }]
        }
    });
    let caption_page = write_file(
        root,
        "captions-track.html",
        yt_page(&captioned_player, YT_SHORT_URL, None),
    );
    let offline = ok(
        root,
        &[
            YT_SHORT_URL,
            "--html",
            path_str(&caption_page),
            "--subtitles",
        ],
        None,
    );
    assert!(offline.get("subtitles").is_none());
    assert_eq!(offline["tracks"][0]["language"], "en");
    assert_eq!(offline["tracks"][0]["kind"], "asr");
    assert_eq!(offline["tracks"][0]["format"], "timedtext");
    assert!(
        offline["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("No downloadable subtitle track")))
    );
    assert!(!offline.to_string().contains("public source failed"));
    assert_no_secret(&offline);

    let captions = write_file(
        root,
        "local.vtt",
        "WEBVTT\n\n1\n00:01.100 --> 00:02.500 align:start\n<b>八昌</b> &amp; me",
    );
    let local = ok(
        root,
        &[
            YT_SHORT_URL,
            "--html",
            path_str(&page),
            "--captions",
            path_str(&captions),
            "--language",
            "es",
        ],
        None,
    );
    assert_eq!(
        local["subtitles"],
        json!([{"text": "八昌 & me", "start_ms": 1100, "end_ms": 2500}])
    );
    assert_eq!(local["subtitle_source"]["kind"], "local_file");
    assert_eq!(local["subtitle_source"]["language"], "es");
    let digest = local["subtitle_source"]["sha256"].as_str().expect("sha256");
    assert_eq!(digest.len(), 64);
    assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(
        local["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("Caption file supplied locally")))
    );
    let local_evidence = local["evidence"]
        .as_array()
        .expect("evidence")
        .iter()
        .find(|row| row["pointer"] == "/subtitles/0/text")
        .expect("local caption evidence");
    assert_eq!(local_evidence["track"]["kind"], "local_file");
    assert_eq!(local_evidence["track"]["language"], "es");
    assert_eq!(local_evidence["track"]["sha256"], digest);
    assert_no_secret(&local);
}

#[test]
fn local_captions_formats_interval_and_limits() {
    let tmp = TempDir::new("captions");
    let root = tmp.path();
    let page = write_file(
        root,
        "tiktok.html",
        tiktok_page(&tiktok_item("caption fixture"), "sigi"),
    );
    let formats = [
        "WEBVTT\n\n1\n00:01.100 --> 00:02.500 align:start\n<b>八昌</b> &amp; me",
        "1\r\n00:00:01,100 --> 00:00:02,500\r\n八昌 & me",
        "{\"events\":[{\"tStartMs\":1100,\"dDurationMs\":1400,\"segs\":[{\"utf8\":\"八昌 & me\"}]}]}",
        "{\"utterances\":[{\"start_time\":1100,\"end_time\":2500,\"text\":\"八昌 & me\",\"words\":null}]}",
        "<transcript><text start=\"1.1\" dur=\"1.4\">八昌 &amp; me</text></transcript>",
        "<timedtext><body><p t=\"1100\" d=\"1400\"><s>八昌 &amp; me</s></p></body></timedtext>",
    ];
    for (index, body) in formats.iter().enumerate() {
        let path = write_file(root, &format!("caption-{index}.txt"), body);
        let doc = ok(
            root,
            &[
                TT_URL,
                "--html",
                path_str(&page),
                "--captions",
                path_str(&path),
            ],
            None,
        );
        assert_eq!(
            doc["subtitles"],
            json!([{"text": "八昌 & me", "start_ms": 1100, "end_ms": 2500}]),
            "format {index}"
        );
    }

    let interval_file = write_file(
        root,
        "interval.vtt",
        "WEBVTT\n\n00:00.900 --> 00:01.100\nA\n\n00:01.900 --> 00:02.100\nB\n\n00:02.000 --> 00:02.500\nC",
    );
    let interval = ok(
        root,
        &[
            TT_URL,
            "--html",
            path_str(&page),
            "--captions",
            path_str(&interval_file),
            "--start",
            "1",
            "--end",
            "2",
        ],
        None,
    );
    assert_eq!(
        interval["interval"],
        json!({"start_ms": 1000, "end_ms": 2000})
    );
    assert_eq!(
        interval["subtitles"]
            .as_array()
            .expect("subtitles")
            .iter()
            .map(|cue| cue["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["A", "B"]
    );

    let invalid = [
        "",
        "<html>verify</html>",
        "01:00.000 --> 00:00.000\nx",
        "<!DOCTYPE test><transcript/>",
        "{\"events\":[{\"segs\":[{}]}]}",
        "{\"utterances\":[{\"start_time\":1,\"end_time\":1,\"text\":\"bad\"}]}",
        "{\"utterances\":[{\"start_time\":false,\"end_time\":2,\"text\":\"bad\"}]}",
        "{\"utterances\":[{\"start_time\":2,\"end_time\":5,\"text\":null}]}",
        "{\"utterances\":{}}",
        "<transcript><text start=\"0\" dur=\"604801\">late</text></transcript>",
    ];
    for (index, body) in invalid.iter().enumerate() {
        let path = write_file(root, &format!("invalid-{index}.txt"), body);
        err(
            root,
            &[
                TT_URL,
                "--html",
                path_str(&page),
                "--captions",
                path_str(&path),
            ],
            None,
        );
    }

    let mut events = String::from("{\"events\":[");
    for index in 0..20_001 {
        if index > 0 {
            events.push(',');
        }
        events.push_str("{\"tStartMs\":0,\"dDurationMs\":1000,\"segs\":[{\"utf8\":\"x\"}]}");
    }
    events.push_str("]}");
    let huge_cues = write_file(root, "too-many-cues.json", events);
    let message = err(
        root,
        &[
            TT_URL,
            "--html",
            path_str(&page),
            "--captions",
            path_str(&huge_cues),
        ],
        None,
    );
    assert!(message.contains("invalid subtitle bounds"), "{message}");
}

#[test]
fn instagram_reel_identity_comments_and_gates() {
    let tmp = TempDir::new("ig-reel");
    let root = tmp.path();
    let html = write_file(
        root,
        "reel.html",
        relay_page(&[
            polaris_payload(
                Some(json!({"code": "other", "caption": {"text": "wrong"}})),
                false,
            ),
            polaris_payload(None, false),
        ]),
    );
    let doc = ok(
        root,
        &[IG_URL, "--html", path_str(&html), "--comments"],
        None,
    );
    assert_eq!(doc["platform"], "instagram");
    assert_eq!(doc["post_id"], "Demo");
    assert_eq!(doc["author"], "Writer");
    assert_eq!(doc["description"], "Café 東京");
    assert_eq!(
        doc["metrics"],
        json!({"views": 17, "likes": 0, "comments": 2})
    );
    assert_eq!(doc["published_at"], "2023-11-14T22:13:20+00:00");
    let comments = doc["comments"].as_array().expect("comments");
    assert_eq!(comments.len(), 2);
    assert_eq!(comments[0]["author"], "Someone");
    assert_eq!(comments[0]["text"], "One");
    assert_eq!(comments[1]["parent_id"], "511");
    assert_eq!(comments[1]["text"], "Two");
    assert_eq!(doc["comment_source"], "embedded");
    let evidence = doc["evidence"].as_array().expect("evidence");
    let comment = evidence
        .iter()
        .find(|row| row["pointer"] == "/comments/1/text")
        .expect("comment evidence");
    assert_eq!(comment["parent_id"], "511");
    assert_eq!(comment["method"], "embedded");
    assert_no_secret(&doc);

    let no_comments = ok(root, &[IG_URL, "--html", path_str(&html)], None);
    assert_eq!(no_comments["comments"], json!([]));

    let mismatch = write_file(
        root,
        "mismatch.html",
        relay_page(&[polaris_payload(Some(json!({"code": "demo"})), false)]),
    );
    assert_eq!(
        err(root, &[IG_URL, "--html", path_str(&mismatch)], None),
        "Instagram shortcode mismatch"
    );

    let bad_canonical = write_file(
        root,
        "bad-canonical.html",
        format!(
            "<link rel=\"canonical\" href=\"https://evil.example/\">{}",
            relay_page(&[polaris_payload(None, false)])
        ),
    );
    assert_eq!(
        err(root, &[IG_URL, "--html", path_str(&bad_canonical)], None),
        "use a canonical public post URL"
    );
    let relative_other = write_file(
        root,
        "relative-other.html",
        format!(
            "<link rel=\"canonical\" href=\"/p/Ab35/\">{}",
            relay_page(&[polaris_payload(None, false)])
        ),
    );
    assert_eq!(
        err(root, &[IG_URL, "--html", path_str(&relative_other)], None),
        "canonical identity mismatch"
    );

    let preview = format!(
        "<link rel=\"canonical\" href=\"{IG_URL}\"><meta property=\"og:description\" content=\"Preview\"><meta property=\"og:video\" content=\"{IGVIDEO}\">"
    );
    for payload in [
        polaris_payload(
            Some(json!({"user": {"username": "Writer", "is_private": true}})),
            false,
        ),
        polaris_payload(Some(json!({"is_gated": true})), false),
        json!({"xig_polaris_media": {"if_not_gated_logged_out": null}}),
    ] {
        let page = write_file(
            root,
            "gated.html",
            format!("{preview}{}", relay_page(&[payload])),
        );
        let message = err(root, &[IG_URL, "--html", path_str(&page)], None);
        assert!(
            message.contains("restricted") || message.contains("did not expose a public item"),
            "unexpected gate error: {message}"
        );
    }

    let preview_page = write_file(root, "preview.html", &preview);
    let preview_cap = ok(
        root,
        &[IG_URL, "--html", path_str(&preview_page), "--capabilities"],
        None,
    );
    assert_eq!(preview_cap["available"]["video"], true);
    assert_eq!(preview_cap["available"]["audio"], true);
    assert!(
        preview_cap["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("Open Graph preview only")))
    );
    assert_no_secret(&preview_cap);

    let can_download_false = write_file(
        root,
        "can-download-false.html",
        format!(
            "{preview}{}",
            relay_page(&[polaris_payload(
                Some(json!({"video_url": IGVIDEO, "display_url": IGPHOTO})),
                true
            )])
        ),
    );
    let cap = ok(
        root,
        &[
            IG_URL,
            "--html",
            path_str(&can_download_false),
            "--capabilities",
        ],
        None,
    );
    assert_eq!(cap["available"]["video"], false);
    assert_eq!(cap["available"]["audio"], false);
    assert_eq!(cap["available"]["thumbnails"], true);
    assert_no_secret(&cap);
}

#[test]
fn instagram_carousel_resolve_and_dash_manifest_filters() {
    let tmp = TempDir::new("ig-carousel");
    let root = tmp.path();
    let post = json!({
        "shortcode": "Demo",
        "owner": {"username": "Writer"},
        "edge_sidecar_to_children": {
            "edges": [
                {"node": {"media_type": 1, "display_resources": [{"src": IGPHOTO, "config_width": 300}]}},
                {"node": {
                    "media_type": 2,
                    "video_duration": 3.5,
                    "video_versions": [{"url": IGVIDEO, "height": 480}],
                    "has_audio": false,
                    "video_dash_manifest": dash_xml()
                }},
                {"node": {
                    "media_type": 2,
                    "video_duration": 4,
                    "dash_info": {"video_dash_manifest": dash_xml()}
                }},
                {"node": {"media_type": 2, "video_url": IGVIDEO, "can_download": false}}
            ]
        }
    });
    let page = write_file(
        root,
        "carousel.html",
        format!(
            "<link rel=\"canonical\" href=\"{IG_URL}\"><script type=\"application/json\">{}</script>",
            serde_json::to_string(&json!({"data": {"xdt_shortcode_media": post}})).expect("json")
        ),
    );
    let cap = ok(
        root,
        &[IG_URL, "--html", path_str(&page), "--capabilities"],
        None,
    );
    let items = cap["items"].as_array().expect("items");
    assert_eq!(items.len(), 4);
    assert_eq!(items[0]["image"], true);
    assert_eq!(
        items[0]["variants"],
        json!([{"kind": "thumbnail", "width": 300}])
    );
    assert_eq!(items[1]["video"], true);
    assert_eq!(items[1]["audio"], false);
    assert_eq!(items[1]["duration"], 4);
    assert_eq!(items[2]["video"], true);
    assert_eq!(items[2]["audio"], true);
    assert_eq!(items[3]["video"], false);
    assert_eq!(items[3]["variants"], json!([]));
    assert_no_secret(&cap);

    let resolved = ok(
        root,
        &[IG_URL, "--html", path_str(&page), "--resolve"],
        None,
    );
    assert_eq!(resolved["kind"], "pirgano.media.v2");
    assert_eq!(resolved["post"]["origin"], "local_html");
    assert_eq!(
        resolved["resources"].as_array().expect("resources").len(),
        4
    );
    assert_eq!(resolved["resources"][0]["variants"][0]["url"], IGPHOTO);
    assert_eq!(resolved["available"]["video"], true);
    assert_eq!(resolved["available"]["audio"], true);
    assert_eq!(resolved["available"]["thumbnails"], true);
    assert!(
        resolved["post"]["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("User-supplied Instagram HTML")))
    );
    assert_no_secret(&resolved["post"]);

    let mut carousel_handoff = resolved.clone();
    assert_eq!(
        ok(root, &["-", "--capabilities"], Some(&resolved.to_string()))["default_item"],
        1
    );
    carousel_handoff["default_item"] = json!(2);
    let db = root.join("carousel.sqlite");
    let archived = ok(
        root,
        &["-", "--index", path_str(&db)],
        Some(&carousel_handoff.to_string()),
    );
    assert_eq!(archived["origin"], "pipeline");
    assert_eq!(archived["archive_key"], format!("{IG_URL}#item=2"));
    assert_no_secret(&archived);
    let cap2 = ok(
        root,
        &["-", "--capabilities"],
        Some(&carousel_handoff.to_string()),
    );
    assert_eq!(cap2["default_item"], 2);
    assert!(
        !fs::read(&db)
            .expect("read sqlite")
            .windows(7)
            .any(|window| window == b"PRIVATE")
    );
    let fetched = ok(
        root,
        &[
            "--get",
            &format!("{IG_URL}#item=2"),
            "--index",
            path_str(&db),
        ],
        None,
    );
    assert_eq!(fetched["archive_key"], format!("{IG_URL}#item=2"));
    assert_eq!(fetched["source"], IG_URL);

    let base_dash = dash_xml();
    let manifests = [
        "<malformed".to_owned(),
        format!("<!DOCTYPE MPD>{base_dash}"),
        base_dash.replace("type=\"static\"", "type=\"dynamic\""),
        base_dash.replace("<Period>", "<Period><ContentProtection/>"),
        base_dash.replace("<Period>", "<Period><SegmentTemplate/>"),
        base_dash.replace("<Period>", "<Period><SegmentList/>"),
        base_dash.replace(
            "<Initialization ",
            "<Initialization sourceURL=\"https://127.0.0.1/\" ",
        ),
        base_dash
            .replace("audio.cdninstagram.com", "127.0.0.1")
            .replace("scontent.fbcdn.net", "scontent.fbcdn.net.invalid"),
        format!("{base_dash}{}", " ".repeat(524_288)),
    ];
    let bad_edges: Vec<Value> = manifests
        .iter()
        .map(|xml| json!({"node": {"media_type": 2, "video_dash_manifest": xml}}))
        .collect();
    let bad_post = json!({
        "shortcode": "Demo",
        "owner": {"username": "Writer"},
        "caption": {"text": "Café 東京"},
        "edge_sidecar_to_children": {"edges": bad_edges}
    });
    let bad_page = write_file(
        root,
        "bad-dash.html",
        format!(
            "<script type=\"application/json\">{}</script>",
            serde_json::to_string(&json!({"data": {"xdt_shortcode_media": bad_post}}))
                .expect("json")
        ),
    );
    let bad_cap = ok(
        root,
        &[IG_URL, "--html", path_str(&bad_page), "--capabilities"],
        None,
    );
    let bad_items = bad_cap["items"].as_array().expect("items");
    assert_eq!(bad_items.len(), manifests.len());
    for item in bad_items {
        assert_eq!(item["variants"], json!([]));
        assert_eq!(item["video"], false);
        assert_eq!(item["audio"], false);
    }
    let warnings = bad_cap["warnings"].as_array().expect("warnings");
    assert_eq!(
        warnings
            .iter()
            .filter(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("no additional supported standalone DASH")))
            .count(),
        manifests.len()
    );
    assert_no_secret(&bad_cap);
    let bad_doc = ok(root, &[IG_URL, "--html", path_str(&bad_page)], None);
    assert_eq!(bad_doc["description"], "Café 東京");
}

#[test]
fn reddit_thread_scope_and_no_open_graph_fallback() {
    let tmp = TempDir::new("reddit");
    let root = tmp.path();
    let html = r#"<shreddit-post permalink="/r/travel/comments/abc/example/" post-title="Topic" author="OP" created-timestamp="1700000000" comment-count="2" score="42"><div slot="text-body"><p>Details</p></div></shreddit-post><shreddit-comment thingid="t1_1" permalink="/r/travel/comments/abc/example/1" author="one"><div slot="comment">First</div><shreddit-comment thingid="t1_2" permalink="/r/travel/comments/abc/example/2" author="two"><div slot="comment">Reply</div></shreddit-comment></shreddit-comment><shreddit-comment thingid="t1_3" permalink="/r/travel/comments/def/other/3" author="three"><div slot="comment">Ignore</div></shreddit-comment>"#;
    let page = write_file(root, "thread.html", html);
    let doc = ok(
        root,
        &[REDDIT_URL, "--html", path_str(&page), "--comments"],
        None,
    );
    assert_eq!(doc["platform"], "reddit");
    assert_eq!(doc["post_id"], "abc");
    assert_eq!(doc["title"], "Topic");
    assert_eq!(doc["author"], "OP");
    assert_eq!(doc["description"], "Details");
    assert_eq!(doc["metrics"], json!({"comments": 2, "score": 42}));
    assert_eq!(doc["published_at"], "2023-11-14T22:13:20+00:00");
    let comments = doc["comments"].as_array().expect("comments");
    assert_eq!(comments.len(), 2);
    assert_eq!(comments[0]["text"], "First");
    assert_eq!(comments[0]["parent_id"], Value::Null);
    assert_eq!(comments[1]["text"], "Reply");
    assert_eq!(comments[1]["parent_id"], "t1_1");
    assert_eq!(comments[1]["author"], "two");
    assert_eq!(doc["comment_source"], "embedded");
    let evidence = doc["evidence"].as_array().expect("evidence");
    let reply = evidence
        .iter()
        .find(|row| row["pointer"] == "/comments/1/text")
        .expect("reddit comment evidence");
    assert_eq!(reply["author"], "two");
    assert_eq!(reply["parent_id"], "t1_1");
    assert_eq!(reply["method"], "embedded");
    assert_no_secret(&doc);

    let limited = ok(
        root,
        &[
            REDDIT_URL,
            "--html",
            path_str(&page),
            "--comments",
            "--max-comments",
            "1",
        ],
        None,
    );
    assert_eq!(limited["comments"].as_array().expect("comments").len(), 1);

    let plain = ok(root, &[REDDIT_URL, "--html", path_str(&page)], None);
    assert_eq!(plain["comments"], json!([]));

    let og_only = write_file(
        root,
        "og-only.html",
        format!(
            "<link rel=\"canonical\" href=\"{REDDIT_URL}\"><meta property=\"og:description\" content=\"Preview\">"
        ),
    );
    assert_eq!(
        err(root, &[REDDIT_URL, "--html", path_str(&og_only)], None),
        "no matching public item"
    );

    let wrong_thread = write_file(
        root,
        "wrong-thread.html",
        format!(
            "<link rel=\"canonical\" href=\"https://www.reddit.com/r/travel/comments/def/example/\">{html}"
        ),
    );
    assert_eq!(
        err(root, &[REDDIT_URL, "--html", path_str(&wrong_thread)], None),
        "canonical identity mismatch"
    );
}

#[test]
fn tiktok_layouts_identity_metrics_comments_and_resources() {
    let tmp = TempDir::new("tiktok");
    let root = tmp.path();
    let item = tiktok_item("hello #台灣 @one.two");
    let page = write_file(root, "sigi.html", tiktok_page(&item, "sigi"));
    let doc = ok(
        root,
        &[TT_URL, "--html", path_str(&page), "--comments"],
        None,
    );
    assert_eq!(doc["platform"], "tiktok");
    assert_eq!(doc["post_id"], "1234");
    assert_eq!(doc["author"], "@demo");
    assert_eq!(doc["description"], "hello #台灣 @one.two");
    assert_eq!(
        doc["metrics"],
        json!({"views": 123, "shares": 7, "saves": 4, "comments": 5})
    );
    assert_eq!(doc["hashtags"], json!(["台灣"]));
    assert_eq!(doc["mentions"], json!(["one.two"]));
    assert_eq!(doc["published_at"], "2023-11-14T22:13:20+00:00");
    let tracks = doc["tracks"].as_array().expect("tracks");
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0]["language"], "spa-ES");
    assert_eq!(tracks[0]["kind"], "ASR");
    assert_eq!(tracks[0]["format"], "webvtt");
    assert!(tracks[0].get("url").is_none());
    let comments = doc["comments"].as_array().expect("comments");
    assert_eq!(comments.len(), 2);
    assert_eq!(comments[0]["id"], "111");
    assert_eq!(comments[0]["author"], "j");
    assert_eq!(comments[1]["id"], "222");
    assert_eq!(comments[1]["parent_id"], "111");
    assert_eq!(comments[1]["text"], "reply");
    let evidence = doc["evidence"].as_array().expect("evidence");
    assert!(
        evidence
            .iter()
            .any(|row| row["pointer"] == "/comments/1/text" && row["parent_id"] == "111")
    );
    assert_no_secret(&doc);

    let plain = ok(root, &[TT_URL, "--html", path_str(&page)], None);
    assert_eq!(plain["comments"], json!([]));
    assert_no_secret(&plain);

    for layout in ["next", "universal"] {
        let alternate = write_file(root, &format!("{layout}.html"), tiktok_page(&item, layout));
        let parsed = ok(root, &[TT_URL, "--html", path_str(&alternate)], None);
        assert_eq!(parsed["author"], "@demo", "layout {layout}");
        assert_eq!(parsed["description"], "hello #台灣 @one.two");
        assert_eq!(parsed["metrics"]["views"], 123);
    }

    let cap = ok(
        root,
        &[TT_URL, "--html", path_str(&page), "--capabilities"],
        None,
    );
    assert_eq!(cap["platform"], "tiktok");
    assert_eq!(cap["duration"], 3);
    assert_eq!(cap["available"]["video"], true);
    assert_eq!(cap["available"]["audio"], true);
    assert_eq!(cap["available"]["thumbnails"], true);
    let variants = cap["items"][0]["variants"].as_array().expect("variants");
    assert!(
        variants
            .iter()
            .any(|variant| variant["kind"] == "thumbnail")
    );
    assert!(variants.iter().any(|variant| variant["kind"] == "combined"));
    for variant in variants {
        assert!(
            variant.get("url").is_none(),
            "capabilities exposed {variant}"
        );
    }
    assert_no_secret(&cap);

    let mut wrong_author = item.clone();
    wrong_author["author"] = json!("other");
    let wrong_author_page = write_file(
        root,
        "wrong-author.html",
        tiktok_page(&wrong_author, "sigi"),
    );
    assert_eq!(
        err(
            root,
            &[TT_URL, "--html", path_str(&wrong_author_page)],
            None
        ),
        "TikTok author or item mismatch"
    );
    let mut wrong_id = item.clone();
    wrong_id["id"] = json!("999");
    let wrong_id_page = write_file(root, "wrong-id.html", tiktok_page(&wrong_id, "sigi"));
    assert_eq!(
        err(root, &[TT_URL, "--html", path_str(&wrong_id_page)], None),
        "TikTok author or item mismatch"
    );

    let mut private_item = item.clone();
    private_item["privateItem"] = json!(true);
    let private_page = write_file(root, "private.html", tiktok_page(&private_item, "sigi"));
    let private_cap = ok(
        root,
        &[TT_URL, "--html", path_str(&private_page), "--capabilities"],
        None,
    );
    assert_eq!(private_cap["available"]["video"], false);
    assert_eq!(private_cap["available"]["audio"], false);
    assert_eq!(private_cap["available"]["thumbnails"], false);
    assert_eq!(private_cap["items"][0]["variants"], json!([]));
    assert_no_secret(&private_cap);

    let mut no_comments = item.clone();
    no_comments
        .as_object_mut()
        .expect("item object")
        .remove("comments");
    let no_comments_page = write_file(root, "no-comments.html", tiktok_page(&no_comments, "sigi"));
    let reported = ok(
        root,
        &[TT_URL, "--html", path_str(&no_comments_page), "--comments"],
        None,
    );
    assert_eq!(reported["comments"], json!([]));
    assert!(
        reported["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("no embedded comments were readable")))
    );
}

#[test]
fn evidence_archive_unicode_chunks_provenance_and_search() {
    let tmp = TempDir::new("evidence");
    let root = tmp.path();
    let phrase = "Coastal Museum of Natural History";
    let description = format!(
        "{}。八昌 {}  {phrase} {}",
        "旅".repeat(548),
        "x".repeat(36),
        "y".repeat(500)
    );
    let item = json!({
        "id": "1234",
        "author": "demo",
        "desc": description,
        "statsV2": {"playCount": "900", "collectCount": "0"},
        "stickersOnItem": [{"stickerText": ["Daimarudo"]}]
    });
    let page = write_file(root, "long.html", tiktok_page(&item, "universal"));
    let db = root.join("archive.sqlite");
    let doc = ok(
        root,
        &[TT_URL, "--html", path_str(&page), "--index", path_str(&db)],
        None,
    );
    assert_eq!(doc["description"], description);
    assert_eq!(doc["metrics"], json!({"views": 900, "saves": 0}));
    assert_eq!(doc["stickers"], json!(["Daimarudo"]));
    let evidence = doc["evidence"].as_array().expect("evidence");
    let description_refs: Vec<&Value> = evidence
        .iter()
        .filter(|row| row["pointer"] == "/description")
        .collect();
    assert!(description_refs.len() >= 2);
    let mut cursor = 0u64;
    for row in &description_refs {
        assert_eq!(row["start"].as_u64().expect("start"), cursor);
        let end = row["end"].as_u64().expect("end");
        assert!(end > cursor && end - cursor <= 600);
        let digest = row["sha256"].as_str().expect("sha256");
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(row["author"], "@demo");
        cursor = end;
    }
    assert_eq!(cursor as usize, description.chars().count());
    let sticker_ref = evidence
        .iter()
        .find(|row| row["pointer"] == "/stickers/0")
        .expect("sticker evidence");
    assert_eq!(sticker_ref["author"], "@demo");
    assert!(!doc.to_string().contains("PRIVATE"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&db)
            .expect("archive metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "archive must be private: {mode:o}");
    }
    assert!(
        !fs::read(&db)
            .expect("read archive")
            .windows(7)
            .any(|window| window == b"PRIVATE")
    );

    let fetched = ok(root, &["--get", TT_URL, "--index", path_str(&db)], None);
    assert_eq!(fetched, doc);

    let hit = ok(
        root,
        &[
            "--search",
            "Coastal Museum of Natural History",
            "--index",
            path_str(&db),
            "--limit",
            "5",
        ],
        None,
    );
    let results = hit["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(result["source"], TT_URL);
    assert_eq!(result["origin"], "local_html");
    assert_eq!(result["evidence"]["pointer"], "/description");
    let start = result["evidence"]["start"].as_u64().expect("start") as usize;
    let end = result["evidence"]["end"].as_u64().expect("end") as usize;
    let chars: Vec<char> = description.chars().collect();
    let expected: String = chars[start..end].iter().collect();
    let text = result["text"].as_str().expect("text");
    assert!(text.contains(phrase));
    assert_eq!(text, expected);

    let cjk = ok(root, &["--search", "八昌", "--index", path_str(&db)], None);
    assert!(
        cjk["results"]
            .as_array()
            .expect("results")
            .iter()
            .any(|row| row["text"]
                .as_str()
                .is_some_and(|text| text.contains("八昌")))
    );

    let sticker = ok(
        root,
        &["--search", "Daimarudo", "--index", path_str(&db)],
        None,
    );
    let sticker_hit = &sticker["results"].as_array().expect("results")[0];
    assert_eq!(sticker_hit["evidence"]["pointer"], "/stickers/0");
    assert_eq!(sticker_hit["text"], "Daimarudo");
}

#[test]
fn comments_file_provenance_and_comment_warnings() {
    let tmp = TempDir::new("comments");
    let root = tmp.path();
    let item = json!({
        "id": "1234",
        "author": "demo",
        "desc": "thread",
        "statsV2": {"commentCount": "4"}
    });
    let page = write_file(root, "page.html", tiktok_page(&item, "sigi"));
    let comments_file = write_file(
        root,
        "comments.json",
        serde_json::to_string(&json!({
            "source": TT_URL,
            "comments": [{
                "id": "1",
                "author": "Ana",
                "text": "First",
                "replies": [{"id": "2", "text": "Second"}]
            }]
        }))
        .expect("json"),
    );
    let doc = ok(
        root,
        &[
            TT_URL,
            "--html",
            path_str(&page),
            "--comments-file",
            path_str(&comments_file),
            "--max-comments",
            "2",
        ],
        None,
    );
    assert_eq!(doc["comment_source"], "local_file");
    let comments = doc["comments"].as_array().expect("comments");
    assert_eq!(comments.len(), 2);
    assert_eq!(comments[0]["author"], "Ana");
    assert_eq!(comments[0]["text"], "First");
    assert_eq!(comments[0]["parent_id"], Value::Null);
    assert_eq!(comments[1]["text"], "Second");
    assert_eq!(comments[1]["parent_id"], "1");
    assert!(
        doc["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("User-supplied comments")))
    );
    assert!(!doc.to_string().contains("Only embedded public comments"));
    let evidence = doc["evidence"].as_array().expect("evidence");
    let first = evidence
        .iter()
        .find(|row| row["pointer"] == "/comments/0/text")
        .expect("first comment evidence");
    assert_eq!(first["author"], "Ana");
    assert_eq!(first["method"], "local_file");
    let second = evidence
        .iter()
        .find(|row| row["pointer"] == "/comments/1/text")
        .expect("second comment evidence");
    assert_eq!(second["parent_id"], "1");
    assert_eq!(second["method"], "local_file");

    let wrong_source = write_file(
        root,
        "wrong-source.json",
        serde_json::to_string(&json!({"source": "https://wrong.invalid", "comments": []}))
            .expect("json"),
    );
    let message = err(
        root,
        &[
            TT_URL,
            "--html",
            path_str(&page),
            "--comments-file",
            path_str(&wrong_source),
        ],
        None,
    );
    assert_eq!(
        message,
        "comment file must identify the same source and contain a comments array"
    );

    let missing_array = write_file(
        root,
        "missing-array.json",
        serde_json::to_string(&json!({"source": TT_URL})).expect("json"),
    );
    let message = err(
        root,
        &[
            TT_URL,
            "--html",
            path_str(&page),
            "--comments-file",
            path_str(&missing_array),
        ],
        None,
    );
    assert_eq!(
        message,
        "comment file must identify the same source and contain a comments array"
    );

    let embedded = ok(
        root,
        &[TT_URL, "--html", path_str(&page), "--comments"],
        None,
    );
    assert_eq!(embedded["comments"], json!([]));
    assert_eq!(embedded["comment_source"], "embedded");
    assert!(
        embedded["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("no embedded comments were readable")))
    );
}

#[test]
fn limits_cli_content_and_truncation() {
    let tmp = TempDir::new("limits");
    let root = tmp.path();
    let item = tiktok_item("limits");
    let page = write_file(root, "page.html", tiktok_page(&item, "sigi"));

    for (flag, value) in [
        ("--limit", "0"),
        ("--limit", "33"),
        ("--max-comments", "0"),
        ("--max-comments", "501"),
        ("--item", "0"),
        ("--item", "21"),
    ] {
        let message = err(
            root,
            &[TT_URL, "--html", path_str(&page), flag, value],
            None,
        );
        assert!(
            message.contains("limit must be 1..32"),
            "flag {flag}={value}: {message}"
        );
    }

    for (start, end) in [("2", "2"), ("0", "901")] {
        let message = err(
            root,
            &[
                YT_SHORT_URL,
                "--html",
                path_str(&page),
                "--subtitles",
                "--start",
                start,
                "--end",
                end,
            ],
            None,
        );
        assert!(message.contains("invalid media interval"), "{message}");
    }

    let message = err(
        root,
        &[
            TT_URL,
            "--html",
            path_str(&page),
            "--capabilities",
            "--item",
            "2",
        ],
        None,
    );
    assert!(
        message.contains("--capabilities only inspects"),
        "{message}"
    );

    let message = err(
        root,
        &[YT_SHORT_URL, "--html", path_str(&page), "--resolve"],
        None,
    );
    assert!(message.contains("--resolve requires"), "{message}");

    let oversized = root.join("oversized.html");
    fs::write(&oversized, vec![b'a'; 6 * 1024 * 1024 + 1]).expect("write oversized");
    let message = err(root, &[TT_URL, "--html", path_str(&oversized)], None);
    assert!(message.contains("input exceeds 6 MiB"), "{message}");

    let edges: Vec<Value> = (0..21)
        .map(|index| {
            json!({"node": {
                "media_type": 1,
                "display_resources": [{"src": format!("{IGPHOTO}{index}"), "config_width": 100}]
            }})
        })
        .collect();
    let carousel = json!({
        "shortcode": "Demo",
        "owner": {"username": "Writer"},
        "edge_sidecar_to_children": {"edges": edges}
    });
    let carousel_page = write_file(
        root,
        "carousel-21.html",
        format!(
            "<script type=\"application/json\">{}</script>",
            serde_json::to_string(&json!({"data": {"xdt_shortcode_media": carousel}}))
                .expect("json")
        ),
    );
    let cap = ok(
        root,
        &[IG_URL, "--html", path_str(&carousel_page), "--capabilities"],
        None,
    );
    assert_eq!(cap["items"].as_array().expect("items").len(), 20);
    assert!(
        cap["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("Only the first 20 carousel items")))
    );

    let db = root.join("search.sqlite");
    ok(
        root,
        &[TT_URL, "--html", path_str(&page), "--index", path_str(&db)],
        None,
    );
    let too_many_terms = "a ".repeat(33);
    let message = err(
        root,
        &["--search", &too_many_terms, "--index", path_str(&db)],
        None,
    );
    assert!(message.contains("supply 1 to 32 search terms"), "{message}");
    let long_query = "a".repeat(513);
    let message = err(
        root,
        &["--search", &long_query, "--index", path_str(&db)],
        None,
    );
    assert!(message.contains("supply 1 to 32 search terms"), "{message}");
    let message = err(root, &["--search", "!!!", "--index", path_str(&db)], None);
    assert!(message.contains("supply 1 to 32 search terms"), "{message}");
}

#[test]
fn offline_handoff_subtitles_skip_media_and_audio_only_reports_unavailable() {
    let tmp = TempDir::new("offline-branches");
    let root = tmp.path();
    let mut captioned = youtube_handoff(CLIP, "Travel");
    captioned["post"]["subtitles"] = json!([
        {"text": "0", "start_ms": 0, "end_ms": 800},
        {"text": "1", "start_ms": 1000, "end_ms": 1800},
        {"text": "2", "start_ms": 2000, "end_ms": 2800},
        {"text": "3", "start_ms": 3000, "end_ms": 3800}
    ]);
    let doc = ok(
        root,
        &["-", "--start", "1", "--end", "3", "--transcribe"],
        Some(&captioned.to_string()),
    );
    assert_eq!(doc["branches"], json!({"transcript": "subtitles"}));
    assert_eq!(doc["interval"], json!({"start_ms": 1000, "end_ms": 3000}));
    assert_eq!(
        doc["subtitles"]
            .as_array()
            .expect("subtitles")
            .iter()
            .map(|cue| cue["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["1", "2"]
    );
    let warnings = doc["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    assert!(
        warnings
            .iter()
            .all(|warning| !warning.to_lowercase().contains("tinyasr"))
    );
    assert!(
        warnings
            .iter()
            .all(|warning| !warning.to_lowercase().contains("whisper"))
    );
    assert_no_secret(&doc);

    let combined_only = youtube_handoff(CLIP, "Travel");
    let doc = ok(
        root,
        &["-", "--audio-only"],
        Some(&combined_only.to_string()),
    );
    assert_eq!(doc["branches"], json!({"transcript": "unavailable"}));
    assert!(
        doc["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("No standalone audio resource advertised")))
    );
    assert_no_secret(&doc);
}

#[test]
fn sensitive_links_are_rejected_and_handoffs_cannot_persist_them() {
    let tmp = TempDir::new("sensitive");
    let root = tmp.path();

    let sensitive =
        "https://v16-webapp-prime.tiktok.com/key/video/tos/a/?token=PRIVATE&expires=999";
    let item = json!({
        "id": "1234",
        "author": "demo",
        "desc": format!("embedded {sensitive}")
    });
    let page = write_file(root, "leak.html", tiktok_page(&item, "sigi"));
    let out = run_cli(root, &[TT_URL, "--html", path_str(&page)], None);
    assert_ne!(out.code, Some(0));
    assert!(!out.stdout.contains("PRIVATE"), "{}", out.stdout);
    assert!(!out.stderr.contains("PRIVATE"), "{}", out.stderr);
    let message: Value = serde_json::from_str(out.stdout.trim()).expect("error json");
    assert_eq!(message["error"], "temporary media URL in public metadata");

    let handoff = tiktok_handoff(json!(sensitive), "handoff");
    let cap = ok(root, &["-", "--capabilities"], Some(&handoff.to_string()));
    assert_eq!(cap["platform"], "tiktok");
    assert_eq!(cap["duration"], 3);
    assert_eq!(cap["available"]["video"], true);
    assert_eq!(cap["available"]["audio"], true);
    assert_eq!(cap["items"][0]["variants"], json!([{"kind": "combined"}]));
    assert!(
        cap["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("User-supplied pipeline input")))
    );
    assert_no_secret(&cap);

    let unavailable = tiktok_handoff(Value::Null, "handoff");
    let cap = ok(
        root,
        &["-", "--capabilities"],
        Some(&unavailable.to_string()),
    );
    assert_eq!(cap["available"]["video"], false);
    assert_eq!(cap["available"]["audio"], false);
    assert_eq!(cap["items"][0]["variants"], json!([]));

    let db = root.join("handoff.sqlite");
    let archived = ok(
        root,
        &["-", "--index", path_str(&db)],
        Some(&handoff.to_string()),
    );
    assert_eq!(archived["origin"], "pipeline");
    assert_no_secret(&archived);
    assert!(
        !fs::read(&db)
            .expect("read sqlite")
            .windows(7)
            .any(|window| window == b"PRIVATE")
    );
    let fetched = ok(root, &["--get", TT_URL, "--index", path_str(&db)], None);
    assert_no_secret(&fetched);

    let mut wrong_id = handoff.clone();
    wrong_id["post"]["post_id"] = json!("3");
    assert_eq!(
        err(root, &["-", "--capabilities"], Some(&wrong_id.to_string())),
        "invalid handoff identity"
    );
    let mut wrong_author = handoff.clone();
    wrong_author["post"]["author"] = json!("@other");
    assert_eq!(
        err(
            root,
            &["-", "--capabilities"],
            Some(&wrong_author.to_string())
        ),
        "invalid TikTok handoff"
    );

    for bad in [
        "http://v1.tiktokcdn.com/video/a",
        "https://127.0.0.1/video/a",
        "https://v1.tiktokcdn.com.evil/video/a",
        "https://user@v1.tiktokcdn.com/video/a",
    ] {
        let bad_handoff = tiktok_handoff(json!(bad), "handoff");
        let out = run_cli(
            root,
            &["-", "--capabilities"],
            Some(&bad_handoff.to_string()),
        );
        assert_ne!(out.code, Some(0), "accepted {bad}");
        assert!(!out.stdout.contains("PRIVATE"));
        assert!(!out.stderr.contains("PRIVATE"));
    }

    let valid_youtube = youtube_handoff(CLIP, "Travel");
    let cap = ok(
        root,
        &["-", "--capabilities"],
        Some(&valid_youtube.to_string()),
    );
    assert_eq!(cap["platform"], "youtube");
    assert_eq!(cap["available"]["video"], true);
    assert_no_secret(&cap);
    for bad in [
        "https://127.0.0.1/x",
        "https://rr1.googlevideo.com.fake/videoplayback?token=x",
        IGVIDEO,
        "https://i.ytimg.com/vi/other/image.jpg",
    ] {
        let bad_handoff = youtube_handoff(bad, "Travel");
        let out = run_cli(
            root,
            &["-", "--capabilities"],
            Some(&bad_handoff.to_string()),
        );
        assert_ne!(out.code, Some(0), "accepted variant {bad}");
        assert!(!out.stdout.contains("PRIVATE"));
        assert!(!out.stderr.contains("PRIVATE"));
    }

    let link = format!("{sensitive}&extra=1");
    let encodings = [
        link.replace('&', "&amp;"),
        percent_encode(&link),
        percent_encode(&percent_encode(&link)),
        link.replace('.', "&#46;"),
        link.replace("v16-webapp-prime.tiktok.com", "V16-WEBAPP-PRIME.TIKTOK.COM"),
    ];
    for encoded in encodings {
        let mut embedded = youtube_handoff(CLIP, "Travel");
        embedded["post"]["comments"] = json!([{
            "id": "1",
            "parent_id": null,
            "text": format!("embedded {encoded}"),
            "author": "reader"
        }]);
        let out = run_cli(root, &["-", "--capabilities"], Some(&embedded.to_string()));
        assert_ne!(out.code, Some(0), "encoded link accepted: {encoded}");
        assert!(!out.stdout.contains("PRIVATE"), "{}", out.stdout);
        assert!(!out.stderr.contains("PRIVATE"), "{}", out.stderr);
        let value: Value = serde_json::from_str(out.stdout.trim()).expect("error json");
        assert_eq!(value["error"], "temporary media URL in public metadata");
    }

    let mut over_encoded = link.clone();
    for _ in 0..6 {
        over_encoded = percent_encode(&over_encoded);
    }
    let mut embedded = youtube_handoff(CLIP, "Travel");
    embedded["post"]["description"] = json!(format!("embedded {over_encoded}"));
    let out = run_cli(root, &["-", "--capabilities"], Some(&embedded.to_string()));
    assert_ne!(out.code, Some(0));
    assert!(!out.stdout.contains("PRIVATE"), "{}", out.stdout);
    assert!(!out.stderr.contains("PRIVATE"), "{}", out.stderr);
    let value: Value = serde_json::from_str(out.stdout.trim()).expect("error json");
    assert_eq!(value["error"], "excessively encoded metadata");
}
