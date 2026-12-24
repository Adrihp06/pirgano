//! The functions of `pirgano-fetch` this route needs, copied by copy_page.py. Do not edit.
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


static CSS_COMMENT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/").unwrap());

static NOISE_ATTR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:cookie[-_]?(?:banner|consent|notice|bar|modal|popup)|gdpr[-_]?(?:banner|consent|notice|modal)|(?:lang|language)[-_]?(?:selector|switcher|picker)|social[-_]?(?:share|links|icons|buttons)|breadcrumbs?|newsletter[-_]?(?:popup|modal|overlay)|cmp[-_]?banner|onetrust|cybotcookiebot)",
    )
    .unwrap()
});

static BASE64_MD_IMG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!\[[^\]]*\]\(data:image/[^)]+\)").unwrap());

static MULTI_NL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap());

static WIKI_EDIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\\?\[(?:\[(?:edit|editar)\]\([^)]+\)|(?:edit|editar))\\?\]\s*").unwrap()
});

static WIKI_CITE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\?\[\[\d+\]\(#cite_note-[^)]+\)\\?\]").unwrap());

static SPANS: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("[colspan], [rowspan]").unwrap());

/// Deepest element kept in place. The extractors recurse once or more per level, and a stack
/// overflow ends the process. Chromium stops at the same depth.
const MAX_DEPTH: usize = 512;

/// Strip hidden elements, HTML comments, and cookie/modal/language-selector noise.
///
/// Hidden state is decided on the parsed DOM (attributes and inline styles), never by
/// substring-matching class names, so utility classes such as `overflow-hidden` survive.
pub fn sanitize_hidden_html(html: &str) -> String {
    visible_dom(html).html()
}

/// Parse a page, making the nodes below [`MAX_DEPTH`] siblings in document order.
fn parse_page(html: &str) -> Html {
    let mut doc = Html::parse_document(html);
    let mut node = doc.tree.root();
    let (mut depth, mut last, mut below) = (0, node.id(), Vec::new());
    let mut nested = false;
    'walk: loop {
        if depth == MAX_DEPTH {
            last = node.id();
        } else if depth > MAX_DEPTH {
            nested |= depth > MAX_DEPTH + 1;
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

/// Parse once for downstream CSS extraction without exposing hidden descendants.
pub fn visible_dom(html: &str) -> Html {
    let mut doc = parse_page(html);
    remove_hidden(&mut doc);
    doc
}

/// rs-trafilatura reserves memory for each column that a cell spans and repeats its text in all
/// of them and in the rows below. Cells that ask for too much span one.
fn limit_spans(doc: &mut Html) {
    // The most that a browser accepts.
    const MAX_COLUMNS: usize = 1000;
    let mut repeats: usize = 4 << 20;
    let mut spans = Vec::new();
    for cell in doc.select(&SPANS) {
        let span = |name| cell.attr(name).and_then(|v| v.trim().parse::<usize>().ok());
        let columns = span("colspan").unwrap_or(1).max(1);
        if columns > MAX_COLUMNS {
            spans.push((cell.id(), 1, 1));
            continue;
        }
        let mut rows = span("rowspan").unwrap_or(1);
        // A cell ends with its `thead`, `tbody` or `tfoot`, and 0 stands for that.
        if rows != 1
            && let Some(tr) = cell.parent()
        {
            let below = tr.next_siblings().filter(|n| n.value().is_element());
            // Enough to see that it is too much.
            let limit = if rows == 0 { usize::MAX } else { rows - 1 };
            rows = 1 + below.take(limit.min(repeats + 1)).count();
        }
        let copies = columns.saturating_mul(rows) - 1;
        let mut size = copies;
        let fits = size <= repeats
            && cell.text().all(|text| {
                size += text.len() * copies;
                size <= repeats
            });
        if fits {
            repeats -= size;
            spans.push((cell.id(), columns, rows));
        } else {
            repeats = 0;
            spans.push((cell.id(), 1, 1));
        }
    }
    for (id, columns, rows) in spans {
        if let Some(mut node) = doc.tree.get_mut(id)
            && let scraper::Node::Element(cell) = node.value()
        {
            for (name, value) in cell.attrs.iter_mut() {
                match &*name.local {
                    "colspan" => *value = columns.to_string().into(),
                    "rowspan" => *value = rows.to_string().into(),
                    _ => {}
                }
            }
        }
    }
}

/// Every reader of a page goes through here, so this limits the spans too.
fn remove_hidden(doc: &mut Html) {
    let mut drop_ids = Vec::new();
    for node in doc.tree.nodes() {
        let value = node.value();
        if value.is_comment() {
            drop_ids.push(node.id());
        } else if let Some(el) = value.as_element() {
            if element_is_non_rendered(el) || element_is_hidden(el) || element_is_noise(el) {
                drop_ids.push(node.id());
            }
        }
    }
    // Html::select iterates arena nodes, including children of detached roots.
    // Detach every descendant too, without iterating nested subtrees repeatedly.
    let mut pending = drop_ids;
    while let Some(id) = pending.pop() {
        if let Some(node) = doc.tree.get(id) {
            pending.extend(node.children().map(|child| child.id()));
        }
        if let Some(mut node) = doc.tree.get_mut(id) {
            node.detach();
        }
    }
    limit_spans(doc);
}

fn element_is_non_rendered(el: &Element) -> bool {
    matches!(el.name(), "template")
        || (el.name() == "dialog" && el.attr("open").is_none())
        || (el.name() == "input"
            && el
                .attr("type")
                .is_some_and(|value| value.trim().eq_ignore_ascii_case("hidden")))
}

fn element_is_hidden(el: &Element) -> bool {
    if el.attr("hidden").is_some()
        || el
            .attr("aria-hidden")
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"))
        || el.attr("style").is_some_and(style_hides_element)
    {
        return true;
    }
    element_has_hidden_class(el)
}

fn style_hides_element(style: &str) -> bool {
    let without_comments = CSS_COMMENT_RE.replace_all(style, " ");
    for declaration in without_comments.split(';') {
        let Some((property, value)) = declaration.split_once(':') else {
            continue;
        };
        let property = property.trim().to_ascii_lowercase();
        let value = value.trim().to_ascii_lowercase();
        let value = value
            .strip_suffix("!important")
            .unwrap_or(value.as_str())
            .trim();
        let hidden = match property.as_str() {
            "display" => value == "none",
            "visibility" => matches!(value, "hidden" | "collapse"),
            "opacity" => css_number(value).is_some_and(|number| number <= 0.0),
            "font-size" => css_length_is_zero(value),
            _ => false,
        };
        if hidden {
            return true;
        }
    }
    false
}

fn css_number(value: &str) -> Option<f64> {
    let number = value.strip_suffix('%').unwrap_or(value);
    number.trim().parse::<f64>().ok()
}

fn css_length_is_zero(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0;
    if matches!(bytes.first().copied(), Some(b'+' | b'-')) {
        index += 1;
    }
    let mut digits = false;
    while matches!(bytes.get(index).copied(), Some(b'0'..=b'9')) {
        index += 1;
        digits = true;
    }
    if matches!(bytes.get(index).copied(), Some(b'.')) {
        index += 1;
        while matches!(bytes.get(index).copied(), Some(b'0'..=b'9')) {
            index += 1;
            digits = true;
        }
    }
    if !digits {
        return false;
    }
    if matches!(bytes.get(index).copied(), Some(b'e' | b'E')) {
        let mut exponent_end = index + 1;
        if matches!(bytes.get(exponent_end).copied(), Some(b'+' | b'-')) {
            exponent_end += 1;
        }
        let exponent_start = exponent_end;
        while matches!(bytes.get(exponent_end).copied(), Some(b'0'..=b'9')) {
            exponent_end += 1;
        }
        if exponent_end > exponent_start {
            index = exponent_end;
        }
    }
    let (number, unit) = value.split_at(index);
    number.parse::<f64>().is_ok_and(|number| number == 0.0) && LENGTH_UNITS.contains(&unit)
}

const LENGTH_UNITS: &[&str] = &[
    "", "px", "pt", "pc", "em", "rem", "ex", "ch", "vh", "vw", "vmin", "vmax", "cm", "mm", "in",
    "q", "lh", "rlh", "vi", "vb", "dvh", "dvw", "dvmin", "dvmax", "svh", "svw", "svmin", "svmax",
    "lvh", "lvw", "lvmin", "lvmax", "cqw", "cqh", "cqi", "cqb", "cqmin", "cqmax", "%",
];

const DISPLAY_UTILITIES: &[&str] = &[
    "block",
    "inline",
    "inline-block",
    "flex",
    "inline-flex",
    "grid",
    "inline-grid",
    "table",
    "table-row",
    "table-cell",
    "flow-root",
    "contents",
    "list-item",
];

fn element_has_hidden_class(el: &Element) -> bool {
    let Some(class) = el.attr("class") else {
        return false;
    };
    let mut display_hidden = false;
    let mut visibility_hidden = false;
    let mut accessibility_hidden = false;
    let mut display_override = false;
    let mut visibility_override = false;
    let mut accessibility_override = false;
    for token in class.split_ascii_whitespace() {
        let token = token.to_ascii_lowercase();
        if matches!(token.as_str(), "hidden" | "d-none") {
            display_hidden = true;
        } else if token == "invisible" {
            visibility_hidden = true;
        } else if matches!(
            token.as_str(),
            "sr-only" | "visually-hidden" | "visuallyhidden"
        ) {
            accessibility_hidden = true;
        }
        match screen_utility(&token) {
            Some(utility) if DISPLAY_UTILITIES.contains(&utility) => display_override = true,
            Some("visible") => visibility_override = true,
            Some("not-sr-only") => accessibility_override = true,
            _ => {}
        }
    }
    (display_hidden && !display_override)
        || (visibility_hidden && !visibility_override)
        || (accessibility_hidden && !accessibility_override)
}

/// Resolve the utility part of a class token that applies to screen media.
fn screen_utility(token: &str) -> Option<&str> {
    if let Some((variant, utility)) = token.rsplit_once(':') {
        if variant.split(':').any(|part| part == "print") {
            return None;
        }
        return Some(utility);
    }
    if let Some(rest) = token.strip_prefix("d-") {
        if rest.starts_with("print-") {
            return None;
        }
        return Some(match rest.split_once('-') {
            Some((breakpoint, utility))
                if matches!(breakpoint, "sm" | "md" | "lg" | "xl" | "xxl") =>
            {
                utility
            }
            _ => rest,
        });
    }
    Some(token)
}

fn element_is_noise(el: &Element) -> bool {
    if !matches!(
        el.name(),
        "div" | "section" | "aside" | "nav" | "footer" | "header"
    ) {
        return false;
    }
    if el
        .attr("role")
        .is_some_and(|role| role.trim().eq_ignore_ascii_case("dialog"))
        || el
            .attr("aria-modal")
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"))
    {
        return true;
    }
    ["id", "class"].into_iter().any(|attr| {
        el.attr(attr)
            .is_some_and(|value| NOISE_ATTR_RE.is_match(value))
    })
}

fn normalize_whitespace(s: &str) -> String {
    let no_b64 = BASE64_MD_IMG_RE.replace_all(s, "");
    let no_edit = WIKI_EDIT_RE.replace_all(&no_b64, "");
    let no_cite = WIKI_CITE_RE.replace_all(&no_edit, "");
    let trimmed = no_cite.trim();
    MULTI_NL_RE.replace_all(trimmed, "\n\n").into_owned()
}

/// Decode text as a browser would: BOM, then the HTTP charset, then `<meta>` for HTML.
/// Without a declaration it is UTF-8, or windows-1252 if it does not look like UTF-8.
pub fn decode_text<'a>(body: &'a [u8], content_type: &str) -> Cow<'a, str> {
    if let Some((encoding, bom)) = Encoding::for_bom(body) {
        return encoding.decode_without_bom_handling(&body[bom..]).0;
    }
    let content_type = content_type.to_ascii_lowercase();
    let is_html = content_type.is_empty() || content_type.contains("html");
    let declared = charset_param(content_type.as_bytes())
        .or_else(|| is_html.then(|| meta_charset(body)).flatten());
    if let Some(encoding) = declared {
        return encoding.decode_without_bom_handling(body).0;
    }
    let utf8 = String::from_utf8_lossy(body);
    if let Cow::Owned(text) = &utf8 {
        // A few stray bytes in UTF-8 text must not turn every accent into mojibake.
        let bad = text.matches('\u{fffd}').count();
        let non_ascii = text.chars().filter(|c| !c.is_ascii()).count();
        if non_ascii - bad <= bad {
            return WINDOWS_1252.decode_without_bom_handling(body).0;
        }
    }
    utf8
}

/// The `charset` parameter of a `Content-Type` value.
pub fn charset_param(content_type: &[u8]) -> Option<&'static Encoding> {
    content_type.split(|&b| b == b';').find_map(|param| {
        let eq = param.iter().position(|&b| b == b'=')?;
        if !param[..eq].trim_ascii().eq_ignore_ascii_case(b"charset") {
            return None;
        }
        let label = param[eq + 1..].trim_ascii();
        let quoted = |b: &u8| matches!(b, b'"' | b'\'');
        let label = label.strip_prefix(b"\"").unwrap_or(label);
        let end = label.iter().position(quoted).unwrap_or(label.len());
        Encoding::for_label(&label[..end])
    })
}

/// Find `<meta charset>` or its `http-equiv` form near the start, ignoring comments.
fn meta_charset(body: &[u8]) -> Option<&'static Encoding> {
    let mut rest = &body[..body.len().min(4_096)];
    while let Some(start) = rest.iter().position(|&b| b == b'<') {
        rest = &rest[start + 1..];
        if let Some(comment) = rest.strip_prefix(b"!--") {
            let end = comment.windows(3).position(|w| w == b"-->")?;
            rest = &comment[end + 3..];
            continue;
        }
        if !rest.first().is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        let len = rest
            .iter()
            .position(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'))
            .unwrap_or(rest.len());
        let is_meta = rest[..len].eq_ignore_ascii_case(b"meta");
        rest = &rest[len..];
        let (mut direct, mut content, mut pragma) = (None, None, false);
        while let Some((name, value, tail)) = html_attribute(rest) {
            rest = tail;
            if name.eq_ignore_ascii_case(b"charset") {
                direct = Encoding::for_label(value);
            } else if name.eq_ignore_ascii_case(b"content") {
                content = charset_param(value);
            } else if name.eq_ignore_ascii_case(b"http-equiv") {
                pragma = value.eq_ignore_ascii_case(b"content-type");
            }
        }
        if let Some(found) = direct.or(content.filter(|_| pragma))
            && is_meta
        {
            // An ASCII-readable declaration cannot really be UTF-16 (HTML standard).
            return Some(if found == UTF_16LE || found == UTF_16BE {
                UTF_8
            } else if found == X_USER_DEFINED {
                WINDOWS_1252
            } else {
                found
            });
        }
    }
    None
}

/// Split the next attribute off the inside of a tag: `(name, value, rest)`.
fn html_attribute(mut tag: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    while tag
        .first()
        .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/')
    {
        tag = &tag[1..];
    }
    if tag.first().is_none_or(|&b| b == b'>') {
        return None;
    }
    let len = tag[1..]
        .iter()
        .position(|b| b.is_ascii_whitespace() || matches!(b, b'=' | b'>' | b'/'))
        .map_or(tag.len(), |i| i + 1);
    let (name, rest) = tag.split_at(len);
    let rest = rest.trim_ascii_start();
    let Some(value) = rest.strip_prefix(b"=") else {
        return Some((name, b"", rest));
    };
    let value = value.trim_ascii_start();
    if let Some(&quote @ (b'"' | b'\'')) = value.first() {
        let end = value[1..].iter().position(|&b| b == quote)? + 1;
        return Some((name, &value[1..end], &value[end + 1..]));
    }
    let len = value
        .iter()
        .position(|b| b.is_ascii_whitespace() || *b == b'>')
        .unwrap_or(value.len());
    Some((name, &value[..len], &value[len..]))
}

/// Takes the place of a line ending inside a table cell, which would end its row. Unicode keeps it
/// out of any text, so the rest of the page does not change when it is taken out.
pub const CELL_LINE: char = '\u{FDD0}';

/// How much HTML may be written more than once. A row also holds the cells of the tables inside
/// it, so nested tables repeat their text once per level. Past this, a table is plain text of
/// the cell it is in. Merged cells have as much again.
pub fn repeat_limit(html: &str) -> usize {
    8 * html.len() + (1 << 20)
}

/// Takes `size` from the limit, or nothing if it does not fit. Whatever may outgrow the page asks
/// here before it is reserved.
fn charge(repeats: &mut usize, size: usize) -> bool {
    let left = repeats.checked_sub(size);
    *repeats = left.unwrap_or(*repeats);
    left.is_some()
}

/// Longer texts are notes and not data. They are not repeated.
const MAX_REPEATED: usize = 300;

/// A cell alone in its row is a title or a note. Longer ones are not repeated.
const MAX_TITLE: usize = 60;

struct Cell {
    text: String,
    /// What the other cells it covers say when `text` is too long to repeat.
    summary: String,
    align: String,
    columns: usize,
    rows: usize,
}

impl Cell {
    fn new<S: AsRef<str>>(text: String, attr: impl Fn(&str) -> Option<S>) -> Self {
        let span = |name| {
            let value = attr(name).and_then(|value| value.as_ref().trim().parse().ok());
            value.unwrap_or(1).max(1)
        };
        Cell {
            text,
            summary: String::new(),
            columns: span("colspan"),
            rows: span("rowspan"),
            align: attr("align").map_or(String::new(), |align| align.as_ref().to_lowercase()),
        }
    }

    fn is_long(&self) -> bool {
        self.text.chars().nth(MAX_REPEATED).is_some()
    }

    fn copy(&self) -> &str {
        if self.is_long() {
            &self.summary
        } else {
            &self.text
        }
    }
}

/// A cell in one of the rows it covers.
#[derive(Clone, Copy)]
struct Placed<'a> {
    cell: &'a Cell,
    start: usize,
    end: usize,
    /// The row where it starts.
    row: usize,
}

/// The text and `align` of each column of a row.
type Line<'a> = Vec<(&'a str, &'a str)>;

/// Puts every cell under its column, as browsers do, and writes a merged cell in all the columns
/// and rows it covers: "closed" for Monday and Tuesday must not leave Tuesday empty. Columns
/// where no cell starts say nothing new and are left out. Rows without cells have no line.
fn lines<'a>(rows: &'a [Vec<Cell>], repeats: &mut usize) -> Vec<Line<'a>> {
    let unmerged = || {
        let line = |row: &'a Vec<Cell>| row.iter().map(|c| (&*c.text, &*c.align)).collect();
        rows.iter().map(line).collect()
    };
    let mut placed: Vec<Vec<Placed>> = Vec::new();
    let mut starts = Vec::new();
    for (y, cells) in rows.iter().enumerate() {
        let last = placed.last().map_or(&[][..], |row| row);
        let above = last.iter().filter(|p| p.row + p.cell.rows > y);
        let copies = above.clone().count();
        if !charge(repeats, copies * size_of::<Placed>()) {
            return unmerged();
        }
        let mut above = above.copied().peekable();
        let (mut row, mut x) = (Vec::with_capacity(cells.len() + copies), 0);
        for cell in cells {
            while let Some(p) = above.next_if(|p| p.start <= x) {
                x = x.max(p.end);
                row.push(p);
            }
            let free = above.peek().map_or(usize::MAX, |p| p.start);
            let end = x.saturating_add(cell.columns).min(free);
            starts.push(x);
            row.push(Placed {
                cell,
                start: x,
                end,
                row: y,
            });
            x = end;
        }
        row.extend(above);
        placed.push(row);
    }
    starts.sort_unstable();
    starts.dedup();
    let column = |x| starts.partition_point(|start| *start < x);

    let is_title = |row: &[Placed]| {
        matches!(row, [p] if column(p.end) - column(p.start) == starts.len()
            && p.cell.text.chars().nth(MAX_TITLE).is_some())
    };
    // The cells of each line: its own, their copies and the gaps between them.
    let width = |(row, cells): (&Vec<Placed>, &Vec<Cell>)| match row.last() {
        Some(last) if !cells.is_empty() && !is_title(row) => column(last.end),
        _ => cells.len(),
    };
    let widths: Vec<usize> = placed.iter().zip(rows).map(width).collect();
    let own: usize = rows.iter().map(Vec::len).sum();
    let added = widths.iter().sum::<usize>() - own;
    if !charge(repeats, added * size_of::<(&str, &str)>()) {
        return unmerged();
    }
    let copied = |(y, row): (usize, &Vec<Placed>)| -> usize {
        let columns = |p: &Placed| column(p.end) - column(p.start) - usize::from(p.row == y);
        row.iter().map(|p| columns(p) * p.cell.copy().len()).sum()
    };
    let with_text = charge(repeats, placed.iter().enumerate().map(copied).sum());

    let mut out = Vec::with_capacity(rows.len());
    for (y, row) in placed.iter().enumerate() {
        let mut line = Line::with_capacity(widths[y]);
        for p in row {
            let start = column(p.start);
            if start >= widths[y] {
                break; // A row without cells, or one that ends in copies of a title.
            }
            line.resize(start, ("", ""));
            for x in start..column(p.end).min(widths[y]) {
                let text = if p.row == y && x == start {
                    &*p.cell.text
                } else if with_text {
                    p.cell.copy()
                } else {
                    ""
                };
                line.push((text, &*p.cell.align));
            }
        }
        out.push(line);
    }
    out
}

fn write_table(rows: &[Line]) -> String {
    let rows: Vec<_> = rows.iter().filter(|row| !row.is_empty()).collect();
    // A header with fewer cells than a row would hide the rest. Rows may be shorter.
    let columns = rows.iter().map(|row| row.len()).max().unwrap_or(0);
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        out.push('|');
        for (cell, _) in *row {
            out.push(' ');
            out.push_str(cell);
            out.push_str(" |");
        }
        if i == 0 {
            out.push_str(&"  |".repeat(columns - row.len()));
            out.push_str("\n|");
            for column in 0..columns {
                // The first row decides, and the second one for its extra cells.
                let cell = rows.iter().take(2).find_map(|row| row.get(column));
                out.push_str(match cell.map(|(_, align)| *align) {
                    Some("left") => " :-- |",
                    Some("center") => " :-: |",
                    Some("right") => " --: |",
                    _ => " --- |",
                });
            }
        }
        out.push('\n');
    }
    out
}

/// The text of a cell without what would end the cell or its row.
fn cell_text(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        for (i, word) in line.split_whitespace().enumerate() {
            if !out.is_empty() {
                out.push(if i == 0 { CELL_LINE } else { ' ' });
            }
            out.push_str(&word.replace('|', r"\|"));
        }
    }
    out
}

/// Converts any HTML of a page. Table cells keep their links and have [`CELL_LINE`].
pub fn html_converter(page: &str) -> htmd::HtmlToMarkdown {
    let (in_cell, repeats) = (AtomicBool::new(false), AtomicUsize::new(repeat_limit(page)));
    htmd::HtmlToMarkdown::builder()
        .add_handler(
            vec!["table"],
            move |handlers: &dyn Handlers, table: &HtmdElement| {
                // Inside a cell there are no tables, only their text.
                if in_cell.load(Relaxed) || is_layout(table.node) {
                    return Some(handlers.walk_children(table.node, table.context));
                }
                in_cell.store(true, Relaxed);
                let mut left = repeats.load(Relaxed);
                let content = html_table(handlers, table.node, &mut left);
                repeats.store(left, Relaxed);
                in_cell.store(false, Relaxed);
                Some(content.into())
            },
        )
        .build()
}

fn html_table(handlers: &dyn Handlers, table: &Node, repeats: &mut usize) -> String {
    let markdown = |node: &Node| {
        let result = handlers.handle(node, Context::BLOCK);
        result.map(|result| result.content).unwrap_or_default()
    };
    let (mut captions, mut rows) = (String::new(), Vec::new());
    for part in table.children().iter() {
        if part.tag_name() == Some("caption") {
            captions.push_str(markdown(&part).trim());
            captions.push_str("\n\n");
        }
        for tr in part.children().iter() {
            if tr.tag_name() == Some("tr") {
                let cells = tr.children();
                let cells = cells.iter().filter(is_cell);
                let cell = |node: Node| {
                    let mut cell = Cell::new(cell_text(&markdown(&node)), |name| node.attr(name));
                    if cell.is_long() && (cell.columns > 1 || cell.rows > 1) {
                        // Links and styles make a short label long.
                        let mut text = String::new();
                        push_visible_text(&node, &mut text);
                        if text.chars().nth(MAX_REPEATED).is_none() {
                            cell.summary = cell_text(&text);
                        }
                    }
                    cell
                };
                rows.push(cells.map(cell).collect());
            }
        }
    }
    format!("\n\n{captions}{}\n", write_table(&lines(&rows, repeats)))
}

fn push_visible_text(node: &Node, out: &mut String) {
    match node.tag_name() {
        Some("style" | "script") => return,
        Some("br" | "p" | "div" | "li") => out.push(' '),
        _ => {}
    }
    if let Some(text) = node.text() {
        out.push_str(&text);
    }
    for child in node.children().iter() {
        push_visible_text(&child, out);
    }
}

fn is_cell(node: &Node) -> bool {
    matches!(node.tag_name(), Some("td" | "th"))
}

/// Whether a table only places things on the page: it has no `th`, and it has a single row or
/// column, or other tables or headings inside. Its cells are written as paragraphs.
fn is_layout(table: &Node) -> bool {
    let (mut rows, mut columns) = (0, 0);
    for part in table.children().iter() {
        for tr in part.children().iter() {
            let cells = tr.children();
            if cells.iter().any(|cell| cell.tag_name() == Some("th")) {
                return false;
            }
            let len = cells.iter().filter(is_cell).count();
            rows += usize::from(len > 0);
            columns = columns.max(len);
        }
    }
    let block = |node: &Node| {
        matches!(
            node.tag_name(),
            Some("table" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
        )
    };
    rows < 2
        || columns < 2
        || table
            .children()
            .iter()
            .any(|part| part.find(block).is_some())
}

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
    let markdown = normalize_whitespace(&parts.join("\n\n")).replace(CELL_LINE, " ");
    Some(Page { title, markdown })
}
