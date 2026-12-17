//! Evaluate what saved excerpts actually support, independently of pattern matching.
//! Only the explicit --show-text form prints source material. No calls to providers.
use crate::{agents::read_capture, inspect};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub mod inline;
pub mod relevance;

const SCHEMA: &str = "pirgano.review.v1";

fn digest(v: &Value) -> String {
    format!("{:x}", Sha256::digest(v.to_string()))
}

// Select before looking at any scores. One locale per intent avoids counting
// several translations of the same question as independent observations.
fn select(queries: &BTreeMap<String, i64>, size: Option<usize>, seed: u64) -> Result<Vec<String>> {
    let mut groups = BTreeMap::<i64, Vec<&String>>::new();
    for (qid, intent) in queries {
        groups.entry(*intent).or_default().push(qid);
    }
    let size = size.unwrap_or(groups.len());
    ensure!(
        size > 0 && size <= groups.len(),
        "sample size must be within 1..={}",
        groups.len()
    );
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_cached_key(|(intent, _)| digest(&json!([seed, "intent", intent])));
    groups
        .into_iter()
        .take(size)
        .map(|(_, ids)| {
            ids.into_iter()
                .min_by_key(|qid| digest(&json!([seed, "language", qid])))
                .cloned()
                .context("missing query")
        })
        .collect()
}

#[derive(Default)]
struct Packet {
    // The ordering of these keys hides the input order. Two identical
    // question/excerpt pairs share a single judgement.
    cards: BTreeMap<String, Value>,
    links: BTreeMap<String, [Option<String>; 2]>,
    sources: Vec<Value>,
    // External packets retain multiple translations for each intent.
    locales: BTreeMap<String, (usize, String)>,
    selection: Option<MentionSelection>,
}

impl Packet {
    fn link(&mut self, qid: &str, side: usize, seed: u64, card: Value) {
        let key = digest(&json!([seed, "card", card]));
        self.cards.insert(key.clone(), card);
        self.links.entry(qid.to_owned()).or_default()[side] = Some(key);
    }

    fn add(&mut self, side: usize, seed: u64, case: &Value) -> Result<()> {
        let qid = case["qid"].as_str().context("missing query ID")?;
        self.links.entry(qid.to_owned()).or_default();
        if case["recorded_match"] != true || case["status"] != "candidate" {
            return Ok(());
        }
        let excerpt = &case["source"]["excerpt"];
        let query = case["query"].as_str().context("missing question")?;
        let text = excerpt["text"].as_str().context("missing excerpt")?;
        ensure!(
            !query.trim().is_empty() && !text.trim().is_empty(),
            "empty question or excerpt"
        );
        let card =
            json!({"query":query,"excerpt":text,"match_clipped":excerpt["match_clipped"]==true});
        self.link(qid, side, seed, card);
        Ok(())
    }

    fn emit(&self, seed: u64, show_text: bool, ratings: &[PathBuf]) -> Result<Value> {
        validate_review_options(show_text, ratings)?;
        let signature = digest(&json!([SCHEMA, seed, self.sources, self.links, self.cards]));
        let index: BTreeMap<_, _> = self
            .cards
            .keys()
            .enumerate()
            .map(|(i, k)| (k, i + 1))
            .collect();
        let mut out = json!({"schema":SCHEMA,"packet_sha256":signature,
            "intents":self.links.len(),"unique_excerpts":index.len()});
        if ratings.is_empty() {
            let cards: Vec<_> = self
                .cards
                .iter()
                .map(|(k, body)| {
                    let mut row = if show_text { body.clone() } else { json!({}) };
                    row["id"] = json!(index[k]);
                    row
                })
                .collect();
            out["items"] = json!(cards);
            return Ok(out);
        }

        let sheets: Vec<_> = ratings
            .iter()
            .map(|file| read_sheet(&fs::read(file)?, &signature, index.len()))
            .collect::<Result<_>>()?;
        let mut counts = Vec::new();
        for sheet in &sheets {
            let mut sides = [Totals::default(), Totals::default()];
            for pair in self.links.values() {
                for (i, key) in pair.iter().enumerate() {
                    match key.as_ref().map(|k| sheet[&index[k]]) {
                        Some(Rating::Full) => sides[i].full += 1,
                        Some(Rating::Partial) => sides[i].partial += 1,
                        Some(Rating::Unsupported) => sides[i].unsupported += 1,
                        Some(Rating::Unclear) => sides[i].unclear += 1,
                        None => sides[i].absent += 1,
                    }
                }
            }
            counts.push(sides.map(|s| s.report(self.selection)));
        }
        out["runs"] = json!(self.sources);
        out["by_reviewer_and_run"] = json!(counts);
        if let [a, b] = sheets.as_slice() {
            let disagreements: Vec<_> = a.keys().filter(|id| a[id] != b[id]).collect();
            out["agreement"] = json!({"equal":index.len()-disagreements.len(),
                "total":index.len(),"disagreements":disagreements});
            // Agreement counts unique cards. Here the denominator is all
            // selected queries, including ones with no reviewable excerpt.
            let mut transitions = [[0usize; 2]; 2];
            let mut support = MentionSupport::default();
            for (qid, pair) in &self.links {
                let [left, right] = pair.each_ref().map(|key| {
                    key.as_ref().is_some_and(|k| {
                        let id = index[k];
                        a[&id] == Rating::Full && b[&id] == Rating::Full
                    })
                });
                transitions[usize::from(left)][usize::from(right)] += 1;
                if let Some((intent, lang)) = self.locales.get(qid) {
                    support.observe(*intent, lang, left, right);
                }
            }
            if !self.locales.is_empty() {
                out["support_change"] = support.report(seed as i64);
            }
            let [[neither, second_only], [first_only, both]] = transitions;
            out["unanimous_full"] = json!({
                "by_run": [first_only + both, second_only + both],
                "both": both, "first_only":first_only, "second_only":second_only, "neither":neither
            });
        }
        out["query_items"] = json!(
            self.links
                .iter()
                .map(|(qid, pair)| (qid, pair.each_ref().map(|k| k.as_ref().map(|k| index[k]))))
                .collect::<BTreeMap<_, _>>()
        );
        Ok(out)
    }
}

/// Counts are per question in each language, including pairs with no
/// mention on either side. Resampling and net direction use the original
/// questions so that translations do not act as independent replications.
#[derive(Default)]
struct MentionSupport {
    by_intent: BTreeMap<usize, (i32, usize)>,
    by_language: BTreeMap<String, LanguageSupport>,
}

#[derive(Default, Serialize)]
struct LanguageSupport {
    by_run: [usize; 2],
    n: usize,
    first_only: usize,
    second_only: usize,
}

impl MentionSupport {
    fn observe(&mut self, intent: usize, lang: &str, first: bool, second: bool) {
        let group = self.by_intent.entry(intent).or_default();
        group.0 += i32::from(second) - i32::from(first);
        group.1 += 1;
        let locale = self.by_language.entry(lang.to_owned()).or_default();
        locale.n += 1;
        locale.by_run[0] += usize::from(first);
        locale.by_run[1] += usize::from(second);
        locale.first_only += usize::from(first && !second);
        locale.second_only += usize::from(!first && second);
    }

    fn report(self, seed: i64) -> Value {
        let groups: Vec<_> = self.by_intent.into_values().collect();
        let delta: i64 = groups.iter().map(|(d, _)| i64::from(*d)).sum();
        let pairs = groups.iter().map(|(_, n)| n).sum::<usize>();
        let gained = groups.iter().filter(|(d, _)| *d > 0).count();
        let lost = groups.iter().filter(|(d, _)| *d < 0).count();
        // One intent gives a single point, with no information on variability.
        let interval = if groups.len() > 1 {
            crate::scoring::paired_rate_interval(&groups, seed)
        } else {
            None
        };
        json!({
            "scope":"unanimous_full",
            "delta":delta as f64 / pairs as f64,
            "ci95_by_intent":interval,
            "by_intent":{"net_gain":gained,"net_loss":lost,"unchanged_count":groups.len()-gained-lost},
            "by_language":self.by_language
        })
    }
}

#[derive(Default)]
struct Totals {
    full: usize,
    partial: usize,
    unsupported: usize,
    unclear: usize,
    absent: usize,
}

impl Totals {
    fn report(self, selection: Option<MentionSelection>) -> Value {
        let missing = match selection {
            Some(MentionSelection::FirstThree) => "no_top3_mention",
            Some(MentionSelection::WithPages) => "no_matching_passage",
            None => "no_recorded_candidate",
        };
        json!({"full": self.full, "partial": self.partial, "unsupported": self.unsupported,
            "unclear":self.unclear,(missing):self.absent})
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Rating {
    Full,
    Partial,
    Unsupported,
    Unclear,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sheet {
    packet_sha256: String,
    ratings: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: usize,
    rating: Rating,
}

fn validate_review_options(show_text: bool, ratings: &[PathBuf]) -> Result<()> {
    ensure!(ratings.len() <= 2, "use at most two rating sheets");
    ensure!(
        !show_text || ratings.is_empty(),
        "ratings cannot be combined with text export"
    );
    if let [a, b] = ratings {
        ensure!(
            a.canonicalize()? != b.canonicalize()?,
            "use separate reviewer files"
        );
    }
    Ok(())
}

fn read_sheet(bytes: &[u8], signature: &str, count: usize) -> Result<BTreeMap<usize, Rating>> {
    let sheet: Sheet = serde_json::from_slice(bytes).context("invalid rating sheet")?;
    ensure!(sheet.packet_sha256 == signature, "wrong review packet");
    let mut values = BTreeMap::new();
    for entry in sheet.ratings {
        ensure!((1..=count).contains(&entry.id), "unknown item");
        ensure!(
            values.insert(entry.id, entry.rating).is_none(),
            "duplicate item"
        );
    }
    ensure!(values.len() == count, "incomplete rating sheet");
    Ok(values)
}

/// Only these fields can appear in the visible external-review packet.
/// A passage is the returned title and snippet from one search result.
#[derive(Clone, Serialize)]
pub struct MentionCard {
    pub query: String,
    pub title: String,
    pub snippet: String,
    pub matched_names: Vec<String>,
}

#[derive(Clone, Copy)]
pub enum MentionSelection {
    FirstThree,
    WithPages,
}

/// Include every selected language, keeping records without matches in the
/// denominator. Report query and intent counts separately for this design.
pub fn review_mentions(
    selection: MentionSelection,
    sources: [Value; 2],
    queries: BTreeMap<(usize, String), [Option<MentionCard>; 2]>,
    seed: u64,
    show: bool,
    ratings: &[PathBuf],
) -> Result<Value> {
    let mut packet = Packet {
        sources: sources.into(),
        selection: Some(selection),
        ..Default::default()
    };
    ensure!(!queries.is_empty(), "no questions to review");
    for ((intent, lang), pair) in queries {
        let qid = format!("{intent}-{lang}");
        packet.locales.insert(qid.clone(), (intent, lang));
        packet.links.entry(qid.clone()).or_default();
        for (side, card) in pair.into_iter().enumerate() {
            if let Some(card) = card {
                ensure!(!card.matched_names.is_empty(), "missing matched entity");
                packet.link(&qid, side, seed, serde_json::to_value(card)?);
            }
        }
    }
    let mut out = packet.emit(seed, show, ratings)?;
    let intents: BTreeSet<_> = packet.locales.values().map(|(i, _)| i).collect();
    out["intents"] = json!(intents.len());
    out["selection"] = json!(match selection {
        MentionSelection::FirstThree => "first_top3_mention",
        MentionSelection::WithPages => "first_top8_mention_then_page",
    });
    out["queries"] = json!(packet.links.len());
    Ok(out)
}

pub fn review(
    runs: [&Path; 2],
    engine: &str,
    size: Option<usize>,
    seed: u64,
    show: bool,
    ratings: &[PathBuf],
) -> Result<Value> {
    let mut packet = Packet::default();
    let mut selection = None;
    for (side, path) in runs.into_iter().enumerate() {
        let capture = read_capture(path)?;
        let mut queries = BTreeMap::new();
        for row in &capture.rows {
            if row["engine"] != engine {
                continue;
            }
            let qid = row["qid"].as_str().context("missing query ID")?;
            queries.insert(qid.to_owned(), capture.queries[qid].intent);
        }
        ensure!(!queries.is_empty(), "engine is absent from the capture");
        let ids = select(&queries, size, seed)?;
        if let Some(first) = &selection {
            ensure!(first == &queries, "different query sets");
        } else {
            selection = Some(queries);
        }
        let report = inspect(path, &ids, engine, true)?;
        ensure!(
            report["rows_sha256"] == capture.rows_sha256,
            "capture changed during review"
        );
        packet.sources.push(json!({"rows_sha256":capture.rows_sha256,
            "meta_sha256":capture.meta_sha256,"engine":engine,"scorer_sha256":report["scorer_sha256"]}));
        let cases = report["cases"]
            .as_array()
            .context("missing audited cases")?;
        ensure!(cases.len() == ids.len(), "missing cases");
        for case in cases {
            packet.add(side, seed, case)?;
        }
    }
    packet.emit(seed, show, ratings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn external_review_counts_queries_separately_and_never_omits_a_miss() -> Result<()> {
        let render = |show, ratings: &[PathBuf]| {
            let hit = || {
                Some(MentionCard {
                    query: "Who designed it?".into(),
                    title: "One".into(),
                    snippet: "Design by Taylor".into(),
                    matched_names: vec!["taylor".into()],
                })
            };
            let queries = BTreeMap::from([
                ((0, "en".into()), [hit(), hit()]),
                ((0, "fr".into()), [None, hit()]),
                ((0, "de".into()), [None, None]),
            ]);
            review_mentions(
                MentionSelection::FirstThree,
                [json!("hidden-A"), json!("hidden-B")],
                queries,
                7,
                show,
                ratings,
            )
        };
        let hidden = render(false, &[])?;
        assert_eq!(hidden["items"], json!([{"id":1}]));
        assert_eq!(hidden["queries"], 3);
        assert_eq!(hidden["intents"], 1);
        let shown = render(true, &[])?;
        assert_eq!(shown["packet_sha256"], hidden["packet_sha256"]);
        assert_eq!(shown["items"][0]["matched_names"], json!(["taylor"]));
        assert!(!shown.to_string().contains("hidden-"));
        let dir = tempdir()?;
        let paths = ["A", "B"].map(|p| dir.path().join(p));
        for path in &paths {
            fs::write(
                path,
                json!({"packet_sha256":hidden["packet_sha256"],
                "ratings":[{"id":1,"rating":"full"}]})
                .to_string(),
            )?;
        }
        let scored = render(false, &paths)?;
        assert_eq!(scored["unanimous_full"]["by_run"], json!([1, 2]));
        assert_eq!(scored["unanimous_full"]["neither"], 1);
        assert_eq!(
            scored["support_change"]["by_language"]["fr"]["by_run"],
            json!([0, 1])
        );
        assert_eq!(scored["support_change"]["delta"], json!(1.0 / 3.0));
        assert_eq!(scored["support_change"]["ci95_by_intent"], Value::Null);
        assert_eq!(scored["by_reviewer_and_run"][0][0]["no_top3_mention"], 2);
        assert_eq!(scored["by_reviewer_and_run"][1][1]["no_top3_mention"], 1);
        assert!(!scored.to_string().contains("Taylor"));
        assert!(!scored.to_string().contains("no_recorded_candidate"));
        Ok(())
    }

    #[test]
    fn support_groups_repeated_locales_before_counting_net_changes() {
        let mut s = MentionSupport::default();
        for lang in ["fr", "it", "en"] {
            s.observe(1, lang, true, false);
            s.observe(2, lang, false, true);
            s.observe(3, lang, lang == "en", lang == "it");
        }
        let report = s.report(290);
        assert_eq!(
            report["by_intent"],
            json!({"net_gain":1,"net_loss":1,"unchanged_count":1})
        );
        assert_eq!(report["delta"], json!(0.0));
        assert_eq!(report["ci95_by_intent"], json!([-1.0, 1.0]));
        assert_eq!(
            report["by_language"]["it"],
            json!({"by_run":[1,2],"n":3,"first_only":1,"second_only":2})
        );
    }

    #[test]
    fn sample_has_one_translation_per_intent_and_is_prefix_stable() {
        let q = BTreeMap::from([
            ("a-es".to_owned(), 1),
            ("b-es".to_owned(), 2),
            ("a-en".to_owned(), 1),
            ("c-fr".to_owned(), 3),
        ]);
        let full = select(&q, None, 290).unwrap();
        assert_eq!(full.len(), 3);
        assert_eq!(full.iter().filter(|qid| qid.starts_with("a-")).count(), 1);
        assert_eq!(&full[..2], select(&q, Some(2), 290).unwrap());
        assert!(select(&q, Some(0), 290).is_err());
        assert!(select(&q, Some(4), 290).is_err());
    }

    fn row(id: &str, text: &str) -> Value {
        json!({"qid":id, "query":"SECRET?", "url":"https://hidden.invalid", "host":"hidden.invalid",
            "recorded_match":true, "status":"candidate",
            "source":{"excerpt":{"text":text,"match_clipped":false}}})
    }

    #[test]
    fn blind_items_hide_provenance_and_score_once_per_run() {
        let mut p = Packet::default();
        p.add(0, 7, &row("a", "FIRST")).unwrap();
        p.add(1, 7, &row("a", "FIRST")).unwrap();
        p.add(0, 7, &row("b", "SECOND")).unwrap();
        let mut partial = row("b", "INVALID");
        partial["status"] = json!("partial");
        p.add(1, 7, &partial).unwrap();
        let mut miss = row("c", "INVALID");
        miss["recorded_match"] = json!(false);
        for side in 0..2 {
            p.add(side, 7, &miss).unwrap();
        }

        let masked = p.emit(7, false, &[]).unwrap();
        assert_eq!(masked["items"], json!([{"id":1},{"id":2}]));
        let packet = p.emit(7, true, &[]).unwrap();
        assert_eq!(packet["packet_sha256"], masked["packet_sha256"]);
        assert_ne!(
            p.emit(8, true, &[]).unwrap()["packet_sha256"],
            masked["packet_sha256"]
        );
        assert_eq!(packet["intents"], 3);
        for hidden in [
            "status",
            "hidden.invalid",
            "qid",
            "INVALID",
            "engine",
            "source",
            "run",
        ] {
            assert!(!packet.to_string().contains(hidden));
        }
        let first = packet["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["excerpt"] == "FIRST")
            .unwrap()["id"]
            .as_u64()
            .unwrap();
        let other = 3 - first;
        let temp = tempdir().unwrap();
        let sheets = ["one", "two"].map(|path| temp.path().join(path));
        for (file, label) in sheets.iter().zip(["unsupported", "unclear"]) {
            let sheet = json!({"packet_sha256":packet["packet_sha256"],"ratings":[
                {"id":other,"rating":label},{"id":first,"rating":"full"}]});
            fs::write(file, sheet.to_string()).unwrap();
        }
        assert!(
            p.emit(7, false, &[sheets[0].clone(), sheets[0].clone()])
                .is_err()
        );
        assert!(p.emit(7, true, &sheets).is_err());
        assert!(p.emit(8, false, &sheets).is_err());
        let scored = p.emit(7, false, &sheets).unwrap();
        let counts = &scored["by_reviewer_and_run"];
        assert_eq!(counts[0][0]["unsupported"], 1);
        assert_eq!(counts[1][0]["unclear"], 1);
        assert_eq!(counts[0][1]["full"], 1);
        assert_eq!(counts[0][1]["no_recorded_candidate"], 2);
        assert_eq!(
            scored["agreement"],
            json!({"equal":1,"total":2,"disagreements":[other]})
        );
        assert_eq!(scored["query_items"]["a"], json!([first, first]));
        assert_eq!(scored["query_items"]["b"], json!([other, null]));
        assert_eq!(
            scored["unanimous_full"],
            json!({"by_run":[1,1],"both":1,"first_only":0,"second_only":0,"neither":2})
        );
        assert!(
            p.emit(7, false, &sheets[..1])
                .unwrap()
                .get("unanimous_full")
                .is_none()
        );
        // A disagreement about full support cannot become a win. Count a
        // supported answer found in one run only against the correct arm.
        fs::write(
            &sheets[0],
            json!({"packet_sha256":packet["packet_sha256"],"ratings":[
            {"id":other,"rating":"full"},{"id":first,"rating":"full"}]})
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            p.emit(7, false, &sheets).unwrap()["unanimous_full"]["by_run"],
            json!([1, 1])
        );
        fs::copy(&sheets[0], &sheets[1]).unwrap();
        assert_eq!(
            p.emit(7, false, &sheets).unwrap()["unanimous_full"],
            json!({"by_run":[2,1],"both":1,"first_only":1,"second_only":0,"neither":1})
        );
        assert!(!scored.to_string().contains("SECRET"));
    }

    #[test]
    fn duplicate_missing_unknown_and_mistyped_ratings_fail() {
        let item = json!({"id":1, "rating":"partial"});
        for values in [
            json!([]),
            json!([item, item]),
            json!([item,{"id":0,"rating":"full"}]),
            json!([item,{"id":3,"rating":"partial"}]),
            json!([item,{"id":2,"rating":"good"}]),
            json!([item,{"id":2,"rating":"full","extra":"data"}]),
        ] {
            let input = json!({"packet_sha256":"packet","ratings":values});
            assert!(read_sheet(input.to_string().as_bytes(), "packet", 2).is_err());
        }
    }
}
