//! Check how much of a same-response score depends on the way page
//! passages are presented. The regular audit and masked review always
//! receive the original text. This is not a general Markdown parser.
use super::{BTreeMap, Context, HashMap, Query, Result, Value, audit, ensure, json};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Default, serde::Serialize)]
struct Headers {
    removed: usize,
    affected_pages: usize,
    with_section: usize,
    unparsed: usize,
}

// Keep the on-page label of a normal Markdown link, including a URL
// with one level of nested parentheses. Do not span line boundaries.
fn strip(text: &str, keep_sections: bool, headers: &mut Headers) -> String {
    static NON_TEXT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"!\[[^\]\n]*\]\([^)\n]*\)|\]\((?:[^()\n]|\([^()\n]*\))*\)|(?i:https?://|www\.)[^\s<>。，！？、；]+",
        ).unwrap()
    });
    let before = headers.removed;
    let mut body = String::new();
    for line in text.split_inclusive('\n') {
        if let Some(value) = line.strip_prefix("[Source: ") {
            let end = value.trim_end().strip_suffix(']');
            if let Some((_, title)) = end.and_then(|v| v.split_once(" | Title: ")) {
                headers.removed += 1;
                if let Some((_, section)) = title.split_once(" | Section: ") {
                    headers.with_section += 1;
                    if keep_sections {
                        body.push_str(section);
                    }
                }
                body.push('\n');
                continue;
            }
            // A cutoff can leave a partial header. Do not consume a later
            // line of prose in search of a closing bracket.
            headers.unparsed += 1;
        }
        body.push_str(line);
    }
    headers.affected_pages += usize::from(headers.removed > before);
    match NON_TEXT.replace_all(
        &body,
        |c: &regex::Captures<'_>| {
            if c[0].starts_with("](") { "] " } else { " " }
        },
    ) {
        std::borrow::Cow::Borrowed(_) => body,
        std::borrow::Cow::Owned(clean) => clean,
    }
}

#[derive(Default, serde::Serialize)]
struct Counts {
    queries: usize,
    page_candidate: usize,
    page_only: usize,
    any_candidate: usize,
    gained: usize,
    lost: usize,
}

impl Counts {
    fn add(&mut self, preview: bool, page: bool, filtered: bool) {
        self.queries += 1;
        self.page_candidate += usize::from(filtered);
        self.page_only += usize::from(filtered && !preview);
        self.any_candidate += usize::from(preview || filtered);
        // Keep both directions. Removing text can bring two matches closer.
        self.gained += usize::from(!preview && !page && filtered);
        self.lost += usize::from(!preview && page && !filtered);
    }
}

pub(super) fn report(
    rows: &[Value],
    qs: &HashMap<String, Query>,
    previews: &Value,
    pages: &Value,
) -> Result<Value> {
    let mut headers = Headers::default();
    let mut filtered = Vec::with_capacity(rows.len());
    let mut sections = Vec::with_capacity(rows.len());
    for r in rows {
        let mut cleaned = Vec::new();
        let mut headings = Vec::new();
        for p in r["fetched"].as_array().context("missing inline pages")? {
            let text = p["text"].as_str().context("missing inline page content")?;
            let n = headers.with_section;
            let body = strip(text, false, &mut headers);
            let section = if n == headers.with_section {
                body.clone()
            } else {
                strip(text, true, &mut Headers::default())
            };
            cleaned.push(json!({"url":p["url"],"text":body}));
            headings.push(json!({"url":p["url"],"text":section}));
        }
        let view = |v: Vec<Value>| json!({"qid":r["qid"],"engine":r["engine"],"fetched":v});
        filtered.push(view(cleaned));
        sections.push(view(headings));
    }
    let prose = audit(&filtered, qs)["cases"].take();
    let headings = audit(&sections, qs)["cases"].take();
    let mut all = Counts::default();
    let mut keeping_sections = Counts::default();
    let mut by_language = BTreeMap::<&str, Counts>::new();
    for (i, r) in rows.iter().enumerate() {
        let q = &qs[r["qid"].as_str().context("missing question ID")?];
        ensure!(
            prose[i]["qid"] == q.id && headings[i]["qid"] == q.id,
            "incomplete page diagnostic"
        );
        let preview = previews[i]["status"] == "candidate";
        let page = pages[i]["status"] == "candidate";
        let candidate = prose[i]["status"] == "candidate";
        all.add(preview, page, candidate);
        by_language
            .entry(&q.lang)
            .or_default()
            .add(preview, page, candidate);
        keeping_sections.add(preview, page, headings[i]["status"] == "candidate");
    }
    Ok(
        json!({"all":all,"by_language":by_language,"headers":headers,"keeping_section_text":keeping_sections}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strip_preserves_prose_after_an_unclosed_header_or_url() {
        let text = "[Source: x | Title: cut\nkeep this [2]\nhttps://ex.org/path。次の文\n[Source: x | Title: X | Section: Detail]\r\n[Answer](https://ex.org/a_(b))";
        let mut h = Headers::default();
        let body = strip(text, false, &mut h);
        assert!(body.contains("keep this [2]"));
        assert!(body.contains("。次の文"));
        assert!(body.contains("[Answer]"));
        assert!(!body.contains("Detail") && !body.contains("https://"));
        assert_eq!(
            (h.removed, h.affected_pages, h.with_section, h.unparsed),
            (1, 1, 1, 1)
        );
        assert!(strip(text, true, &mut Headers::default()).contains("Detail"));
    }

    #[test]
    fn preview_wins_and_removal_can_also_create_a_candidate() {
        let mut change = Counts::default();
        change.add(true, true, false);
        change.add(false, false, true);
        assert_eq!(
            (change.any_candidate, change.gained, change.lost),
            (2, 1, 0)
        );
    }
}
