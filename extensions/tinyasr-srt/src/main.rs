// SPDX-License-Identifier: GPL-3.0-or-later
//! Standalone WAV to SubRip converter. All models are local, uncompressed files.
use std::{
    env,
    error::Error,
    fs,
    io::{self, Write},
    ops::Range,
    path::{Path, PathBuf},
};
use tinyasr::{Files, Models, Transcription, Word};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const SR: usize = tinyasr::SAMPLE_RATE as usize;
const MAX_SAMPLES: usize = 900 * SR;

fn read_wav(path: &Path) -> Result<Vec<i16>> {
    let mut wav = hound::WavReader::open(path)?;
    let spec = wav.spec();
    if spec.channels != 1
        || spec.sample_rate != SR as u32
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
        || wav.duration() == 0
        || wav.duration() as usize > MAX_SAMPLES
    {
        return Err("expected 16 kHz mono PCM16, up to 15 minutes".into());
    }
    Ok(wav
        .samples::<i16>()
        .collect::<std::result::Result<_, _>>()?)
}

// Detect pauses on speech probability, not volume. A quiet voice may be
// several orders of magnitude softer than the preceding speaker.
fn speech_ranges(audio: &[i16], vad: &[u8]) -> Result<Vec<Range<usize>>> {
    const BLOCK: usize = 512; // 32 ms for Silero at 16 kHz
    let detector = tinyasr::Vad::from_onnx(vad)?;
    let mut state = tinyasr::VadState::new();
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (i, chunk) in audio.chunks(BLOCK).enumerate() {
        let mut frame = [0.0; BLOCK];
        for (x, sample) in frame.iter_mut().zip(chunk) {
            *x = f32::from(*sample) / 32768.0;
        }
        if detector.chunk(&mut state, &frame) < 0.3 {
            continue;
        }
        let start = i * BLOCK;
        let end = start + chunk.len();
        if let Some(prev) = ranges.last_mut()
            && start - prev.end < SR * 3 / 2
        {
            prev.end = end;
        } else {
            ranges.push(start..end);
        }
    }
    merge_short_fragments(&mut ranges);
    // Keep the original context if the clip has just one region of speech.
    if ranges.len() == 1 && audio.len() <= 30 * SR {
        ranges[0] = 0..audio.len();
    } else {
        for r in &mut ranges {
            r.start = r.start.saturating_sub(SR / 4);
            r.end = (r.end + SR / 4).min(audio.len());
        }
    }
    Ok(ranges)
}

// Brief sounds on their own are poor input to language identification.
// Include them with nearby speech rather than guessing a new language.
fn merge_short_fragments(ranges: &mut Vec<Range<usize>>) {
    let mut i = 0;
    while i < ranges.len() {
        let span = &ranges[i];
        if span.len() < SR / 2 {
            let left = if i > 0 {
                span.start - ranges[i - 1].end
            } else {
                usize::MAX
            };
            let right = ranges
                .get(i + 1)
                .map_or(usize::MAX, |next| next.start - span.end);
            if left.min(right) <= 3 * SR {
                let idx = if left < right { i - 1 } else { i };
                ranges[idx].end = ranges.remove(idx + 1).end;
                i = idx;
                continue;
            }
        }
        i += 1;
    }
}

// Split continuous speech at quiet boundaries near tinylid's 30-second limit.
fn segments(audio: &[i16], ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    for mut r in ranges {
        while r.len() > 30 * SR {
            let frame = SR / 50;
            let from = r.start + 24 * SR;
            let quiet = audio[from..r.start + 30 * SR]
                .chunks_exact(frame)
                .enumerate()
                .min_by_key(|(_, block)| block.iter().map(|&x| i64::from(x).pow(2)).sum::<i64>())
                .unwrap()
                .0;
            // Leave enough speech for the next language ID pass.
            let cut = (from + quiet * frame + frame / 2).min(r.end - 3 * SR);
            spans.push(r.start..cut);
            r.start = cut;
        }
        spans.push(r);
    }
    spans
}

fn samples(audio: &[i16]) -> Vec<f32> {
    audio.iter().map(|&x| f32::from(x) / 32768.0).collect()
}

fn local(path: &Path, max_mib: u64) -> Result<Vec<u8>> {
    let meta = path
        .metadata()
        .map_err(|_| format!("missing {}", path.display()))?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > max_mib * 1024 * 1024 {
        return Err("invalid model file".into());
    }
    Ok(fs::read(path)?)
}

// Use only installed groups. Check the actual model's language list after loading.
fn group(dir: &Path, lang: &str) -> Result<PathBuf> {
    let primary = lang.split(['-', '_']).next().unwrap_or_default();
    if primary.is_empty() || !primary.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Err("invalid language".into());
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "tzf")
            && path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|stem| {
                    stem.split('-')
                        .any(|code| code.eq_ignore_ascii_case(primary))
                })
        {
            files.push(path);
        }
    }
    files.sort();
    files
        .into_iter()
        .next()
        .ok_or_else(|| format!("no local recognition group for {lang}").into())
}

fn stamp(ms: usize) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

fn cue(out: &mut String, number: usize, span: &Range<usize>, words: &[Word]) {
    use std::fmt::Write;
    let (Some(first), Some(last)) = (words.first(), words.last()) else {
        return;
    };
    let offset = span.start * 1000 / SR;
    let limit = span.end * 1000 / SR;
    let start = offset + (first.start * 1000.0).round() as usize;
    let end = (offset + (last.end * 1000.0).round() as usize).min(limit);
    if end <= start {
        return;
    }
    let mut text = String::new();
    for w in words {
        if !text.is_empty() && !w.join {
            text.push(' ');
        }
        text.push_str(&w.text);
    }
    let text = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    if !text.is_empty() {
        writeln!(
            out,
            "{number}\n{} --> {}\n{text}\n",
            stamp(start),
            stamp(end)
        )
        .unwrap();
    }
}

fn transcribe(dir: &Path, audio: &[i16], language: &str) -> Result<String> {
    if audio.iter().all(|&x| x == 0) {
        return Ok(String::new());
    }
    let vad = local(&dir.join("silero_vad.onnx"), 8)?;
    let spans = segments(audio, speech_ranges(audio, &vad)?);
    if spans.is_empty() {
        return Ok(String::new());
    }
    // Finish language ID before loading the much larger recognizer.
    let languages = if language == "auto" {
        let lid = tinylid::Model::from_bytes(&local(&dir.join("tinylid.bin"), 8)?)?;
        let mut codes: Vec<String> = Vec::new();
        for (i, s) in spans.iter().enumerate() {
            let probs = lid.predict(&samples(&audio[s.clone()]), tinylid::Mode::Fast);
            let (lang, confidence) = lid.top(&probs, 1)[0];
            // Only reuse an earlier code across an artificial cut in continuous speech.
            if i > 0 && spans[i - 1].end == s.start && confidence < 0.5 {
                codes.push(codes[i - 1].clone());
            } else {
                codes.push(lang.to_owned());
            }
        }
        codes
    } else {
        vec![language.to_owned(); spans.len()]
    };
    let mut loaded: Option<(PathBuf, Models)> = None;
    let mut out = String::new();
    let mut number = 0;
    for (span, lang) in spans.into_iter().zip(languages) {
        let path = group(dir, &lang)?;
        if loaded.as_ref().is_none_or(|(p, _)| p != &path) {
            drop(loaded.take());
            let mut model = Models::load(Files {
                asr: &local(&path, 64)?,
                vad: &vad,
            })?;
            model.set_threads(2);
            loaded = Some((path, model));
        }
        let model = &loaded.as_ref().unwrap().1;
        let codes = model.langs();
        let code = codes
            .iter()
            .find(|c| c.eq_ignore_ascii_case(&lang))
            .or_else(|| {
                codes
                    .iter()
                    .find(|c| c.split(['-', '_']).next() == lang.split(['-', '_']).next())
            })
            .ok_or("language not supported by this model")?;
        for words in Transcription::new(
            model,
            &samples(&audio[span.clone()]),
            &[*code],
            tinyasr::DEFAULT_BEAM,
        ) {
            number += 1;
            cue(&mut out, number, &span, &words);
            if number > 20_000 || out.len() > 6 * 1024 * 1024 {
                return Err("transcript exceeds size limit".into());
            }
        }
    }
    Ok(out)
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if !(2..=3).contains(&args.len()) {
        return Err("usage: tinyasr-srt MODEL_DIR INPUT.wav [LANG|auto]".into());
    }
    let language = args
        .get(2)
        .map(|s| s.to_str().ok_or("invalid language"))
        .transpose()?
        .unwrap_or("auto");
    let audio = read_wav(Path::new(&args[1]))?;
    let srt = transcribe(Path::new(&args[0]), &audio, language)?;
    io::stdout().write_all(srt.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_needs_no_models() {
        let silence = vec![0; SR * 2];
        assert_eq!(
            transcribe(Path::new("absent"), &silence, "auto").unwrap(),
            ""
        );
    }

    #[test]
    fn brief_sound_joins_the_nearest_speech_only() {
        let mut r = vec![
            0..SR,
            3 * SR..3 * SR + 40,
            5 * SR..7 * SR,
            12 * SR..12 * SR + 50,
        ];
        merge_short_fragments(&mut r);
        assert_eq!(r, vec![0..SR, 3 * SR..7 * SR, 12 * SR..12 * SR + 50]);
    }

    #[test]
    fn separated_ranges_keep_their_offsets() {
        let a = vec![42; SR * 4];
        let parts = segments(&a, vec![0..SR, 3 * SR..4 * SR]);
        assert_eq!(parts, vec![0..SR, 3 * SR..4 * SR]);
    }

    #[test]
    fn continuous_input_has_no_lost_or_duplicated_samples() {
        let a = vec![i16::MIN; 67 * SR];
        let parts = segments(&a, std::iter::once(0..a.len()).collect());
        assert!(
            parts
                .iter()
                .all(|r| r.len() <= 30 * SR && r.len() >= 3 * SR)
        );
        assert_eq!(parts.iter().map(Range::len).sum::<usize>(), a.len());
        assert!(parts.windows(2).all(|p| p[0].end == p[1].start));
    }

    #[test]
    fn srt_uses_absolute_time_and_preserves_joined_text() {
        let mut result = String::new();
        cue(
            &mut result,
            1,
            &(63 * SR..65 * SR),
            &[
                Word {
                    text: "東京".into(),
                    start: 0.25,
                    end: 0.5,
                    join: false,
                },
                Word {
                    text: "駅".into(),
                    start: 0.5,
                    end: 0.9,
                    join: true,
                },
                Word {
                    text: "<X> & Y".into(),
                    start: 1.,
                    end: 2.5,
                    join: false,
                },
            ],
        );
        assert_eq!(
            result,
            "1\n00:01:03,250 --> 00:01:05,000\n東京駅 &lt;X&gt; &amp; Y\n\n"
        );
    }
}
