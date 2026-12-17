//! Independent offline audit. It must not influence search, stop rules or historical scores.
pub(crate) mod review;
use crate::{
    dataset::Query,
    text::{fold, in_domains},
};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    sync::LazyLock,
};

const VERSION: u32 = 4;
const RULE_DATA: &str = include_str!("../data/context_rules.tsv");
const CONTEXT_CHARS: usize = 480;

// Bind a score to the code that normalized and graded the saved sources.
// The collector executable is separately identified in the original meta.
fn scorer_hash() -> String {
    let mut hasher = Sha256::new();
    for source in [
        include_str!("evidence.rs"),
        include_str!("text.rs"),
        include_str!("dataset.rs"),
        include_str!("../Cargo.lock"),
    ] {
        hasher.update(source.as_bytes());
        hasher.update([0]);
    }
    format!("{:x}", hasher.finalize())
}

struct Rule {
    name: &'static str,
    groups: Vec<Regex>,
}

// The table is part of the benchmark binary, never populated from retrieved pages.
static RULES: LazyLock<HashMap<&'static str, Rule>> = LazyLock::new(|| {
    let mut rules = HashMap::new();
    for line in RULE_DATA
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let mut cols = line.split('\t');
        let id = cols.next().unwrap();
        let name = cols.next().expect("context rule without a name");
        let groups: Vec<_> = cols
            .map(|expr| {
                let re =
                    Regex::new(expr).unwrap_or_else(|e| panic!("invalid audit rule {id}: {e}"));
                assert!(!re.is_match(""), "empty-match audit rule {id}");
                re
            })
            .collect();
        assert!(!groups.is_empty() && !name.is_empty());
        assert!(
            rules.insert(id, Rule { name, groups }).is_none(),
            "duplicate audit rule {id}"
        );
    }
    rules
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Support {
    Unconfirmed,
    Partial,
    Candidate,
}
impl Support {
    fn label(self) -> &'static str {
        match self {
            Self::Unconfirmed => "unconfirmed",
            Self::Partial => "partial",
            Self::Candidate => "candidate",
        }
    }
}

fn whitespace(c: char) -> char {
    match c {
        '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}' => '\n',
        _ => ' ',
    }
}

fn normalized(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut gap = None;
    for c in fold(text).chars() {
        if matches!(c, '*' | '\x60') {
            continue;
        }
        if c.is_whitespace() {
            if !out.is_empty() && gap != Some('\n') {
                gap = Some(whitespace(c));
            }
            continue;
        }
        if let Some(separator) = gap.take() {
            out.push(separator);
        }
        out.push(c);
    }
    out
}

// Regex word boundaries also match the middle of "1.400" and "2,5".
// Exclude a fragment only at the two edges of the matched expression,
// so numbers and versions explicitly matched in full remain valid.
fn inside_number(text: &str, start: usize, end: usize) -> bool {
    fn joined(left: &str, right: &str) -> bool {
        let Some(separator) = left.chars().next_back() else {
            return false;
        };
        if separator.is_ascii_digit() {
            return true;
        }
        let before = &left[..left.len() - separator.len_utf8()];
        match separator {
            '.' | ',' | '\'' | '’' | '\u{066b}' | '\u{066c}' => {
                before.as_bytes().last().is_some_and(u8::is_ascii_digit)
            }
            ' ' | '\u{a0}' | '\u{202f}' | '\u{2009}' => {
                let prev = before
                    .bytes()
                    .rev()
                    .take(4)
                    .take_while(u8::is_ascii_digit)
                    .count();
                (1..=3).contains(&prev)
                    && right.bytes().take(4).take_while(u8::is_ascii_digit).count() == 3
            }
            _ => false,
        }
    }
    let m = &text.as_bytes()[start..end];
    if m.first().is_some_and(u8::is_ascii_digit) && joined(&text[..start], &text[start..]) {
        return true;
    }
    if !m.last().is_some_and(u8::is_ascii_digit) {
        return false;
    }
    let Some(next) = text[end..].chars().next() else {
        return false;
    };
    let split = end + next.len_utf8();
    next.is_ascii_digit()
        || (text.as_bytes().get(split).is_some_and(u8::is_ascii_digit)
            && joined(&text[..split], &text[split..]))
}

impl Rule {
    // Keep an amount with its year, a distance with its starting point,
    // a speed with its interface, and a winner with the final. A nearby
    // statistic in a different sentence can describe another subject.
    fn linked(&self, text: &str, starts: &[Option<usize>]) -> bool {
        let (a, b) = match self.name {
            "camino_distance" | "usb_bandwidth" | "spain_wage" => (0, 1),
            "artemis_mission" => (0, 2),
            "world_cup" => (2, 3),
            _ => return true,
        };
        let (Some(a), Some(b)) = (starts[a], starts[b]) else {
            return false;
        };
        let between = &text[a.min(b)..a.max(b)];
        between.chars().count() <= 140
            && ![". ", "? ", "! ", "; ", "。", "\n"]
                .iter()
                .any(|stop| between.contains(stop))
    }

    fn check(&self, text: &str) -> (Support, usize) {
        let (grade, count, _) = self.trace(&normalized(text));
        (grade, count)
    }

    // Retain the first window satisfying the whole rule. A partial match
    // provides a single anchor for inspection, never a supporting interval.
    fn trace(&self, text: &str) -> (Support, usize, Option<std::ops::Range<usize>>) {
        // Find an interval containing every group. A year near the page footer
        // cannot supply missing context for a number in an unrelated paragraph.
        let mut events = Vec::new();
        for (i, re) in self.groups.iter().enumerate() {
            events.extend(
                re.find_iter(text)
                    .filter(|m| !inside_number(text, m.start(), m.end()))
                    .map(|m| (m.end(), m.start(), i)),
            );
        }
        if events.is_empty() {
            return (Support::Unconfirmed, 0, None);
        }
        events.sort_unstable();
        let anchor = events[0].1..events[0].0;
        let window = match self.name {
            "first_step_date" | "spain_wage" | "node_lts" | "ecb_decision" => 180,
            _ => CONTEXT_CHARS,
        };
        let mut latest = vec![None; self.groups.len()];
        let mut partial = self.name != "first_step_date";
        for (end, start, group) in events {
            latest[group] = Some(start);
            let nearby = |starts: &[Option<usize>]| {
                starts.iter().all(Option::is_some)
                    && starts.iter().flatten().min().is_some_and(|&left| {
                        text[left..end].chars().take(window + 1).count() <= window
                    })
            };
            // A date associated only with the mission may refer to the landing.
            if !partial && nearby(&latest[..2]) {
                partial = true;
            }
            if nearby(&latest) && self.linked(text, &latest) {
                let first = *latest
                    .iter()
                    .flatten()
                    .min()
                    .expect("nonempty matching window");
                return (Support::Candidate, self.groups.len(), Some(first..end));
            }
        }
        let matched = latest.iter().flatten().count();
        (
            if partial {
                Support::Partial
            } else {
                Support::Unconfirmed
            },
            matched,
            Some(anchor),
        )
    }
}

fn audit_row(row: &Value, q: &Query) -> Option<Value> {
    let (key, _) = q.id.split_once('-')?;
    let rule = RULES.get(key)?;
    let proof = &row["evidence_at"];
    let mut best: Option<(Support, &str, &str, usize, bool, usize)> = None;
    let mut alternative = None;
    for (field, via) in [("results", "snippet"), ("fetched", "fetch")] {
        for (index, item) in row[field].as_array().into_iter().flatten().enumerate() {
            let Some(url) = item["url"].as_str().filter(|u| !u.is_empty()) else {
                continue;
            };
            let mut question = false;
            let (mut grade, matched) = if via == "snippet" {
                let title = item["title"].as_str().unwrap_or_default();
                let snippet = item["snippet"].as_str().unwrap_or_default();
                if title.is_empty() && snippet.is_empty() {
                    continue;
                }
                question = snippet.trim_start().starts_with("Question · ");
                rule.check(&format!("{title}\n{snippet}"))
            } else {
                let Some(text) = item["text"].as_str().filter(|t| !t.trim().is_empty()) else {
                    continue;
                };
                rule.check(text)
            };
            if question {
                grade = grade.min(Support::Partial);
            }
            // A stronger saved source cannot retroactively replace the one
            // chosen by the live stopping rule. Keep its index for review.
            let wrong_index = proof.get("source_index").is_some_and(|i| i != (index + 1));
            if !proof.is_null() && (proof["via"] != via || proof["url"] != url || wrong_index) {
                if grade == Support::Candidate && alternative.is_none() {
                    alternative = Some(json!({"via":via,"source_index":index + 1}));
                }
                continue;
            }
            if best
                .as_ref()
                .is_none_or(|&(prev, _, _, _, prev_question, prev_matched)| {
                    grade > prev
                        || (grade == Support::Partial
                            && prev == grade
                            && (matched, !question) > (prev_matched, !prev_question))
                })
            {
                best = Some((grade, via, url, index + 1, question, matched));
            }
        }
    }
    let mut case = json!({"qid":q.id,"engine":row["engine"],"rule":rule.name,"lang":q.lang,
        "category":q.cat,"recorded_match":!proof.is_null(),"status":"missing","via":null,"url":null,
        "needs_freshness_review":q.fresh,"listed_domain":null,"question":false});
    if let Some((grade, via, url, index, question, matched)) = best {
        case["matched_groups"] = json!(matched);
        case["required_groups"] = json!(rule.groups.len());
        if grade == Support::Partial {
            case["partial_reason"] = json!(if question && matched == rule.groups.len() {
                "question"
            } else if matched == rule.groups.len() {
                "dispersed"
            } else {
                "incomplete"
            });
        }
        case["status"] = json!(grade.label());
        case["via"] = json!(via);
        if grade != Support::Unconfirmed || !proof.is_null() {
            case["url"] = json!(url);
            case["source_index"] = json!(index);
        } else {
            case["via"] = Value::Null;
        }
        case["question"] = json!(question);
        if !q.domains.is_empty() && case["url"].is_string() {
            case["listed_domain"] = json!(in_domains(url, &q.domains));
        }
    }
    if case["status"] != "candidate"
        && let Some(other) = alternative
    {
        case["alternative"] = other;
    }
    Some(case)
}

fn counts(cases: &[&Value]) -> Value {
    let n = |pred: fn(&Value) -> bool| cases.iter().filter(|c| pred(c)).count();
    let mut partial_groups = BTreeMap::<String, usize>::new();
    for case in cases.iter().filter(|c| c["status"] == "partial") {
        let key = format!("{}/{}", case["matched_groups"], case["required_groups"]);
        *partial_groups.entry(key).or_default() += 1;
    }
    json!({
        "n":cases.len(),
        "recorded":n(|c|c["recorded_match"]==true),
        "recorded_candidates":n(|c|c["recorded_match"]==true && c["status"]=="candidate"),
        "recorded_candidates_on_listed_domain":n(|c|c["recorded_match"]==true && c["status"]=="candidate" && c["listed_domain"]==true),
        "recorded_candidates_time_sensitive":n(|c|c["recorded_match"]==true && c["status"]=="candidate" && c["needs_freshness_review"]==true),
        "recorded_with_alternative":n(|c|c["alternative"].is_object()),
        "any_candidate":n(|c|c["status"]=="candidate" || c["alternative"].is_object()),
        "recorded_for_review":n(|c|c["recorded_match"]==true && c["status"]!="candidate"),
        "potential_misses":n(|c|c["recorded_match"]==false && c["status"]=="candidate"),
        "partial":n(|c|c["status"]=="partial"),
        "partial_by_groups": partial_groups,
        "partial_incomplete":n(|c|c["partial_reason"]=="incomplete"),
        "partial_dispersed":n(|c|c["partial_reason"]=="dispersed"),
        "partial_question":n(|c|c["partial_reason"]=="question"),
        "unconfirmed":n(|c|c["status"]=="unconfirmed"),
        "missing":n(|c|c["status"]=="missing"),
        "recorded_questions":n(|c|c["recorded_match"]==true && c["question"]==true),
        "recorded_on_listed_domain":n(|c|c["recorded_match"]==true && c["listed_domain"]==true),
        "recorded_time_sensitive":n(|c|c["recorded_match"]==true && c["needs_freshness_review"]==true)
    })
}

pub fn audit(rows: &[Value], qs: &HashMap<String, Query>) -> Value {
    let cases: Vec<_> = rows
        .iter()
        .filter_map(|row| audit_row(row, qs.get(row["qid"].as_str()?)?))
        .collect();
    let mut groups = BTreeMap::<&str, Vec<&Value>>::new();
    for case in &cases {
        if let Some(engine) = case["engine"].as_str() {
            groups.entry(engine).or_default().push(case);
        }
    }
    let mut engines = json!({});
    for (engine, items) in groups {
        let mut detail = json!({"all":counts(&items)});
        for key in ["lang", "category"] {
            let mut by_value = BTreeMap::<&str, Vec<&Value>>::new();
            for c in &items {
                by_value
                    .entry(c[key].as_str().unwrap())
                    .or_default()
                    .push(c);
            }
            for (value, subset) in by_value {
                detail[key][value] = counts(&subset);
            }
        }
        engines[engine] = detail;
    }
    json!({"version":VERSION,"rules_sha256":format!("{:x}", Sha256::digest(RULE_DATA)),
        "scorer_sha256":scorer_hash(),"by_engine":engines,"cases":cases})
}

pub fn append_markdown(lines: &mut Vec<String>, audit: &Value) {
    let Some(cases) = audit["cases"].as_array().filter(|v| !v.is_empty()) else {
        return;
    };
    lines.push(format!("## Evidence audit v{}", audit["version"]));
    lines.push(String::new());
    lines.push("Candidates pass context checks. Accuracy and freshness still need review. The recorded match always uses the first hit under the original scoring rule.".into());
    lines.push(String::new());
    lines.push("| engine | audited | recorded | recorded candidates | on listed domains | need freshness review | recorded for review | potential misses | candidate in any saved source |".into());
    lines.push("|---|---:|---:|---:|---:|---:|---:|---:|---:|".into());
    for (engine, detail) in audit["by_engine"].as_object().unwrap() {
        let c = &detail["all"];
        lines.push(format!(
            "| {engine} | {} | {} | {} | {} | {} | {} | {} | {} |",
            c["n"],
            c["recorded"],
            c["recorded_candidates"],
            c["recorded_candidates_on_listed_domain"],
            c["recorded_candidates_time_sensitive"],
            c["recorded_for_review"],
            c["potential_misses"],
            c["any_candidate"]
        ));
    }
    lines.push(String::new());
    let review: Vec<_> = cases
        .iter()
        .filter(|c| c["recorded_match"] != (c["status"] == "candidate"))
        .collect();
    if review.is_empty() {
        return;
    }
    lines.push("| engine | query | recorded match | context check | status | source type |".into());
    lines.push("|---|---|---|---|---|---|".into());
    for c in review {
        let field = |k: &str| c[k].as_str().unwrap_or("-");
        lines.push(format!(
            "| {} | {} | {} | {} | {} | {} |",
            field("engine"),
            field("qid"),
            c["recorded_match"],
            field("rule"),
            field("status"),
            field("via")
        ));
    }
    lines.push(String::new());
}
#[cfg(test)]
mod tests {
    use super::*;
    use Support::*;

    fn check(name: &str, text: &str) -> Support {
        RULES
            .values()
            .find(|r| r.name == name)
            .unwrap()
            .check(text)
            .0
    }
    fn case(row: &Value) -> Option<Value> {
        let q = crate::dataset::agents_suite()
            .queries
            .into_iter()
            .find(|q| q.id == row["qid"])?;
        audit_row(row, &q)
    }

    #[test]
    fn both_corpora_are_fully_audited() {
        let mut used = std::collections::HashSet::new();
        for multi in [false, true] {
            let suite = crate::dataset::suite(multi);
            let mut qs = HashMap::new();
            let mut rows = Vec::new();
            for q in suite.queries {
                let key = q.id.split_once('-').unwrap().0.to_string();
                let rule = &RULES[key.as_str()];
                used.insert(key);
                assert_ne!(
                    rule.check(&q.query).0,
                    Candidate,
                    "question alone passed {}",
                    q.id
                );
                rows.push(json!({"qid":q.id,"engine":"test","evidence_at":null,"results":[]}));
                qs.insert(q.id.clone(), q);
            }
            let report = audit(&rows, &qs);
            assert_eq!(report["by_engine"]["test"]["all"]["missing"], qs.len());
            assert_eq!(report["cases"].as_array().unwrap().len(), qs.len());
        }
        assert_eq!(used.len(), RULES.len());
    }

    #[test]
    fn numbers_are_whole_even_when_decimal_and_thousands_separators_vary() {
        for fee in ["2.5 €", "2,5 €", "€10.50", "€5,2", "€5\u{a0}000"] {
            assert_ne!(check("venice_fee", &format!("Venice fee {fee}")), Candidate);
        }
        for amount in ["1.400", "1,400", "1 400", "1\u{202f}400", "1’400"] {
            assert_ne!(
                check("caffeine_amount", &format!("Daily caffeine {amount} mg")),
                Candidate
            )
        }
        assert_ne!(check("breach_notification", "GDPR 3,72 hours"), Candidate);
        assert_eq!(
            check("venice_fee", "Venice fee €10. Next: dates."),
            Candidate
        );
        assert_eq!(check("caffeine_amount", "Daily caffeine 400 mg"), Candidate);
        assert_eq!(check("speed", "Speed of light: 299,792,458 m/s"), Candidate);
    }

    #[test]
    fn multilingual_values_need_a_subject_in_the_same_window() {
        let cases = [
            (
                "multi01",
                "Canberra",
                [
                    "Capital of Australia",
                    "Capital de Australia",
                    "Hauptstadt Australiens",
                    "Capitale dell’Australia",
                    "Capitale de l’Australie",
                    "Capital da Austrália",
                ],
            ),
            (
                "multi02",
                "1989",
                [
                    "Berlin Wall",
                    "Muro de Berlín",
                    "Berliner Mauer",
                    "Muro di Berlino",
                    "Mur de Berlin",
                    "Muro de Berlim",
                ],
            ),
            (
                "multi03",
                "299 792 458",
                [
                    "Speed of light",
                    "Velocidad de la luz",
                    "Lichtgeschwindigkeit",
                    "Velocità della luce",
                    "Vitesse de la lumière",
                    "Velocidade da luz",
                ],
            ),
            (
                "multi04",
                "206",
                [
                    "Adult bones",
                    "Huesos de adulto",
                    "Knochen von Erwachsenen",
                    "Ossa di persona adulta",
                    "Os d'un adulte",
                    "Ossos de adulto",
                ],
            ),
            (
                "multi05",
                "6379",
                [
                    "Default Redis port",
                    "Puerto de Redis",
                    "Standardport für Redis",
                    "Porta di Redis",
                    "Port de Redis",
                    "Porta padrão do Redis",
                ],
            ),
            (
                "multi06",
                "git reset --soft",
                [
                    "keep changes staged",
                    "cambios preparados",
                    "Änderungen im Index",
                    "ultimo commit",
                    "changements indexés",
                    "alterações no índice",
                ],
            ),
            (
                "multi07",
                "asyncio.gather",
                [
                    "tasks",
                    "tareas",
                    "Aufgaben",
                    "attività",
                    "tâches",
                    "tarefas",
                ],
            ),
            (
                "multi08",
                "1889",
                [
                    "Eiffel Tower opened",
                    "Torre Eiffel inaugurada",
                    "Eiffelturm eröffnet",
                    "Torre Eiffel inaugurata",
                    "Tour Eiffel inaugurée",
                    "Torre Eiffel inaugurada",
                ],
            ),
            (
                "multi09",
                "1984",
                [
                    "Alhambra World Heritage",
                    "Alhambra Patrimonio",
                    "Alhambra Weltkulturerbe",
                    "Alhambra patrimonio",
                    "Alhambra patrimoine",
                    "Alhambra patrimônio",
                ],
            ),
            (
                "multi10",
                "90 Hz",
                [
                    "Steam Deck OLED screen",
                    "Steam Deck OLED pantalla",
                    "Steam Deck OLED Display",
                    "Steam Deck OLED schermo",
                    "Steam Deck OLED écran",
                    "Steam Deck OLED tela",
                ],
            ),
        ];
        for (id, value, subjects) in cases {
            let rule = &RULES[id];
            assert_ne!(
                rule.check(&format!("Unrelated article: {value}")).0,
                Candidate,
                "{id}"
            );
            for subject in subjects {
                assert_eq!(
                    rule.check(&format!("{subject} {value}")).0,
                    Candidate,
                    "{id} {subject}"
                );
                assert_ne!(
                    rule.check(&format!("{subject} {} {value}", "x".repeat(500)))
                        .0,
                    Candidate,
                    "{id}"
                );
            }
        }
    }

    #[test]
    fn clause_checks_respect_table_rows_and_the_title_boundary() {
        for sep in ["\n", " \r\n ", "\u{2028}", "\u{2029}\t"] {
            assert_ne!(
                check(
                    "camino_distance",
                    &format!("Saint Jean Pied de Port{sep}Otra ruta: 800 km")
                ),
                Candidate
            );
        }
        assert_eq!(check("camino_distance", "Saint Jean: \t 780 km"), Candidate);
        let row = json!({"engine":"pirgano","qid":"069-es","results":[
            {"url":"https://example.org/a","title":"Saint Jean","snippet":"Otra ruta de 800 km"}]});
        assert_eq!(case(&row).unwrap()["partial_reason"], "dispersed");
    }

    #[test]
    fn unrecorded_partial_uses_most_groups_but_preserves_the_live_citation() {
        let mut row = json!({"engine":"pirgano","qid":"050-es","results":[
            {"url":"https://example.org/a","snippet":"Daily"},
            {"url":"https://example.org/b","snippet":"Daily caffeine"}]});
        for _ in 0..2 {
            let best = case(&row).unwrap();
            assert_eq!(best["matched_groups"], 2);
            assert_eq!(best["url"], "https://example.org/b");
            assert_eq!(counts(&[&best])["partial_by_groups"]["2/3"], 1);
            row["results"].as_array_mut().unwrap().reverse();
        }
        row["evidence_at"] =
            json!({"url":"https://example.org/a","via":"snippet","source_index":1});
        assert_eq!(case(&row).unwrap()["matched_groups"], 1);
    }

    #[test]
    fn avoid_unit_substrings_and_distant_evidence() {
        assert_eq!(
            check("breach_notification", "GDPR 72-hour deadline"),
            Candidate
        );
        assert_ne!(check("breach_notification", "GDPR 172 horas"), Candidate);
        assert_ne!(
            check("schengen_stay", "Schengen 190 days in 180 days"),
            Candidate
        );
        assert_ne!(
            check("sleep_range", "Teens sleep 18 to 10 hours"),
            Candidate
        );
        assert_ne!(
            check("sleep_range", "Adolescentes deben dormir 8 a 100 horas"),
            Candidate
        );
        assert_eq!(
            check("sleep_range", "Adolescentes deben dormir de 8 a 10 horas"),
            Candidate
        );
        assert_ne!(
            check(
                "spain_wage",
                &format!("Salario minimo 1260 € {} 2026", "日".repeat(300))
            ),
            Candidate
        );
        assert_ne!(
            check("linux_port", "Port 80 on macOS, use lsof -i"),
            Candidate
        );
        assert_ne!(
            check("caffeine_amount", "caffeine 1400 mg a day"),
            Candidate
        );
    }

    #[test]
    fn a_nearby_number_or_headline_may_be_about_a_different_subject() {
        assert_ne!(
            check(
                "world_cup",
                "2026 World Cup host selection. One bid beat another in a final vote."
            ),
            Candidate
        );
        assert_ne!(
            check(
                "world_cup",
                "World Cup 2026. A candidate won the final vote for the host."
            ),
            Candidate
        );
        assert_eq!(
            check(
                "world_cup",
                "2026 World Cup. Team A defeated team B in the final by two goals."
            ),
            Candidate
        );
        let cases = [
            (
                "camino_distance",
                "Saint-Jean-Pied-de-Port is popular. From a different town it is 800 km.",
                "El Camino desde Saint Jean Pied de Port mide unos 780 km.",
            ),
            (
                "tromso_aurora",
                "Tromsø sunset in September and March.",
                "Tromsø northern lights season from September to March.",
            ),
            (
                "messenger_rna",
                "Timeline of mRNA vaccine and spike protein patents.",
                "Las instrucciones de ARNm para que las células produzcan la proteína S.",
            ),
            (
                "usb_bandwidth",
                "USB 80 Gbps cables. See the USB4 physical layer.",
                "USB4 peak bandwidth of 40 Gbps.",
            ),
            (
                "artemis_mission",
                "2026 awards. Profile of an Artemis II engineer.",
                "In 2026 the Artemis II launch was delayed.",
            ),
            (
                "cop_summit",
                "COP31 committee in Antalya.",
                "COP31 in Antalya ended without an agreement.",
            ),
            (
                "world_cup",
                "Mundial 2026. El campeonato tuvo un desempate 4-2.",
                "Mundial 2026. El equipo ficticio ganó la final.",
            ),
            (
                "spain_wage",
                "SMI de 2023 fijado en 1260 €. En 2026 cambió.",
                "Ejemplo de salario mínimo para 2026 fijado en 1.200 €.",
            ),
        ];
        for (rule, unrelated, linked) in cases {
            assert_ne!(check(rule, unrelated), Candidate, "{rule}");
            assert_eq!(check(rule, linked), Candidate, "{rule}");
        }
    }

    #[test]
    fn questions_and_missing_content_are_not_candidates() {
        let mut row = json!({"engine":"pirgano","qid":"017-en","evidence_at":{"via":"snippet","url":"https://redis.io/x"},
            "results":[{"url":"https://redis.io/x","snippet":"Question · Is 6379 the default port of Redis?"}]});
        let c = case(&row).unwrap();
        assert_eq!(c["status"], "partial");
        assert_eq!(c["question"], true);
        assert_eq!(c["listed_domain"], true);
        row["results"][0]["snippet"] = json!("");
        assert_eq!(case(&row).unwrap()["status"], "missing");
    }

    #[test]
    fn recorded_question_survives_a_better_alternative() {
        let row = json!({"engine":"pirgano","qid":"017-en","evidence_at":{"via":"snippet","url":"https://redis.io/x"},
            "results":[{"url":"https://redis.io/x","snippet":" Question · Is 6379 the default port of Redis?"},
                {"url":"https://redis.io/y","snippet":"The default port of Redis is 6379."}]});
        let c = case(&row).unwrap();
        assert_eq!(c["partial_reason"], "question");
        assert_eq!(c["alternative"], json!({"via":"snippet","source_index":2}));
        assert_eq!(c["url"], "https://redis.io/x");
        let empty = json!({"engine":"pirgano","qid":"017-en","results":[{"url":"https://example.org/a","snippet":"unrelated"}]});
        assert!(case(&empty).unwrap()["url"].is_null());
    }

    #[test]
    fn duplicate_urls_do_not_rewrite_the_recorded_evidence() {
        let row = json!({"engine":"pirgano","qid":"017-en","evidence_at":{"via":"snippet","url":"https://redis.io/x","source_index":1},
            "results":[{"url":"https://redis.io/x","snippet":"Question · Is 6379 the default port of Redis?"},
                {"url":"https://redis.io/x","snippet":"The default port of Redis is 6379."}]});
        let c = case(&row).unwrap();
        assert_eq!(c["partial_reason"], "question");
        assert_eq!(c["source_index"], 1);
        assert_eq!(c["alternative"], json!({"via":"snippet","source_index":2}));
    }

    #[test]
    fn release_must_belong_to_kubernetes() {
        let k = "kubernetes_release";
        assert_eq!(
            check(k, "Minishift 1.34.3, Kubernetes version is 1.11"),
            Unconfirmed
        );
        assert_eq!(
            check(
                k,
                "Kubernetes documentation. Updated kubectl reference for v1.37"
            ),
            Unconfirmed
        );
        assert_eq!(check(k, "Latest Kubernetes release: v1.37.1"), Candidate);
        assert_eq!(check(k, "La versión de Kubernetes es la 1.36.2"), Candidate);
        assert_eq!(check(k, "Kubernetes v1.341"), Unconfirmed);
    }

    #[test]
    fn date_needs_step_context() {
        let d = "first_step_date";
        assert_eq!(
            check(d, "El Apolo 11 llegó a la Luna el 20 de julio de 1969."),
            Partial
        );
        assert_eq!(check(d, "Pisó la Luna el 21 de julio de 1969."), Candidate);
        assert_eq!(
            check(d, "He set foot on the Moon on July 21, 1969."),
            Candidate
        );
        assert_eq!(check(d, "Armstrong, 1969"), Unconfirmed);
        assert_eq!(
            check(
                d,
                &format!("Apollo 11 first step {} July 21, 1969", "日".repeat(200))
            ),
            Unconfirmed
        );
    }

    #[test]
    fn unit_must_apply_to_both_numbers() {
        let m = "minutes_with_units";
        assert_eq!(check(m, "150 minutos ... 75 % de la grasa"), Partial);
        assert_eq!(check(m, "150–300 minutos"), Candidate);
        assert_eq!(check(m, "150 minutes or **75 minutes**"), Candidate);
        assert_eq!(check(m, "1500 seconds and 3000 minutes"), Unconfirmed);
    }

    #[test]
    fn do_not_mix_sources_or_replace_recorded_evidence() {
        let mut row = json!({"engine":"pirgano","qid":"049-es","evidence_at":null,
            "results":[{"url":"a","snippet":"150 minutos"},{"url":"b","snippet":"75 minutos"}]});
        assert_eq!(case(&row).unwrap()["status"], "partial");
        row["fetched"] = json!([{"url":"a","text":"150 a 300 minutos"}]);
        assert_eq!(case(&row).unwrap()["status"], "candidate");
        row["evidence_at"] = json!({"via":"snippet","url":"a"});
        assert_eq!(case(&row).unwrap()["status"], "partial");
        row["evidence_at"]["url"] = json!("c");
        assert_eq!(case(&row).unwrap()["status"], "missing");
        row["qid"] = json!("unknown-en");
        assert!(case(&row).is_none());
    }
}
