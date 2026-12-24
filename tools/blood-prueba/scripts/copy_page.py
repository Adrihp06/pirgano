"""Copy the functions of pirgano-fetch that this route uses into fase2/rust/src/page.rs: copy_page.py REPO"""
import re, sys
root = sys.argv[1]
src = {n: open(f"{root}/crates/pirgano-fetch/src/{n}.rs").read().split("\n#[cfg(test)]")[0] for n in ("extract", "fetcher", "markdown")}
PICK = {
    "extract": """CSS_COMMENT_RE NOISE_ATTR_RE BASE64_MD_IMG_RE MULTI_NL_RE WIKI_EDIT_RE WIKI_CITE_RE SPANS MAX_DEPTH sanitize_hidden_html
parse_page visible_dom limit_spans remove_hidden element_is_non_rendered element_is_hidden style_hides_element css_number css_length_is_zero
LENGTH_UNITS DISPLAY_UTILITIES element_has_hidden_class screen_utility element_is_noise normalize_whitespace""".split(),
    "fetcher": "decode_text charset_param meta_charset html_attribute".split(),
    "markdown": """CELL_LINE repeat_limit charge MAX_REPEATED MAX_TITLE Cell Placed Line lines write_table cell_text html_converter
html_table push_visible_text is_cell is_layout""".split(),
}
out = ["""//! The functions of `pirgano-fetch` this route needs, copied by copy_page.py. Do not edit.
#![allow(dead_code)]

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8, WINDOWS_1252, X_USER_DEFINED};
use htmd::element_handler::{Context, Element as HtmdElement, Handlers};
use htmd::node::Node;
use regex::Regex;
use scraper::node::Element;
use scraper::{Html, Selector};
use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
"""]


def take(text, name):
    """Every top-level item called `name`, with its comments and attributes."""
    lines, found = text.split("\n"), []
    head = re.compile(r"(?:pub(?:\(crate\))? )?(?:static|const|fn|struct|type|impl) %s\b" % name)
    for n, line in enumerate(lines):
        if not head.match(line):
            continue
        start = n
        while lines[start - 1].startswith(("///", "#[")):
            start -= 1
        end = n
        if not line.endswith(";"):
            end = next(k for k in range(n + 1, len(lines)) if lines[k][:1] in "})]" and lines[k] and not lines[k].endswith("{") or lines[k].startswith("    ") and line.endswith("=") and lines[k].endswith(";"))
        found.append("\n".join(lines[start:end + 1]))
    return found


for name, wanted in PICK.items():
    for w in wanted:
        found = take(src[name], w)
        assert found, (name, w)
        for text in found:
            if name == "markdown":
                text = text.replace("table: &Element|", "table: &HtmdElement|")
            out.append(text)
text = "\n\n".join(out).replace("pub(crate)", "pub")
text = re.sub(r"(?m)^fn (decode_text|charset_param)", r"pub fn \1", text)
text += '''

pub struct Page {
    pub title: String,
    pub markdown: String,
}

/// `extract_by_css_selector` of Pírgano without what this route does not return.
pub fn read_page(html: &str, selector: &str) -> Option<Page> {
    let cleaned_html = sanitize_hidden_html(html);
    let sel = Selector::parse(selector).ok()?;
    let doc = Html::parse_document(&cleaned_html);
    let title = Selector::parse("title")
        .ok()
        .and_then(|ts| doc.select(&ts).next())
        .map(|el| el.text().collect::<String>().trim().to_string())
        .unwrap_or_default();
    let mut parts = Vec::new();
    let converter = html_converter(&cleaned_html);
    let (mut matched, mut repeated) = (HashSet::new(), 0);
    for el in doc.select(&sel) {
        matched.insert(el.id());
        if el.ancestors().any(|a| matched.contains(&a.id())) {
            if repeated <= repeat_limit(&cleaned_html) {
                repeated += el.html().len();
            }
            if repeated > repeat_limit(&cleaned_html) {
                continue;
            }
        }
        let fragment = converter
            .convert(el.html().as_str())
            .unwrap_or_else(|_| el.text().collect::<Vec<_>>().join(" "));
        let norm = normalize_whitespace(&fragment);
        if !norm.is_empty() {
            parts.push(norm);
        }
    }
    let markdown = normalize_whitespace(&parts.join("\\n\\n")).replace(CELL_LINE, " ");
    Some(Page { title, markdown })
}
'''
open(f"{root}/tools/blood-prueba/fase2/rust/src/page.rs", "w").write(text)
