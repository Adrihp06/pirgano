//! Parsing pages so that the time to read them grows with their size.
//!
//! `html5ever` and `rs-trafilatura` have loops inside loops that ordinary pages never notice: over
//! the attributes of a tag, over the open elements, over the ancestors of each node, over its
//! children and over the blanks after each empty element. The limits here are several times what
//! real pages need.

use html5ever::TokenizerResult;
use html5ever::buffer_queue::BufferQueue;
use html5ever::tokenizer::{TagKind, Token, TokenSink, TokenSinkResult, Tokenizer};
use html5ever::tree_builder::{TreeBuilder, TreeSink};
use html5ever::{QualName, local_name, ns};
use scraper::node::Element;
use scraper::{Html, HtmlTreeSink, Node};
use std::borrow::Cow;

/// Deepest element kept in place. The extractors recurse once or more per level, and a stack
/// overflow ends the process. Chromium stops at the same depth.
const MAX_DEPTH: usize = 512;

/// The extractors read a node again for each of its ancestors. Past this many pairs of them a
/// page is cut at a lower depth, down to [`MIN_DEPTH`]. Pages of 2 MB have a million.
const MAX_ANCESTORS: usize = 4_000_000;
const MIN_DEPTH: usize = 32;

/// Most attributes of a tag.
const MAX_ATTRIBUTES: usize = 1000;

/// Most elements without text in a row. Real pages have fewer than a hundred.
const MAX_BLANKS: usize = 512;

/// Most elements in the same parent. `dom_query` 0.24 compares each child with those before it.
/// Real pages have a few hundred.
pub(crate) const MAX_CHILDREN: usize = 4096;

/// Parse a page, making the nodes that are too deep siblings in document order.
pub(crate) fn parse_page(html: &str) -> Html {
    let mut doc = parse(html);
    let limit = depth_limit(&doc);
    let mut node = doc.tree.root();
    let (mut depth, mut last, mut below) = (0, node.id(), Vec::new());
    let mut nested = false;
    'walk: loop {
        if depth == limit {
            last = node.id();
        } else if depth > limit {
            nested |= depth > limit + 1;
            below.push((last, node.id()));
        }
        if let Some(child) = node.first_child() {
            node = child;
            depth += 1;
            continue;
        }
        while node.next_sibling().is_none() {
            let Some(parent) = node.parent() else {
                break 'walk;
            };
            node = parent;
            depth -= 1;
        }
        node = node.next_sibling().expect("checked above");
    }
    if nested {
        for (parent, id) in below {
            if let Some(mut parent) = doc.tree.get_mut(parent) {
                parent.append_id(id);
            }
        }
    }
    doc
}

fn depth_limit(doc: &Html) -> usize {
    use ego_tree::iter::Edge;
    let (mut depth, mut nodes) = (0, vec![0; MAX_DEPTH + 1]);
    for edge in doc.tree.root().traverse() {
        match edge {
            Edge::Open(_) => {
                nodes[depth.min(MAX_DEPTH)] += 1;
                depth += 1;
            }
            Edge::Close(_) => depth -= 1,
        }
    }
    // One more level gives one more ancestor to every node that is at least as deep.
    let mut deeper: usize = nodes.iter().sum();
    let mut pairs = 0;
    for (level, nodes) in nodes.iter().enumerate() {
        pairs += deeper;
        if pairs > MAX_ANCESTORS {
            return level.max(MIN_DEPTH);
        }
        deeper -= nodes;
    }
    MAX_DEPTH
}

/// Like `Html::parse_document`, in proportion to the page.
pub(crate) fn parse(html: &str) -> Html {
    let html = limit_attributes(html);
    let sink = HtmlTreeSink::new(Html::new_document());
    let sink = Shallow {
        builder: TreeBuilder::new(sink, Default::default()),
        max_nodes: html.len() / 2 + 1024,
    };
    let tokenizer = Tokenizer::new(sink, Default::default());
    let input = BufferQueue::default();
    input.push_back((&*html).into());
    while !matches!(tokenizer.feed(&input), TokenizerResult::Done) {}
    tokenizer.end();
    tokenizer.sink.builder.sink.finish()
}

/// The tree builder searches the open elements for each tag, and opens again in each paragraph
/// the `font` and `b` that the one before left open. This leaves out the tags that are far too
/// deep, and the rest of a page that already has more nodes than its size can explain.
struct Shallow {
    builder: TreeBuilder<ego_tree::NodeId, HtmlTreeSink>,
    max_nodes: usize,
}

impl TokenSink for Shallow {
    type Handle = ego_tree::NodeId;

    fn process_token(&self, token: Token, line: u64) -> TokenSinkResult<Self::Handle> {
        let full = {
            let tree = &self.builder.sink.0.borrow().tree;
            match &token {
                Token::EOFToken => false,
                _ if tree.values().len() > self.max_nodes => true,
                // Their content is not HTML, and the builder has to say so.
                Token::TagToken(tag) if matches!(&*tag.name, "script" | "style") => false,
                Token::TagToken(tag) if tag.kind == TagKind::StartTag => {
                    let last = tree.nodes().next_back();
                    let depth = last.map_or(0, |n| n.ancestors().take(4 * MAX_DEPTH).count());
                    depth == 4 * MAX_DEPTH
                }
                _ => false,
            }
        };
        if full {
            return TokenSinkResult::Continue;
        }
        self.builder.process_token(token, line)
    }

    fn end(&self) {
        self.builder.end();
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.builder
            .adjusted_current_node_present_but_not_in_html_namespace()
    }
}

/// The tokenizer compares each attribute with those before it in the tag. Leaves out the ones
/// after [`MAX_ATTRIBUTES`].
fn limit_attributes(html: &str) -> Cow<'_, str> {
    enum At {
        Space,
        Name,
        AfterName,
        Equals,
        Value,
        Quoted(u8),
    }
    let bytes = html.as_bytes();
    let (mut out, mut copied, mut at) = (String::new(), 0, 0);
    while let Some(start) = html[at..].find('<') {
        let tag = at + start + 1;
        at = tag;
        if html[tag..].starts_with("!--") {
            let rest = &html[tag + 1..];
            let mut ends = rest.match_indices('>');
            let end = ends.find(|(end, _)| {
                let text = &rest[..*end];
                text.ends_with("--") || text.ends_with("--!")
            });
            at = end.map_or(html.len(), |(end, _)| tag + 1 + end);
        }
        if !bytes.get(tag).is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        let (mut state, mut names, mut cut) = (At::Name, 0, None);
        while at < bytes.len() {
            let byte = bytes[at];
            state = match (state, byte) {
                (At::Quoted(quote), _) if byte != quote => At::Quoted(quote),
                (At::Quoted(_), _) => At::Space,
                (_, b'>') => break,
                (At::Equals, b'"' | b'\'') => At::Quoted(byte),
                (At::Name | At::AfterName, b'=') if names > 0 => At::Equals,
                (At::Name | At::AfterName, _) if byte.is_ascii_whitespace() && names > 0 => {
                    At::AfterName
                }
                (At::Equals, _) if byte.is_ascii_whitespace() => At::Equals,
                (At::Equals | At::Value, _) if !byte.is_ascii_whitespace() => At::Value,
                (At::Name, _) if !byte.is_ascii_whitespace() && byte != b'/' => At::Name,
                (_, _) if byte.is_ascii_whitespace() || byte == b'/' => At::Space,
                _ => {
                    names += 1;
                    if names == MAX_ATTRIBUTES + 1 {
                        cut = Some(at);
                    }
                    At::Name
                }
            };
            at += 1;
        }
        if let Some(cut) = cut {
            out.push_str(&html[copied..cut]);
            copied = at;
        }
        // What is inside these is not HTML.
        let name = &html[tag..];
        let raw = ["script", "style", "textarea", "title"];
        let raw = raw.iter().find(|raw| is_tag(name, raw));
        if let Some(raw) = raw {
            let mut ends = html[at..].match_indices("</");
            let end = ends.find(|(end, _)| is_tag(&html[at + end + 2..], raw));
            at = end.map_or(html.len(), |(end, _)| at + end);
        }
    }
    if copied == 0 {
        return html.into();
    }
    out.push_str(&html[copied..]);
    out.into()
}

fn is_tag(html: &str, name: &str) -> bool {
    let html = html.as_bytes();
    html.get(..name.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(name.as_bytes()))
        && html
            .get(name.len())
            .is_none_or(|end| !end.is_ascii_alphanumeric() && *end != b'-')
}

/// rs-trafilatura removes these when they are empty, and looks for text after each one. The
/// blanks of those already removed pile up there, so a row of empty elements costs its square.
const PRUNED: &[&str] = &[
    "article",
    "b",
    "blockquote",
    "dd",
    "div",
    "dt",
    "em",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "i",
    "li",
    "main",
    "p",
    "pre",
    "q",
    "section",
    "span",
    "strong",
];

/// It removes these before, with their text.
const REMOVED: &[&str] = &[
    "applet", "aside", "audio", "blink", "button", "canvas", "datalist", "dialog", "fieldset",
    "figure", "footer", "form", "frameset", "head", "iframe", "ins", "label", "legend", "map",
    "marquee", "math", "menu", "menuitem", "nav", "noscript", "object", "optgroup", "option",
    "output", "picture", "progress", "rp", "rt", "rtc", "script", "select", "style", "svg",
    "textarea", "time", "video",
];

/// What the extractors get: the same text, in a tree that they can read in proportion to its size.
pub(crate) fn readable_html(doc: &mut Html) -> String {
    thin_blanks(doc);
    split_children(doc);
    doc.html()
}

/// Puts the children after each [`MAX_CHILDREN`] in another parent. Lists and tables only take
/// their own elements, so they are split. In the others a `span` changes nothing.
fn split_children(doc: &mut Html) {
    let mut groups = Vec::new();
    for parent in doc.tree.nodes() {
        let Some(el) = parent.value().as_element() else {
            continue;
        };
        let (mut elements, mut group) = (0, Vec::new());
        for child in parent.children() {
            if child.value().is_element() {
                if elements > MAX_CHILDREN && elements % MAX_CHILDREN == 0 {
                    groups.push((parent.id(), el.clone(), std::mem::take(&mut group)));
                }
                elements += 1;
            }
            if elements > MAX_CHILDREN {
                group.push(child.id());
            }
        }
        if !group.is_empty() {
            groups.push((parent.id(), el.clone(), group));
        }
    }
    // The last ones first, as each new parent goes right after the old one.
    for (parent, el, children) in groups.into_iter().rev() {
        let split = SPLIT.contains(&el.name());
        let el = if split {
            el
        } else {
            let name = QualName::new(None, ns!(html), local_name!("span"));
            Element::new(name, Vec::new())
        };
        let group = doc.tree.orphan(Node::Element(el)).id();
        let place = if split { parent } else { children[0] };
        if let Some(mut place) = doc.tree.get_mut(place) {
            if split {
                place.insert_id_after(group);
            } else {
                place.insert_id_before(group);
            }
        }
        if let Some(mut group) = doc.tree.get_mut(group) {
            for child in children {
                group.append_id(child);
            }
        }
    }
}

const SPLIT: &[&str] = &[
    "dl", "ol", "select", "table", "tbody", "tfoot", "thead", "tr", "ul",
];

/// Takes out the elements without text after [`MAX_BLANKS`] in a row, and the blanks between
/// them. Whatever they contain stays.
fn thin_blanks(doc: &mut Html) {
    use ego_tree::iter::Edge;
    let (mut texts, mut row, mut outside) = (0, 0, Vec::new());
    let (mut open, mut blanks, mut wrappers) = (Vec::new(), Vec::new(), Vec::new());
    for edge in doc.tree.root().traverse() {
        let (Edge::Open(node) | Edge::Close(node)) = edge;
        let Some(name) = node.value().as_element().map(|el| el.name()) else {
            if let (Edge::Open(_), Some(text)) = (edge, node.value().as_text()) {
                if !text.trim().is_empty() {
                    (texts, row) = (texts + 1, 0);
                } else if row > MAX_BLANKS {
                    blanks.push(node.id());
                }
            }
            continue;
        };
        // What is inside says nothing of what is around it, and the other way round.
        let apart = REMOVED.contains(&name);
        if let Edge::Open(_) = edge {
            open.push(texts);
            if apart {
                outside.push(std::mem::take(&mut row));
            }
            continue;
        }
        let before = open.pop().unwrap_or_default();
        if apart {
            (texts, row) = (before, outside.pop().unwrap_or_default());
        } else if before == texts && PRUNED.contains(&name) {
            row += 1;
            if row > MAX_BLANKS {
                wrappers.push(node.id());
            }
        }
    }
    for id in blanks {
        if let Some(mut node) = doc.tree.get_mut(id) {
            node.detach();
        }
    }
    for id in wrappers {
        while let Some(child) = doc.tree.get(id).and_then(|n| Some(n.first_child()?.id())) {
            if let Some(mut node) = doc.tree.get_mut(id) {
                node.insert_id_before(child);
            }
        }
        if let Some(mut node) = doc.tree.get_mut(id) {
            node.detach();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ego_tree::iter::Edge;

    /// Pages that once cost the square of their size.
    pub(crate) fn costly_pages(size: usize) -> Vec<(&'static str, String)> {
        let shapes = [
            ("blanks", "", "<p></p>\n"),
            ("minified blanks", "", "<p></p>"),
            ("nested blanks", "", "<div><span></span>\n</div>"),
            (
                "blanks with images",
                "",
                "<p><img src=a></p> <button>b</button>",
            ),
            ("blank items", "<ul>", "<li></li>\n"),
            ("open blocks", "", "<div>"),
            ("open blocks with text", "", "<section>a "),
            ("open marks", "", "<b><i>"),
            ("deep paragraphs", &"<div>".repeat(480), "<p>a</p>"),
            ("items", "<ul>", "<li>a</li>"),
            ("rows", "<table>", "<tr><td>a</td></tr>"),
            ("cells", "<table><tr>", "<td>a</td>"),
            ("lines", "<p>", "a<br>"),
        ];
        let words = "<p>Some ordinary words about the museum.</p>".repeat(20);
        let page = |(name, start, piece): (_, &str, &str)| {
            let body = piece.repeat(size / piece.len());
            (name, format!("<body>{words}{start}{body}"))
        };
        shapes.into_iter().map(page).collect()
    }

    fn visible(doc: &Html) -> String {
        let text: String = doc.root_element().text().collect();
        text.split_whitespace().collect()
    }

    /// The loops of the libraries go over these, so their time grows with the page.
    #[test]
    fn the_extractors_get_a_tree_with_limits() {
        for (name, html) in costly_pages(128 << 10) {
            let mut doc = parse_page(&html);
            let text = visible(&doc);
            readable_html(&mut doc);
            assert_eq!(visible(&doc), text, "{name}");

            let (mut depth, mut nodes, mut pairs, mut row) = (0, 0, 0, 0);
            for edge in doc.tree.root().traverse() {
                let Edge::Open(node) = edge else {
                    depth -= 1;
                    continue;
                };
                (depth, nodes, pairs) = (depth + 1, nodes + 1, pairs + depth);
                let children = node.children().filter(|child| child.value().is_element());
                assert!(children.count() <= MAX_CHILDREN + 100, "{name}");
                if let Some(text) = node.value().as_text() {
                    row = if text.trim().is_empty() { row + 1 } else { 0 };
                    assert!(row <= 2 * MAX_BLANKS, "{name}");
                }
            }
            assert!(
                pairs <= MAX_ANCESTORS + nodes * (MIN_DEPTH + 3),
                "{name}: {pairs}"
            );
        }
    }

    #[test]
    fn ordinary_pages_are_not_changed() {
        let menu = "<li><a>item</a></li>\n".repeat(2 * MAX_BLANKS);
        let html = format!(
            "<!-- <a \" --><title>a <b </title><div data-x='{}' title=\"a > b\">{}</div><nav>{menu}</nav><ul>{}</ul>",
            "a b=c ".repeat(5000),
            "<p></p>\n".repeat(MAX_BLANKS - 1),
            "<li>item</li>".repeat(MAX_CHILDREN)
        );
        let mut doc = parse_page(&html);
        assert!(readable_html(&mut doc) == Html::parse_document(&html).html());
    }

    #[test]
    fn groups_keep_the_order() {
        for (parent, child) in [("ul", "li"), ("main", "p")] {
            let items: Vec<_> = (0..3 * MAX_CHILDREN + 5).map(|i| i.to_string()).collect();
            let html: String = items
                .iter()
                .map(|i| format!("<{child}>{i}</{child}> "))
                .collect();
            let mut doc = parse_page(&format!("<{parent}>{html}</{parent}>"));
            // The parser of the libraries has to read the same.
            let doc = Html::parse_document(&readable_html(&mut doc));
            let text: String = doc.root_element().text().collect();
            assert!(text.split_whitespace().eq(items.iter()), "{parent}");
        }
    }

    #[test]
    fn tags_keep_their_first_attributes() {
        let many: String = (0..3000).map(|i| format!(" a{i} = \"{i} >\"")).collect();
        for before in [
            "",
            "<!--> ",
            "<!-- <a b=\"--> ",
            "<script>'<a b=\"'</script>",
        ] {
            let html = format!("{before}<p{many}>text</p><p id=b>more</p>");
            let doc = parse_page(&html);
            let paragraphs = || doc.tree.nodes().filter_map(|n| n.value().as_element());
            let mut paragraphs = paragraphs().filter(|el| el.name() == "p");
            let first = paragraphs.next().unwrap();
            assert_eq!(first.attrs().count(), MAX_ATTRIBUTES, "{before}");
            assert_eq!(first.attr("a999"), Some("999 >"));
            assert_eq!(paragraphs.next().unwrap().attr("id"), Some("b"));
            assert!(visible(&doc).ends_with("textmore"));
        }
    }

    /// Each paragraph opens again the marks that the first one left open.
    #[test]
    fn a_page_does_not_have_many_more_nodes_than_text() {
        let marks: String = (0..400).map(|i| format!("<font color={i}>")).collect();
        let html = format!("<p>{marks}</p>{}", "<p>x</p>".repeat(20_000));
        assert!(parse_page(&html).tree.values().len() < html.len());
    }

    #[test]
    fn deep_nodes_become_siblings_in_document_order() {
        let depth = |doc: &Html| {
            let nodes = doc.tree.root().descendants();
            nodes.map(|node| node.ancestors().count()).max().unwrap()
        };
        let text = |doc: &Html| doc.root_element().text().collect::<String>();
        let nested = |n: usize| {
            let open: String = (0..n).map(|i| format!("<div>{i} ")).collect();
            format!("{open}<p>end</p>{}<p>after</p>", "</div>tail ".repeat(n))
        };
        let page = nested(MAX_DEPTH - 10);
        assert_eq!(parse_page(&page).html(), Html::parse_document(&page).html());
        let page = nested(3 * MAX_DEPTH);
        let (cut, whole) = (parse_page(&page), Html::parse_document(&page));
        assert_eq!(depth(&cut), MAX_DEPTH + 1);
        assert_eq!(text(&cut), text(&whole));
        assert!(depth(&Html::parse_document(&cut.html())) <= MAX_DEPTH + 1);
    }
}
