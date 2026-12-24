//! The Blood reader translated to Rust: same design, other language.
pub mod base;
pub mod reader;

use crate::page::Page;
use base::{Bytes, S};
use std::hash::{BuildHasher, RandomState};
use std::sync::LazyLock;

static RULES: LazyLock<reader::Rules> = LazyLock::new(reader::Rules::new);
static SEED: LazyLock<u64> = LazyLock::new(|| RandomState::new().hash_one(1));

fn text(b: Bytes) -> String {
    String::from_utf8(b.0).unwrap_or_default()
}

pub fn read_page(html: &str, selector: &str) -> Option<Page> {
    let p = reader::read_page(S(html.as_bytes()), S(selector.as_bytes()), &RULES, *SEED);
    Some(Page { title: text(p.title), markdown: text(p.markdown) })
}

pub fn sanitize_hidden_html(html: &str) -> String {
    text(reader::visible_html(S(html.as_bytes()), &RULES, &mut reader::Names::new(*SEED)))
}
