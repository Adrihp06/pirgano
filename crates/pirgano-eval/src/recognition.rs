//! Offline scoring of completed local recognition runs. Keep transcripts, OCR
//! text, filenames and per-record identifiers out of the report.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use unicode_normalization::UnicodeNormalization;

#[derive(clap::Args)]
pub struct Args {
    /// JSON array of labelled samples with id, lang, transcript and/or ocr.
    #[arg(long)]
    references: PathBuf,
    /// Directory containing one extract result named ID.json per sample.
    #[arg(long)]
    outputs: PathBuf,
    /// Optional second directory of results for the same references.
    #[arg(long)]
    baseline: Option<PathBuf>,
}

// Use the same normalization as the six-language FLEURS measurements.
// Word boundaries for WER, alphanumeric Unicode scalars for CER.
fn units(text: &str, chars: bool) -> Vec<String> {
    let text = text
        .nfkc()
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .replace('ß', "ss")
        .replace('ς', "σ");
    if chars {
        text.chars()
            .filter(|c| c.is_alphanumeric())
            .map(|c| c.to_string())
            .collect()
    } else {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

fn distance(reference: &[String], actual: &[String]) -> Result<usize> {
    // Bound the cost of the quadratic step on damaged outputs.
    ensure!(
        reference.len().saturating_mul(actual.len()) <= 16_000_000,
        "sample too long to align"
    );
    let mut row: Vec<_> = (0..=actual.len()).collect();
    for (i, a) in reference.iter().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, b) in actual.iter().enumerate() {
            let old = row[j + 1];
            row[j + 1] = (previous + usize::from(a != b)).min(1 + old.min(row[j]));
            previous = old;
        }
    }
    Ok(row[actual.len()])
}

#[derive(Default)]
struct Counts {
    edits: usize,
    exact: usize,
    nonempty: usize,
    insertions_on_empty: usize,
    raw_nonempty: usize,
}
impl Counts {
    fn add(&mut self, reference: &[String], hypothesis: &Hypothesis) -> Result<usize> {
        self.raw_nonempty += usize::from(hypothesis.emitted);
        // Punctuation alone vanishes after normalization. A detector that emitted
        // "_" on an empty scene still produced a false positive.
        self.insertions_on_empty += usize::from(reference.is_empty() && hypothesis.emitted);
        let hypothesis = &hypothesis.tokens;
        let edits = distance(reference, hypothesis)?;
        self.edits += edits;
        self.exact += usize::from(edits == 0);
        self.nonempty += usize::from(!hypothesis.is_empty());
        Ok(edits)
    }
    fn report(&self, n: usize) -> V {
        json!({"edits":self.edits, "exact":self.exact, "nonempty":self.nonempty,
            "raw_nonempty":self.raw_nonempty, "false_positive_samples":self.insertions_on_empty,
            "error_rate": (n > 0).then(|| self.edits as f64 / n as f64)})
    }
}
#[derive(Default)]
struct Group {
    samples: usize,
    negative: usize,
    reference_units: usize,
    candidate: Counts,
    baseline: Counts,
    improved: usize,
    regressed: usize,
    same_text: usize,
    same_segments: usize,
    introduced_noise: usize,
    removed_noise: usize,
    speech_runs: BTreeMap<String, usize>,
}
impl Group {
    fn add(
        &mut self,
        reference: &[String],
        candidate: &Hypothesis,
        baseline: Option<&Hypothesis>,
    ) -> Result<()> {
        self.samples += 1;
        self.negative += usize::from(reference.is_empty());
        self.reference_units += reference.len();
        let edits = self.candidate.add(reference, candidate)?;
        if let Some(old) = baseline {
            let previous = self.baseline.add(reference, old)?;
            self.improved += usize::from(edits < previous);
            self.regressed += usize::from(edits > previous);
            self.same_text += usize::from(candidate.tokens == old.tokens);
            if reference.is_empty() {
                self.introduced_noise += usize::from(candidate.emitted && !old.emitted);
                self.removed_noise += usize::from(!candidate.emitted && old.emitted);
            }
        }
        Ok(())
    }
    fn report(&self, chars: bool, paired: bool) -> V {
        let mut v = json!({"samples":self.samples, "negative_samples":self.negative,
            "metric":if chars {"CER"} else {"WER"}, "reference_units":self.reference_units,
            "candidate":self.candidate.report(self.reference_units)});
        if !self.speech_runs.is_empty() {
            v["speech_runs"] = json!(self.speech_runs);
        }
        if paired {
            v["baseline"] = self.baseline.report(self.reference_units);
            v["negative_changes"] =
                json!({"introduced_text":self.introduced_noise,"removed_text":self.removed_noise});
            v["paired"] = json!({"improved":self.improved,"regressed":self.regressed,
                "same_normalized_text":self.same_text,"same_segments":self.same_segments,
                "same_edits":self.samples-self.improved-self.regressed});
        }
        v
    }
}

fn bounded_file(path: &Path) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= 16 * 1024 * 1024,
        "expected a regular file up to 16 MiB"
    );
    Ok(fs::read(path)?)
}
fn document(dir: &Path, id: &str) -> Result<V> {
    let bytes = bounded_file(&dir.join(format!("{id}.json")))?;
    let v: V = serde_json::from_slice(&bytes)?;
    ensure!(
        v["schema"] == 1 && v.get("error").is_none(),
        "expected a successful v1 extraction"
    );
    ensure!(
        (v["media_mode"].is_null() || matches!(v["media_mode"].as_str(), Some("stdin" | "file")))
            && v["capture_verified"] != false
            && v["thumbnail"].is_null(),
        "expected a local file or byte stream"
    );
    ensure!(
        v["media_source"].as_str().is_some_and(|s| !s.is_empty()),
        "missing media source"
    );
    corpus::evidence(&v)?;
    Ok(v)
}

struct Hypothesis {
    tokens: Vec<String>,
    emitted: bool,
}

fn speech_settings(doc: &V, lang: &str) -> Result<String> {
    let source = &doc["transcript_source"];
    let engine = source["engine"].as_str().context("missing speech engine")?;
    let requested = source["requested_language"]
        .as_str()
        .context("missing requested language")?;
    ensure!(
        matches!(engine, "tinyasr" | "whisper.cpp"),
        "unsupported speech engine"
    );
    ensure!(
        requested == "auto" || requested == lang,
        "speech language disagrees with label"
    );
    Ok(format!("{engine}/{requested}"))
}

fn use_cer(lang: &str) -> bool {
    matches!(
        lang,
        "ja" | "jpn"
            | "zh"
            | "zho"
            | "chi"
            | "cmn"
            | "yue"
            | "th"
            | "tha"
            | "lo"
            | "lao"
            | "km"
            | "khm"
            | "my"
            | "mya"
            | "bur"
    )
}

fn hypothesis(doc: &V, key: &str, chars: bool) -> Result<Hypothesis> {
    let rows = doc[key].as_array().context("missing recognition output")?;
    // A skipped or failed branch can look like an accurate negative control.
    // Older single-operation extractions do not carry a branches map.
    if let Some(branches) = doc.get("branches") {
        ensure!(
            branches[key] == if rows.is_empty() { "empty" } else { "ok" },
            "branch failed, was not run or has inconsistent status"
        );
    }
    if rows.is_empty() {
        ensure!(
            doc["branches"].is_object(),
            "cannot verify an empty legacy branch"
        );
        if key == "ocr" {
            // The sampler only keeps frames with enough detail to reach OCR.
            ensure!(
                doc["frames"]
                    .as_array()
                    .is_some_and(|frames| frames.iter().any(|frame| frame["score"]
                        .as_f64()
                        .is_some_and(|s| s > 0.)
                        && frame["sha256"].as_str().is_some_and(
                            |s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
                        ))),
                "no suitable frame for an OCR negative control"
            );
        } else {
            ensure!(
                doc["transcript_source"].is_object(),
                "no speech recognition run"
            );
        }
        let missing = if key == "ocr" {
            ["No video stream.", "No video track."]
        } else {
            ["No audio stream.", "No audio track."]
        };
        ensure!(
            !doc["warnings"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(V::as_str)
                .any(|w| missing.contains(&w)),
            "media has no requested track"
        );
    }
    let mut text = String::new();
    for row in rows {
        let s = row["text"].as_str().context("missing recognized text")?;
        ensure!(!s.trim().is_empty(), "empty recognition row");
        text.push_str(s);
        text.push(' ');
    }
    Ok(Hypothesis {
        tokens: units(&text, chars),
        emitted: !rows.is_empty(),
    })
}

fn reference(v: &V, field: &str) -> Result<String> {
    if field == "transcript" {
        return Ok(v.as_str().context("expected transcript string")?.to_owned());
    }
    let lines = v.as_array().context("expected OCR lines")?;
    let lines = lines
        .iter()
        .map(|line| line.as_str().context("expected OCR line"))
        .collect::<Result<Vec<_>>>()?;
    Ok(lines.join(" "))
}

pub fn run(args: Args) -> Result<V> {
    let labels = bounded_file(&args.references)?;
    let records: V = serde_json::from_slice(&labels)?;
    let records = records.as_array().context("expected reference array")?;
    ensure!(!records.is_empty(), "empty recognition corpus");
    let mut ids = BTreeSet::new();
    let mut groups = BTreeMap::<(&str, &str, bool), Group>::new();
    for (index, record) in records.iter().enumerate() {
        let id = record["id"].as_str().context("missing sample id")?;
        ensure!(
            (1..=128).contains(&id.len())
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                && ids.insert(id.to_ascii_lowercase()),
            "invalid or duplicate sample id"
        );
        let lang = record["lang"].as_str().context("missing sample language")?;
        ensure!(
            (2..=3).contains(&lang.len()) && lang.bytes().all(|b| b.is_ascii_lowercase()),
            "expected two or three lowercase language letters"
        );
        ensure!(
            record.get("ocr").is_some() || record.get("transcript").is_some(),
            "unlabelled sample"
        );
        let candidate = document(&args.outputs, id)
            .with_context(|| format!("candidate record {}", index + 1))?;
        let baseline = args
            .baseline
            .as_deref()
            .map(|dir| document(dir, id))
            .transpose()
            .with_context(|| format!("baseline record {}", index + 1))?;
        if let Some(base) = &baseline {
            ensure!(
                base["media_item"] == candidate["media_item"],
                "media item changed at record {}",
                index + 1
            );
        }
        for key in ["transcript", "ocr"] {
            let Some(label) = record.get(key) else {
                continue;
            };
            let chars = key == "ocr" || use_cer(lang);
            let expected = reference(label, key)?;
            let units = units(&expected, chars);
            ensure!(
                expected.trim().is_empty() || !units.is_empty(),
                "reference contains no comparable units"
            );
            let actual = hypothesis(&candidate, key, chars)
                .with_context(|| format!("candidate record {} {key}", index + 1))?;
            let old = baseline
                .as_ref()
                .map(|d| hypothesis(d, key, chars))
                .transpose()
                .with_context(|| format!("baseline record {} {key}", index + 1))?;
            let group = groups.entry((lang, key, chars)).or_default();
            if key == "transcript" {
                let setting = speech_settings(&candidate, lang)
                    .with_context(|| format!("candidate record {}", index + 1))?;
                if let Some(base) = &baseline {
                    ensure!(
                        setting
                            == speech_settings(base, lang)
                                .with_context(|| format!("baseline record {}", index + 1))?,
                        "speech engine or requested language changed at record {}",
                        index + 1
                    );
                }
                *group.speech_runs.entry(setting).or_default() += 1;
            }
            group.add(&units, &actual, old.as_ref())?;
            if let Some(base) = &baseline {
                group.same_segments += usize::from(base[key] == candidate[key]);
            }
        }
    }
    let mut by_language = json!({});
    for ((lang, key, chars), group) in groups {
        by_language[lang][key] = group.report(chars, args.baseline.is_some());
    }
    Ok(
        json!({"version":2,"samples":ids.len(),"references_sha256":hash(labels),"by_language":by_language}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalization_and_bounded_alignment() {
        assert_eq!(
            units("Straße, ÁRBOL", false),
            units("STRASSE a\u{301}rbol!", false)
        );
        assert_eq!(units("駅 Ａ ３。", true), ["駅", "a", "3"]);
        assert_eq!(
            distance(
                &units("uno dos tres", false),
                &units("dos tres cuatro", false)
            )
            .unwrap(),
            2
        );
        assert!(distance(&vec![String::new(); 4001], &vec![String::new(); 4001]).is_err());
    }
    fn doc(text: &str) -> V {
        let mut v = json!({"schema":1,"media_source":"urn:sample",
            "transcript_source":{"engine":"tinyasr","requested_language":"auto"},
            "transcript":[],"ocr":[],"evidence":[]});
        if text.is_empty() {
            v["branches"] = json!({"transcript":"empty"});
        } else {
            v["transcript"] = json!([{"text":text,"start_ms":1,"end_ms":4}]);
            v["evidence"] = json!([{"pointer":"/transcript/0/text","start":0,"end":text.chars().count(),"sha256":hash(text),"start_ms":1,"end_ms":4,"source":"urn:sample","engine":"tinyasr","method":"local_asr"}]);
        }
        v
    }

    fn args(root: &Path) -> Args {
        Args {
            references: root.join("labels.json"),
            outputs: root.join("new"),
            baseline: Some(root.join("old")),
        }
    }

    #[test]
    fn paired_edits_are_pooled_without_disclosing_text_or_ids() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = tmp.path();
        for dir in ["old", "new"] {
            fs::create_dir(p.join(dir))?;
        }
        let labels = json!([{"id":"private-id","lang":"es","transcript":"private matter aquí"},{"id":"quiet","lang":"es","transcript":""}]);
        write(&p.join("labels.json"), &labels)?;
        write(&p.join("old/private-id.json"), &doc("private"))?;
        write(&p.join("new/private-id.json"), &doc("Private matter aquí."))?;
        write(&p.join("old/quiet.json"), &doc(""))?;
        assert!(run(args(p)).is_err());
        write(&p.join("new/quiet.json"), &doc("hallucination"))?;
        let report = run(args(p))?;
        assert!(!report.to_string().contains("private"));
        let group = &report["by_language"]["es"]["transcript"];
        assert_eq!(group["reference_units"], 3);
        assert_eq!(group["candidate"]["false_positive_samples"], 1);
        assert_eq!(group["candidate"]["error_rate"], 1. / 3.);
        assert_eq!(group["baseline"]["edits"], 2);
        assert_eq!(
            group["paired"],
            json!({"improved":1,"regressed":1,"same_edits":0,
                   "same_normalized_text":0,"same_segments":0})
        );
        Ok(())
    }

    #[test]
    fn a_timing_change_preserves_text_but_invalidates_exact_parity() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = tmp.path();
        for dir in ["old", "new"] {
            fs::create_dir(p.join(dir))?;
        }
        write(
            &p.join("labels.json"),
            &json!([{"id":"a","lang":"ja","transcript":"東京"}]),
        )?;
        let mut d = doc("東京");
        write(&p.join("old/a.json"), &d)?;
        d["transcript"][0]["end_ms"] = json!(30);
        d["evidence"][0]["end_ms"] = json!(30);
        write(&p.join("new/a.json"), &d)?;
        let result = run(args(p))?;
        let group = &result["by_language"]["ja"]["transcript"];
        assert_eq!(group["metric"], "CER");
        assert_eq!(group["reference_units"], 2);
        assert_eq!(group["paired"]["same_normalized_text"], 1);
        assert_eq!(group["paired"]["same_segments"], 0);
        Ok(())
    }

    #[test]
    fn ocr_supports_a_single_sighting_and_enforces_provenance() -> Result<()> {
        let mut v = doc("");
        v["ocr"] = json!([{"text":"東京","start_ms":5,"end_ms":5,"confidence":0.95}]);
        v["evidence"] = json!([{"pointer":"/ocr/0/text","start":0,"end":2,"sha256":hash("東京"),"start_ms":5,"end_ms":5,"confidence":0.95,"source":"urn:sample","method":"local_ocr"}]);
        corpus::evidence(&v)?;
        v["branches"]["ocr"] = json!("ok");
        assert_eq!(hypothesis(&v, "ocr", true)?.tokens, ["東", "京"]);
        for key in ["start_ms", "confidence", "source", "method"] {
            let mut bad = v.clone();
            bad["evidence"][0][key] = V::Null;
            assert!(corpus::evidence(&bad).is_err());
        }
        let mut bad = doc("text");
        bad["evidence"][0]["engine"] = json!("other");
        assert!(corpus::evidence(&bad).is_err());
        Ok(())
    }
    #[test]
    fn speech_metadata_must_match_label_and_other_build() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = tmp.path();
        for dir in ["old", "new"] {
            fs::create_dir(p.join(dir))?;
        }
        write(
            &p.join("labels.json"),
            &json!([{"id":"sample","lang":"yue","transcript":"香港"}]),
        )?;
        let good = doc("香港");
        write(&p.join("old/sample.json"), &good)?;
        for (engine, requested) in [
            ("tinyasr", "en"),
            ("unknown", "auto"),
            ("tinyasr", "yue"),
            ("whisper.cpp", "auto"),
        ] {
            let mut other = good.clone();
            other["transcript_source"] = json!({"engine":engine,"requested_language":requested});
            other["evidence"][0]["engine"] = json!(engine);
            fs::write(p.join("new/sample.json"), serde_json::to_vec(&other)?)?;
            assert!(run(args(p)).is_err());
        }
        for mode in ["browser", "thumbnail"] {
            let mut other = good.clone();
            other["media_mode"] = json!(mode);
            fs::write(p.join("new/sample.json"), serde_json::to_vec(&other)?)?;
            assert!(run(args(p)).is_err());
        }
        fs::write(p.join("new/sample.json"), serde_json::to_vec(&good)?)?;
        let result = run(args(p))?;
        let group = &result["by_language"]["yue"]["transcript"];
        assert_eq!(group["speech_runs"]["tinyasr/auto"], 1);
        assert_eq!(group["metric"], "CER");
        assert!(use_cer("th") && use_cer("lo") && use_cer("km") && use_cer("my"));
        assert!(!use_cer("fil"));
        Ok(())
    }
    #[test]
    fn negative_controls_count_unscored_noise() -> Result<()> {
        let noise = Hypothesis {
            tokens: units("_", true),
            emitted: true,
        };
        let empty = Hypothesis {
            tokens: vec![],
            emitted: false,
        };
        let mut group = Group::default();
        group.add(&[], &noise, Some(&empty))?;
        let result = group.report(true, true);
        assert_eq!(result["candidate"]["false_positive_samples"], 1);
        assert_eq!(result["candidate"]["raw_nonempty"], 1);
        assert_eq!(result["negative_changes"]["introduced_text"], 1);
        assert_eq!(result["candidate"]["error_rate"], V::Null);
        Ok(())
    }
    #[test]
    fn a_failed_or_skipped_branch_is_not_silence() {
        let mut v = doc("");
        for state in ["failed", "unavailable", "pending", "ok", "subtitles"] {
            v["branches"]["transcript"] = json!(state);
            assert!(hypothesis(&v, "transcript", false).is_err());
        }
        v["branches"]["transcript"] = json!("empty");
        assert!(
            hypothesis(&v, "transcript", false)
                .unwrap()
                .tokens
                .is_empty()
        );
        v["warnings"] = json!(["No audio stream."]);
        assert!(hypothesis(&v, "transcript", false).is_err());
        v["warnings"] = json!([]);
        v["transcript_source"] = V::Null;
        assert!(hypothesis(&v, "transcript", false).is_err());
        v.as_object_mut().unwrap().remove("branches");
        assert!(hypothesis(&v, "ocr", true).is_err());
        v["branches"] = json!({"ocr":"empty"});
        assert!(hypothesis(&v, "ocr", true).is_err());
        v["frames"] = json!([{"sha256":hash("image"),"score":1}]);
        assert!(!hypothesis(&v, "ocr", true).unwrap().emitted);
        v["warnings"] = json!(["No video track."]);
        assert!(hypothesis(&v, "ocr", true).is_err());
        assert_eq!(Counts::default().report(0)["error_rate"], V::Null);
    }
}
