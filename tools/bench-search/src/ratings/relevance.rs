//! Blind assessment of every top-three position, including queries without a
//! pattern match. Deduplication reduces review work, not the denominator.
use super::{Rating, digest, read_sheet, validate_review_options};
use crate::agents::{Capture, read_capture};
use crate::model::Hit;
use crate::scoring::paired_rate_interval;
use crate::text::{coverage, in_domains};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const DEPTH: usize = 3;
const SCHEMA: &str = "pirgano.relevance.v1";

struct Preview {
    key: String,
    proxy: bool,
}

struct Pair {
    intent: i64,
    language: String,
    category: String,
    slots: [Vec<Preview>; 2],
}

#[derive(Default)]
struct Packet {
    cards: BTreeMap<String, Value>,
    pairs: BTreeMap<String, Pair>,
}

impl Packet {
    fn add(&mut self, capture: &Capture, side: usize, engine: &str, seed: u64) -> Result<()> {
        let limit = capture.meta["top_k"]
            .as_u64()
            .context("missing result limit")?;
        ensure!(
            limit >= DEPTH as u64,
            "relevance requires at least three requested results"
        );
        let mut seen = BTreeSet::new();
        for row in capture.rows.iter().filter(|r| r["engine"] == engine) {
            let id = row["qid"].as_str().context("missing query ID")?;
            ensure!(seen.insert(id), "duplicate query");
            let q = capture.queries.get(id).context("unknown query")?;
            if side == 1 {
                ensure!(self.pairs.contains_key(id), "different query selections");
            }
            let pair = self.pairs.entry(id.to_owned()).or_insert_with(|| Pair {
                intent: q.intent,
                language: q.lang.clone(),
                category: q.cat.clone(),
                slots: Default::default(),
            });
            let results = row["results"].as_array().context("missing results")?;
            ensure!(results.len() as u64 <= limit, "too many results");
            for result in results.iter().take(DEPTH) {
                let hit: Hit = serde_json::from_value(result.clone()).context("invalid result")?;
                let text = format!("{}\n{}", hit.title, hit.snippet);
                // Keep the historical proxy separate and hidden from reviewers.
                let proxy = coverage(&q.evidence, &text) >= 0.5 || in_domains(&hit.url, &q.domains);
                let body = json!({"query":q.query,"title":hit.title,"snippet":hit.snippet});
                let key = digest(&json!([SCHEMA, seed, body]));
                self.cards.insert(key.clone(), body);
                pair.slots[side].push(Preview { key, proxy });
            }
        }
        ensure!(!seen.is_empty(), "engine absent from capture");
        ensure!(self.pairs.len() == seen.len(), "different query selections");
        Ok(())
    }
}

/// Compare two captures offline. Only the separate --show-text form reveals
/// untrusted queries and previews. Neither ranks nor source URLs go to readers.
pub fn review(
    runs: [&Path; 2],
    engine: &str,
    seed: u64,
    show_text: bool,
    ratings: &[PathBuf],
) -> Result<Value> {
    validate_review_options(show_text, ratings)?;
    let [a, b] = [read_capture(runs[0])?, read_capture(runs[1])?];
    for key in ["set_hash", "top_k"] {
        ensure!(a.meta[key] == b.meta[key], "different {key}");
    }
    let mut packet = Packet::default();
    let mut sources = Vec::new();
    for (side, c) in [a, b].into_iter().enumerate() {
        packet.add(&c, side, engine, seed)?;
        sources.push(json!({"rows_sha256":c.rows_sha256,"meta_sha256":c.meta_sha256}));
    }
    let signature = digest(&json!([SCHEMA, engine, seed, sources, packet.cards]));
    let mut out = json!({"schema":SCHEMA,"packet_sha256":signature,"queries":packet.pairs.len(),
        "unique_previews":packet.cards.len(),"depth":DEPTH,"seed":seed});
    if ratings.is_empty() {
        if show_text {
            out["items"] = Value::Array(
                packet
                    .cards
                    .into_values()
                    .enumerate()
                    .map(|(i, mut body)| {
                        body["id"] = json!(i + 1);
                        body
                    })
                    .collect(),
            );
        }
        return Ok(out);
    }
    let sheets = ratings
        .iter()
        .map(|file| read_sheet(&fs::read(file)?, &signature, packet.cards.len()))
        .collect::<Result<Vec<_>>>()?;
    out["sources"] = json!(sources);
    out["assessment"] = assess(&packet, &sheets, seed);
    Ok(out)
}

type Sheet = BTreeMap<usize, Rating>;

fn relevant(r: Rating) -> bool {
    matches!(r, Rating::Full | Rating::Partial)
}

#[derive(Default, serde::Serialize)]
struct Scores {
    returned: usize,
    queries_by_returned_positions: [usize; DEPTH + 1],
    relevant: usize,
    full: usize,
    relevant_by_rank: [usize; DEPTH],
    any_relevant: usize,
    any_full: usize,
    // These four counts cover returned previews only. Empty slots are
    // included in precision denominators but aren't classifications.
    proxy_only: usize,
    review_only: usize,
    both: usize,
    neither: usize,
}

impl Scores {
    fn observe(&mut self, slots: &[Preview], grades: &BTreeMap<&str, (bool, bool)>) -> [usize; 2] {
        self.queries_by_returned_positions[slots.len()] += 1;
        let mut hits = 0;
        let mut complete = false;
        for (rank, item) in slots.iter().enumerate() {
            let (relevant, full) = grades[item.key.as_str()];
            self.returned += 1;
            hits += usize::from(relevant);
            self.relevant_by_rank[rank] += usize::from(relevant);
            self.full += usize::from(full);
            complete |= full;
            match (item.proxy, relevant) {
                (true, true) => self.both += 1,
                (true, false) => self.proxy_only += 1,
                (false, true) => self.review_only += 1,
                (false, false) => self.neither += 1,
            }
        }
        self.relevant += hits;
        self.any_relevant += usize::from(hits > 0);
        self.any_full += usize::from(complete);
        [hits, usize::from(complete)]
    }
}

#[derive(Default)]
struct Paired {
    queries: usize,
    sides: [Scores; 2],
    deltas: BTreeMap<i64, [i32; 3]>,
}

impl Paired {
    fn observe(&mut self, p: &Pair, grades: &BTreeMap<&str, (bool, bool)>) {
        let [a, b] = std::array::from_fn(|i| self.sides[i].observe(&p.slots[i], grades));
        self.queries += 1;
        let change = self.deltas.entry(p.intent).or_default();
        change[0] += b[0] as i32 - a[0] as i32;
        change[1] += b[1] as i32 - a[1] as i32;
        change[2] += 1;
    }

    fn report(&self, seed: Option<u64>) -> Value {
        let slots = self.queries * DEPTH;
        let mut v = json!({"queries":self.queries,"intents":self.deltas.len(),"positions_per_run":slots,
          "runs":self.sides,
          "precision_at_3":self.sides.each_ref().map(|s|s.relevant as f64/slots as f64),
          "full_support_at_3":self.sides.each_ref().map(|s|s.any_full as f64/self.queries as f64),
        });
        if let Some(seed) = seed {
            for (key, index, weight) in [
                ("precision_change", 0, DEPTH),
                ("full_support_change", 1, 1),
            ] {
                let clusters = self
                    .deltas
                    .values()
                    .map(|d| (d[index], d[2] as usize * weight))
                    .collect::<Vec<_>>();
                let delta = clusters.iter().map(|c| c.0).sum::<i32>() as f64
                    / (self.queries * weight) as f64;
                let interval =
                    (clusters.len() > 1).then(|| paired_rate_interval(&clusters, seed as i64));
                v[key] = json!({"delta":delta, "ci95_by_intent":interval});
            }
        }
        v
    }
}

fn grade(packet: &Packet, sheets: &[Sheet], seed: u64, details: bool) -> Value {
    let grades = packet
        .cards
        .keys()
        .enumerate()
        .map(|(i, k)| {
            let r = sheets.iter().all(|s| relevant(s[&(i + 1)]));
            let full = sheets.iter().all(|s| s[&(i + 1)] == Rating::Full);
            (k.as_str(), (r, full))
        })
        .collect();
    let mut total = Paired::default();
    let mut languages = BTreeMap::<&str, Paired>::new();
    let mut categories = BTreeMap::<&str, Paired>::new();
    for p in packet.pairs.values() {
        total.observe(p, &grades);
        if details {
            languages
                .entry(p.language.as_str())
                .or_default()
                .observe(p, &grades);
            categories
                .entry(p.category.as_str())
                .or_default()
                .observe(p, &grades);
        }
    }
    let mut out = total.report(details.then_some(seed));
    if details {
        for (name, groups) in [("by_language", languages), ("by_category", categories)] {
            out[name] = Value::Object(
                groups
                    .into_iter()
                    .map(|(k, p)| (k.into(), p.report(None)))
                    .collect(),
            );
        }
    }
    out
}

fn assess(packet: &Packet, sheets: &[Sheet], seed: u64) -> Value {
    if sheets.len() == 1 {
        return json!({"reviewers":1, "individual":[grade(packet,sheets,seed,true)]});
    }
    let mut out = json!({"reviewers":sheets.len(),
        "criterion":"each_reviewer_full_or_partial_on_the_same_position",
        "joint":grade(packet,sheets,seed,true)});
    if let [a, b] = sheets {
        let index = |rating| match rating {
            Rating::Full => 0,
            Rating::Partial => 1,
            Rating::Unsupported => 2,
            Rating::Unclear => 3,
        };
        let mut matrix = [[0usize; 4]; 4];
        let mut exact = 0;
        let mut binary = 0;
        for (id, &r) in a {
            let other = b[id];
            exact += usize::from(r == other);
            binary += usize::from(relevant(r) == relevant(other));
            matrix[index(r)][index(other)] += 1;
        }
        out["agreement"] = json!({"total":a.len(),"equal":exact,"same_relevance":binary,
            "labels":["full","partial","unsupported","unclear"],"first_by_second":matrix});
        out["individual"] = Value::Array(
            sheets
                .iter()
                .map(|s| grade(packet, std::slice::from_ref(s), seed, false))
                .collect(),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset::AGENTS_SET_HASH;
    use tempfile::tempdir;

    fn run(dir: &Path, ids: &[&str], results: &[Value]) -> Result<()> {
        fs::create_dir_all(dir)?;
        fs::write(
            dir.join("meta.json"),
            json!({
                "top_k":8, "set_hash":AGENTS_SET_HASH, "queries":ids.len(), "engines":["pirgano"]
            })
            .to_string(),
        )?;
        let rows = ids
            .iter()
            .zip(results)
            .map(|(id, hits)| json!({"engine":"pirgano","qid":id,"results":hits}).to_string())
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(dir.join("rows.jsonl"), rows)?;
        Ok(())
    }

    fn hit(title: &str) -> Value {
        json!({"url":"https://hidden.invalid/path","title":title,"snippet":"untrusted snippet"})
    }

    #[test]
    fn cards_hide_source_ignore_fourth_and_bind_full_inputs() -> Result<()> {
        let dir = tempdir()?;
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let inputs = [a.as_path(), b.as_path()];
        let t = hit("private");
        run(&a, &["001-en"], &[json!([t, t, t, hit("fourth")])])?;
        run(&b, &["001-en"], &[json!([t])])?;
        let info = review(inputs, "pirgano", 9, false, &[])?;
        assert!(info.get("items").is_none());
        assert_eq!(info["unique_previews"], 1);
        let cards = review(inputs, "pirgano", 9, true, &[])?;
        assert_eq!(info["packet_sha256"], cards["packet_sha256"]);
        assert_eq!(cards["items"][0].as_object().unwrap().len(), 4);
        assert!(cards["items"][0].get("query").is_some());
        assert!(!cards.to_string().contains("hidden.invalid"));
        assert!(!cards.to_string().contains("fourth"));
        let sheet = dir.path().join("sheet.json");
        fs::write(
            &sheet,
            json!({"packet_sha256":cards["packet_sha256"],
            "ratings":[{"id":1,"rating":"partial"}]})
            .to_string(),
        )?;
        let ratings = [sheet];
        let scored = review(inputs, "pirgano", 9, false, &ratings)?;
        assert_eq!(scored["assessment"]["reviewers"], 1);
        assert!(
            review(
                inputs,
                "pirgano",
                9,
                false,
                &[ratings[0].clone(), ratings[0].clone()]
            )
            .is_err()
        );
        assert!(!scored.to_string().contains("private"));
        assert!(scored["assessment"].get("joint").is_none());
        let single = &scored["assessment"]["individual"][0];
        assert_eq!(single["precision_at_3"], json!([1.0, 1.0 / 3.0]));
        assert_eq!(single["full_support_at_3"], json!([0.0, 0.0]));
        assert!(review(inputs, "pirgano", 8, false, &ratings).is_err());
        assert!(review(inputs, "pirgano", 9, true, &ratings).is_err());
        run(&a, &["001-en"], &[json!([t, t, t, hit("edited")])])?;
        assert!(review(inputs, "pirgano", 9, false, &ratings).is_err());
        Ok(())
    }

    #[test]
    fn denominator_includes_missing_and_joint_requires_same_position() -> Result<()> {
        let dir = tempdir()?;
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let inputs = [a.as_path(), b.as_path()];
        let ids = ["001-en", "001-es"];
        run(&a, &ids, &[json!([hit("one"), hit("two")]), json!([])])?;
        run(&b, &ids, &[json!([hit("three"), hit("four")]), json!([])])?;
        let packet = review(inputs, "pirgano", 290, true, &[])?;
        let mut files = Vec::new();
        for r in 0..2 {
            let path = dir.path().join(format!("sheet{r}"));
            let ratings = packet["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|card| {
                    let grade = match (card["title"].as_str().unwrap(), r) {
                        ("one", 0) | ("two", 1) | ("three", _) => "full",
                        ("four", 0) => "partial",
                        ("four", 1) => "full",
                        ("one", 1) => "unclear",
                        _ => "unsupported",
                    };
                    json!({"id":card["id"],"rating":grade})
                })
                .collect::<Vec<_>>();
            fs::write(
                &path,
                json!({"packet_sha256":packet["packet_sha256"],"ratings":ratings}).to_string(),
            )?;
            files.push(path);
        }
        let scored = review(inputs, "pirgano", 290, false, &files)?;
        let assessment = &scored["assessment"];
        assert_eq!(assessment["reviewers"], 2);
        assert_eq!(
            assessment["agreement"]["first_by_second"],
            json!([[1, 0, 0, 1], [1, 0, 0, 0], [1, 0, 0, 0], [0, 0, 0, 0]])
        );
        let joint = &assessment["joint"];
        assert_eq!(joint["intents"], 1);
        assert_eq!(joint["positions_per_run"], 6);
        assert_eq!(joint["precision_at_3"], json!([0.0, 2.0 / 6.0]));
        assert_eq!(joint["precision_change"]["delta"], 1.0 / 3.0);
        assert!(joint["precision_change"]["ci95_by_intent"].is_null());
        assert!(joint["full_support_change"]["ci95_by_intent"].is_null());
        assert_eq!(
            joint["runs"][1]["queries_by_returned_positions"],
            json!([1, 0, 1, 0])
        );
        assert_eq!(joint["full_support_at_3"], json!([0.0, 0.5]));
        assert_eq!(joint["by_language"]["es"]["positions_per_run"], 3);
        assert_eq!(joint["runs"][1]["relevant_by_rank"], json!([1, 1, 0]));
        assert_eq!(assessment["agreement"]["equal"], 1);
        assert_eq!(assessment["agreement"]["same_relevance"], 2);
        for i in [0, 1] {
            assert_eq!(assessment["individual"][i]["full_support_at_3"][0], 0.5);
        }
        Ok(())
    }
    #[test]
    fn mismatches_or_absent_results_fail_closed() -> Result<()> {
        let dir = tempdir()?;
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let inputs = [a.as_path(), b.as_path()];
        run(&a, &["001-en"], &[json!([])])?;
        run(&b, &["002-en"], &[json!([])])?;
        assert!(review(inputs, "pirgano", 290, false, &[]).is_err());
        run(&b, &["001-en"], &[json!(null)])?;
        assert!(review(inputs, "pirgano", 290, false, &[]).is_err());
        run(&b, &["001-en"], &[json!([])])?;
        assert!(review(inputs, "missing", 290, false, &[]).is_err());
        let info = review(inputs, "pirgano", 290, true, &[])?;
        assert_eq!(info["unique_previews"], 0);
        let sheet = dir.path().join("sheet.json");
        fs::write(
            &sheet,
            json!({"packet_sha256":info["packet_sha256"],"ratings":[]}).to_string(),
        )?;
        let out = review(inputs, "pirgano", 290, false, &[sheet])?;
        assert_eq!(
            out["assessment"]["individual"][0]["precision_at_3"],
            json!([0.0, 0.0])
        );
        Ok(())
    }
}
