//! Bounded SRT, WebVTT, timed text XML, TikTok and YouTube JSON3.
use anyhow::{Context, Result, bail, ensure};
use quick_xml::{Reader, events::Event};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;
const MAX_MS: u64 = 604_800_000;
pub fn parse(input: &str) -> Result<Vec<Value>> {
    ensure!(input.len() <= 6 * 1024 * 1024, "subtitle track too large");
    let body = input.trim_start_matches(['\u{feff}', ' ', '\r', '\n', '\t']);
    let mut cues = Vec::new();
    let mut push = |start: u64, end: u64, text: &str| -> Result<()> {
        let text = text.trim();
        if !text.is_empty() {
            ensure!(
                start < end && end <= MAX_MS && cues.len() < 20_000,
                "invalid subtitle bounds"
            );
            cues.push(json!({"start_ms":start,"end_ms":end,"text":text}));
        }
        Ok(())
    };
    if body.starts_with('{') {
        let root: Value = serde_json::from_str(body)?;
        if let Some(rows) = root.get("utterances") {
            let rows = rows.as_array().context("invalid creator captions")?;
            ensure!(rows.len() <= 20_000, "too many captions");
            for row in rows {
                push(
                    row["start_time"].as_u64().context("invalid time")?,
                    row["end_time"].as_u64().context("invalid time")?,
                    row["text"].as_str().context("invalid text")?,
                )?;
            }
        } else {
            for row in root["events"].as_array().context("missing events")? {
                let Some(segs) = row["segs"].as_array().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let start = row["tStartMs"].as_u64().context("invalid start")?;
                let duration = row["dDurationMs"].as_u64().context("invalid duration")?;
                let text: String = segs.iter().filter_map(|s| s["utf8"].as_str()).collect();
                push(start, start.saturating_add(duration), &text)?;
            }
        }
    } else if body.starts_with('<') {
        ensure!(
            !body.contains("<!"),
            "XML declarations with entities or DTDs are not allowed"
        );
        let mut reader = Reader::from_str(body);
        let mut cue = None;
        let mut text = String::new();
        let mut depth = 0usize;
        loop {
            match reader.read_event()? {
                Event::Start(tag) => {
                    depth += 1;
                    ensure!(depth <= 96, "XML nesting too deep");
                    let millis = |name: &str, decimal: bool| -> Result<u64> {
                        let attr = tag.try_get_attribute(name)?.context("missing XML time")?;
                        let raw = std::str::from_utf8(&attr.value)?;
                        if decimal {
                            let ms = raw.parse::<f64>()? * 1000.;
                            ensure!(ms.is_finite() && ms >= 0., "invalid XML timestamp");
                            Ok(ms.round_ties_even() as u64)
                        } else {
                            Ok(raw.parse()?)
                        }
                    };
                    let times = match tag.name().as_ref() {
                        b"text" => Some((millis("start", true)?, millis("dur", true)?)),
                        b"p" if tag.try_get_attribute("t")?.is_some() => {
                            Some((millis("t", false)?, millis("d", false)?))
                        }
                        _ => None,
                    };
                    if let Some((start, duration)) = times {
                        ensure!(cue.is_none(), "overlapping XML elements");
                        cue = Some((depth, start, start.saturating_add(duration)));
                        text.clear();
                    }
                }
                Event::Text(t) if cue.is_some() => text.push_str(&t.unescape()?),
                Event::End(_) => {
                    if let Some((d, a, b)) = cue
                        && d == depth
                    {
                        push(a, b, &html_escape::decode_html_entities(&text))?;
                        cue = None;
                    }
                    depth = depth.checked_sub(1).context("invalid XML")?;
                }
                Event::Eof => {
                    ensure!(depth == 0, "truncated XML");
                    break;
                }
                _ => {}
            }
        }
    } else {
        static SEPARATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n[ \t]*\n+").unwrap());
        static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>\n]{1,256}>").unwrap());
        let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
        for block in SEPARATOR.split(&normalized) {
            if ["NOTE", "STYLE", "REGION", "WEBVTT"]
                .iter()
                .any(|marker| block.starts_with(marker))
            {
                continue;
            }
            let mut lines = block.lines();
            for _ in 0..2 {
                let Some(line) = lines.next() else { break };
                let Some((start, end)) = line.split_once("-->") else {
                    continue;
                };
                let text = lines.collect::<Vec<_>>().join("\n");
                push(
                    timestamp(start.trim())?,
                    timestamp(end.split_whitespace().next().unwrap_or(""))?,
                    &html_escape::decode_html_entities(&TAG.replace_all(&text, "")),
                )?;
                break;
            }
        }
    }
    if cues.is_empty() {
        bail!("no readable subtitle cues")
    }
    Ok(cues)
}
fn timestamp(raw: &str) -> Result<u64> {
    static TS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:([0-9]{1,3}):)?([0-5][0-9]):([0-5][0-9])[.,]([0-9]{3})$").unwrap()
    });
    let c = TS.captures(raw).context("invalid cue timestamp")?;
    let n = |i: usize| {
        c.get(i)
            .and_then(|s| s.as_str().parse::<u64>().ok())
            .unwrap_or_default()
    };
    Ok(((n(1) * 60 + n(2)) * 60 + n(3)) * 1000 + n(4))
}
fn primary(tag: &str) -> &str {
    match tag.split('-').next().unwrap_or_default() {
        "spa" => "es",
        "eng" => "en",
        "jpn" => "ja",
        "fra" => "fr",
        "ita" => "it",
        "por" => "pt",
        "deu" => "de",
        "zho" => "zh",
        other => other,
    }
}
pub fn select<'a>(tracks: &'a [Value], language: Option<&str>) -> Option<&'a Value> {
    let norm = |s: &str| s.to_lowercase().replace('_', "-");
    let requested = norm(language.unwrap_or_default());
    tracks
        .iter()
        .filter_map(|track| {
            let lang = norm(track["language"].as_str().unwrap_or_default());
            if track["url"].as_str().unwrap_or_default().is_empty()
                || (!requested.is_empty() && primary(&requested) != primary(&lang))
            {
                return None;
            }
            let kind = norm(track["kind"].as_str().unwrap_or_default());
            Some((
                (
                    !requested.is_empty() && lang != requested,
                    matches!(kind.as_str(), "mt" | "translated"),
                    kind == "asr",
                ),
                track,
            ))
        })
        .min_by_key(|(k, _)| *k)
        .map(|(_, track)| track)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bad_cues() {
        for raw in [
            "<!DOCTYPE bad><p/>",
            "01:00.000 --> 00:00.000\nx",
            "<p t='0' d='1'>hi",
            "{\"events\":[{\"segs\":[{}]}]}",
            "<p t='0' d='1'>X</p><!ENTITY xx>",
        ] {
            assert!(parse(raw).is_err());
        }
    }
    #[test]
    fn language() {
        let tracks = [
            json!({"language":"spa-ES","kind":"MT","url":"u"}),
            json!({"language":"es-MX","kind":"ASR","url":"v"}),
        ];
        assert_eq!(select(&tracks, Some("es")).unwrap()["url"], "v");
        assert!(select(&tracks, Some("ja")).is_none());
    }
}
