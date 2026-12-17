//! Offline checks of isolated glyphs and text-free scenes with real models.
//! Each pair receives the very same PNG. No recognized text leaves this process.
use super::*;
use std::collections::BTreeMap;

const LABELS: &str = include_str!("../fixtures/ocr-controls.json");

#[derive(clap::Args)]
pub struct Args {
    /// Local pirgano-ocr executable.
    #[arg(long)]
    worker: PathBuf,
    /// Optional previous executable using the same model directories.
    #[arg(long)]
    baseline: Option<PathBuf>,
    /// Font file for Latin letters, prices and punctuation.
    #[arg(long)]
    font: PathBuf,
    /// Font file for Japanese labels.
    #[arg(long)]
    japanese_font: PathBuf,
    /// Use smaller type, low contrast and different scenes.
    #[arg(long)]
    challenge: bool,
}

struct Image {
    expected: String,
    source: String,
    filter: Option<String>,
    group: &'static str,
}

fn cases(challenge: bool) -> Result<Vec<Image>> {
    let labels: V = serde_json::from_str(LABELS)?;
    let suite = &labels[if challenge { "challenge" } else { "regular" }];
    let entries = |field: &str| suite[field].as_array().context("missing controls");
    let mut cases = Vec::new();
    let mut index = 0;
    for field in ["latin", "japanese", "phrases"] {
        let font = if field == "japanese" {
            "ja.ttf"
        } else {
            "latin.ttf"
        };
        for word in entries(field)? {
            let label = word.as_str().context("bad label")?;
            ensure!(!label.trim().is_empty(), "empty label");
            index += 1;
            for second in [false, true] {
                let (group, background, colour, size, turn) = match (challenge, second) {
                    (false, false) => ("upright", "white", "black", 72, ""),
                    (false, true) => ("sideways", "white", "black", 72, ",transpose=cclock"),
                    (true, false) => ("small", "0xE2E2E2", "0x161624", 26, ""),
                    (true, true) => (
                        "low_contrast",
                        "0x69696B",
                        "0x959591",
                        46,
                        if index % 2 == 0 {
                            ",transpose=clock"
                        } else {
                            ""
                        },
                    ),
                };
                let dims = if challenge { "560x160" } else { "720x188" };
                cases.push(Image {
                    expected:label.to_owned(),
                    source:format!("color=c={background}:size={dims}:rate=1:duration=1"),
                    filter:Some(format!("drawtext=fontfile={font}:textfile=label.txt:expansion=none:fontsize={size}:x=(w-text_w)/2:y=(h-text_h)/2:fontcolor={colour}{turn}")),
                    group,
                });
            }
        }
    }
    let (dims, base, direction) = if challenge {
        ("624x352", "0x758AB6", "clock")
    } else {
        ("800x450", "0x30475E", "cclock")
    };
    // Only the compiled-in fixture can supply filters. User paths and labels
    // are copied into files and never interpolated into an FFmpeg expression.
    for scene in entries("scenes")? {
        let scene = scene.as_str().context("bad control")?;
        let source = match scene {
            "smptebars" | "smptehdbars" => format!("{scene}=size={dims}:rate=1:duration=1"),
            "color=c=black" => format!("{scene}:s={dims}:r=1:d=1"),
            _ => format!("color=c={base}:s={dims}:r=1:d=1,{scene}"),
        };
        for turn in [String::new(), format!(",transpose={direction}")] {
            cases.push(Image {
                expected: String::new(),
                source: format!("{source}{turn}"),
                filter: None,
                group: "no_text",
            });
        }
    }
    Ok(cases)
}

fn render(ffmpeg: &Runner, case: &Image) -> Result<PathBuf> {
    let file = ffmpeg.home.path().join("card.png");
    let mut cmd = ffmpeg.command();
    cmd.args([
        "-nostdin",
        "-y",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        &case.source,
    ]);
    if let Some(filter) = &case.filter {
        fs::write(ffmpeg.home.path().join("label.txt"), &case.expected)?;
        cmd.args(["-filter_threads", "1", "-vf", filter]);
    }
    let out = ffmpeg.execute(
        cmd.args(["-frames:v", "1", "-threads", "1", "card.png"]),
        None,
    )?;
    ensure!(
        out.status.success() && file.is_file(),
        "FFmpeg could not render a control. Check fonts and drawtext support"
    );
    Ok(file)
}

fn recognize(worker: &Runner, input: &Path, env: &[(&str, PathBuf)]) -> Result<String> {
    let mut cmd = worker.command();
    for (key, value) in env {
        cmd.env(key, value);
    }
    let doc = worker.expect_json(cmd.arg(input), false, None)?;
    let mut text = String::new();
    for line in doc.as_array().context("expected OCR lines")? {
        let token = line["text"].as_str().context("missing OCR text")?;
        ensure!(!token.trim().is_empty(), "empty OCR line");
        text.push_str(token);
    }
    Ok(text)
}

#[derive(Default)]
struct Counts {
    total: usize,
    exact: usize,
    old_exact: usize,
    gained: usize,
    lost: usize,
    changed: usize,
}
impl Counts {
    fn add(&mut self, expected: &str, reading: &str, baseline: Option<&str>) {
        self.total += 1;
        self.exact += usize::from(reading == expected);
        if let Some(old) = baseline {
            self.old_exact += usize::from(old == expected);
            self.gained += usize::from(reading == expected && old != expected);
            self.lost += usize::from(reading != expected && old == expected);
            self.changed += usize::from(reading != old);
        }
    }
    fn report(&self, paired: bool, negative: bool) -> V {
        let mut v = json!({"samples":self.total,"exact":self.exact});
        if negative {
            v["false_positive_samples"] = json!(self.total - self.exact);
        }
        if paired {
            v["paired"] = json!({"baseline_exact":self.old_exact,"gained":self.gained,"lost":self.lost,"changed":self.changed});
            if negative {
                v["paired"]["baseline_false_positive_samples"] = json!(self.total - self.old_exact);
            }
        }
        v
    }
}

pub fn run(args: Args) -> Result<V> {
    let runner = |p: &Path| -> Result<_> {
        Ok(Runner {
            bin: p.canonicalize()?,
            home: tempfile::tempdir()?,
        })
    };
    let candidate = runner(&args.worker)?;
    let baseline = args.baseline.as_deref().map(runner).transpose()?;
    let ffmpeg = Runner {
        bin: "ffmpeg".into(),
        home: tempfile::tempdir()?,
    };
    let mut inputs = json!({"worker":digest(&candidate.bin)?,"fixture":hash(LABELS)});
    if let Some(base) = &baseline {
        inputs["baseline"] = json!(digest(&base.bin)?);
    }
    for (path, name) in [(&args.font, "latin.ttf"), (&args.japanese_font, "ja.ttf")] {
        inputs[name] = json!(digest(path)?);
        fs::copy(path, ffmpeg.home.path().join(name))?;
    }
    let mut environment = Vec::new();
    for key in ["PIRGANO_OCR_DET", "PIRGANO_OCR_REC", "ORT_DYLIB_PATH"] {
        let path = PathBuf::from(std::env::var_os(key).with_context(|| format!("set {key}"))?);
        ensure!(path.is_absolute(), "use absolute paths for local models");
        inputs[key] = if key == "ORT_DYLIB_PATH" {
            json!(digest(&path)?)
        } else {
            json!({"model":digest(&path.join("inference.onnx"))?,"config":digest(&path.join("inference.yml"))?})
        };
        environment.push((key, path));
    }
    let mut counts = BTreeMap::<&str, Counts>::new();
    let mut pngs = Vec::new();
    for (idx, case) in cases(args.challenge)?.into_iter().enumerate() {
        let path = render(&ffmpeg, &case).with_context(|| format!("image {}", idx + 1))?;
        let original = digest(&path)?;
        let read = |worker: &Runner| {
            recognize(worker, &path, &environment)
                .with_context(|| format!("worker at image {}", idx + 1))
        };
        let old = baseline.as_ref().map(read).transpose()?;
        ensure!(digest(&path)? == original, "control modified by baseline");
        let text = read(&candidate)?;
        ensure!(digest(&path)? == original, "control modified by candidate");
        pngs.push(original);
        counts
            .entry(case.group)
            .or_default()
            .add(&case.expected, &text, old.as_deref());
    }
    inputs["ordered_pngs"] = json!(hash(serde_json::to_vec(&pngs)?));
    let mut groups = json!({});
    for (k, v) in counts {
        groups[k] = v.report(baseline.is_some(), k == "no_text");
    }
    Ok(
        json!({"version":1,"challenge":args.challenge,"inputs_sha256":inputs,"samples":pngs.len(),"groups":groups}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_suites_include_unfiltered_negative_images() -> Result<()> {
        for (challenge, n, negative) in [(false, 120, 28), (true, 160, 40)] {
            let images = cases(challenge)?;
            assert_eq!(images.len(), n);
            assert_eq!(
                images.iter().filter(|x| x.expected.is_empty()).count(),
                negative
            );
            assert!(
                images
                    .iter()
                    .all(|i| i.expected.is_empty() == i.filter.is_none())
            );
        }
        Ok(())
    }
    #[test]
    fn punctuation_and_whitespace_affect_exact_readings() {
        let mut neg = Counts::default();
        neg.add("", "_", Some(""));
        neg.add("", "", Some("1"));
        let v = neg.report(true, true);
        assert_eq!(v["false_positive_samples"], 1);
        assert_eq!(v["paired"]["lost"], 1);
        assert_eq!(v["paired"]["gained"], 1);
        let mut pos = Counts::default();
        pos.add("A B", "AB", None);
        assert_eq!(pos.report(false, false), json!({"samples":1,"exact":0}));
    }
}
