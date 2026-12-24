//! HTML to Markdown, with the same tables in both converters.
//!
//! `quick_html2md` and `htmd` fill every cell with spaces up to the longest one of its column, and
//! every row up to the longest row, so a page of 1 MB could need gigabytes. They also lose cells
//! of rows that mix `th` and `td`, of a second header row or of `tfoot`. Here neither writes a table.

use crate::parse::MAX_CHILDREN;
use dom_query::{Document, NodeRef, Selection};
use htmd::element_handler::{Context, Element, Handlers};
use htmd::node::Node;
use quick_html2md::{MarkdownOptions, to_markdown_with_options};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

/// Takes the place of a line ending inside a table cell, which would end its row. Unicode keeps it
/// out of any text, so the rest of the page does not change when it is taken out.
pub(crate) const CELL_LINE: char = '\u{FDD0}';

/// How much HTML may be written more than once. A row also holds the cells of the tables inside
/// it, so nested tables repeat their text once per level. Past this, a table is plain text of
/// the cell it is in. Merged cells have as much again.
pub(crate) fn repeat_limit(html: &str) -> usize {
    8 * html.len() + (1 << 20)
}

/// Takes `size` from the limit, or nothing if it does not fit. Whatever may outgrow the page asks
/// here before it is reserved.
fn charge(repeats: &mut usize, size: usize) -> bool {
    let left = repeats.checked_sub(size);
    *repeats = left.unwrap_or(*repeats);
    left.is_some()
}

/// The Markdown of an article, whose table cells are plain text with [`CELL_LINE`].
pub(crate) fn from_article(html: &str) -> String {
    let doc = parse_article(html);
    // Stands for a table while the rest is converted.
    let mark = ('\u{E000}'..='\u{F8FF}')
        .find(|c| !html.contains(*c))
        .unwrap_or('\u{E000}');
    let (mut tables, mut repeats) = (Vec::new(), repeat_limit(html));
    for table in take_tables(&doc, repeat_limit(html)) {
        let markdown = table_rows(&table, &mut repeats);
        table.rename("div");
        table.set_text(format!("{mark}{}{mark}\n\n", tables.len()));
        tables.push(markdown);
    }
    // What rs-trafilatura asks for.
    let options = MarkdownOptions::new()
        .include_images(false)
        .escape_special_chars(true);
    let text = to_markdown_with_options(&doc, &options);
    drop(doc);
    if tables.is_empty() {
        return text;
    }

    let mut out = String::with_capacity(text.len() + tables.iter().map(String::len).sum::<usize>());
    for (i, part) in text.split(mark).enumerate() {
        // Each table is written once, whatever the text says.
        let table = (i % 2 == 1)
            .then(|| tables.get_mut(part.parse::<usize>().ok()?))
            .flatten()
            .map(std::mem::take);
        let Some(table) = table else {
            out.push_str(part);
            continue;
        };
        // Every row inside a quote starts with its marks.
        let line = &out[out.rfind('\n').map_or(0, |end| end + 1)..];
        let quote = "> ".repeat((line.len() - line.trim_start_matches("> ").len()) / 2);
        for (row, text) in table.lines().enumerate() {
            if row > 0 {
                out.push('\n');
                out.push_str(&quote);
            }
            out.push_str(text);
        }
    }
    out
}

/// The converter compares each child of `body` with those before it. Inside a `span` it does not.
fn parse_article(html: &str) -> Document {
    let doc = Document::from(html);
    let children = doc.body().map(|body| body.element_children());
    let children = children.unwrap_or_default();
    if children.len() > MAX_CHILDREN {
        for part in children.chunks(MAX_CHILDREN) {
            let group = doc.tree.new_element("span");
            part[0].insert_before(&group);
            for child in part {
                group.append_child(child);
            }
        }
    }
    doc
}

/// The outermost tables, once those that would repeat too much are text.
fn take_tables(doc: &Document, mut repeats: usize) -> Vec<NodeRef<'_>> {
    let (mut outer, mut flat) = (Vec::new(), Vec::new());
    let mut pending = vec![(doc.root(), 0)];
    while let Some((node, mut level)) = pending.pop() {
        if node.has_name("table") {
            level += 1;
            if level == 1 {
                outer.push(node);
            } else if !charge(&mut repeats, level * node.html().len()) {
                flat.push(node);
                continue;
            }
        } else if level == 0 && (node.has_name("pre") || node.has_name("code")) {
            continue; // Code is written as it is.
        }
        pending.extend(node.children_it(true).map(|child| (child, level)));
    }
    for table in flat {
        table.set_text(table.text());
    }
    outer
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

/// A line for each row, those of the tables inside it included. A row also repeats the cells of
/// those tables, unless some cell is merged: then each table has its own columns.
fn table_rows(table: &NodeRef, repeats: &mut usize) -> String {
    let table = Selection::from(*table);
    let merged = table.select("[colspan], [rowspan]").exists();
    // The rows of each table, and the table of each row.
    let (mut tables, mut order) = (Vec::new(), Vec::new());
    for tr in table.select("tr").nodes() {
        let owner = merged
            .then(|| tr.parent()?.parent())
            .flatten()
            .map(|table| table.id);
        let cells = if merged {
            Selection::from(*tr).children()
        } else {
            Selection::from(*tr).select("td, th")
        };
        let cell = |cell: &NodeRef| {
            let mut text = String::new();
            push_text(cell, &mut text);
            Cell::new(cell_text(&text), |name| cell.attr(name))
        };
        let of_table = |(id, _): &(_, Vec<Vec<Cell>>)| *id == owner;
        // Rows come after their own table, so it is one of the last.
        let i = tables.iter().rposition(of_table).unwrap_or_else(|| {
            tables.push((owner, Vec::new()));
            tables.len() - 1
        });
        tables[i].1.push(cells.nodes().iter().map(cell).collect());
        order.push(i);
    }
    let lines = tables
        .iter()
        .map(|(_, rows)| lines(rows, repeats).into_iter());
    let mut lines: Vec<_> = lines.collect();
    let rows: Vec<_> = order.iter().filter_map(|i| lines[*i].next()).collect();
    write_table(&rows)
}

/// The text of a cell. Lines and blocks do not touch: "9:00-14:00<br>Tuesday".
fn push_text(node: &NodeRef, out: &mut String) {
    for child in node.children_it(false) {
        if child.is_text() {
            out.push_str(&child.text());
            continue;
        }
        let name = child.node_name();
        let end = match name.as_deref() {
            Some("br" | "p" | "div" | "li" | "ul" | "ol" | "dt" | "dd" | "tr" | "table") => "\n",
            Some("td" | "th") => " ",
            _ => "",
        };
        out.push_str(end);
        push_text(&child, out);
        out.push_str(end);
    }
}

/// Converts any HTML of a page. Table cells keep their links and have [`CELL_LINE`].
pub(crate) fn html_converter(page: &str) -> htmd::HtmlToMarkdown {
    let (in_cell, repeats) = (AtomicBool::new(false), AtomicUsize::new(repeat_limit(page)));
    htmd::HtmlToMarkdown::builder()
        // Code is not something the page says.
        .skip_tags(vec!["script", "style", "noscript", "template", "svg"])
        .add_handler(
            vec!["table"],
            move |handlers: &dyn Handlers, table: &Element| {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn from_html(html: &str) -> String {
        html_converter(html).convert(html).unwrap()
    }

    #[test]
    fn long_articles_are_converted_in_groups() {
        let html = "<p>One <b>word</b>.</p>loose\n".repeat(MAX_CHILDREN + 1);
        let doc = parse_article(&html);
        assert_eq!(doc.body().unwrap().element_children().len(), 2);
        let text = from_article(&html);
        assert_eq!(
            text.trim(),
            "One **word**.\n\n".repeat(MAX_CHILDREN + 1).trim()
        );
    }

    #[test]
    fn keeps_every_cell_in_order() {
        let html = r#"<p>before</p><table><thead><tr><th>Día</th><th align="right">Precio</th></tr></thead>
            <tbody><tr><td>Lunes a | b</td><td>3 €</td></tr><tr><td colspan="2">Cerrado
            en <b>enero</b></td></tr><tr><td>月曜日</td><td></td><td>extra</td></tr></tbody></table><p>*after*</p>"#;
        assert_eq!(
            from_article(html),
            "before\n\n| Día | Precio |  |\n| --- | --: | --- |\n| Lunes a \\| b | 3 € |\n\
             | Cerrado\u{FDD0}en enero | Cerrado\u{FDD0}en enero |\n| 月曜日 |  | extra |\n\n\\*after\\*\n"
        );
        assert_eq!(
            from_html(html),
            "before\n\n| Día | Precio |  |\n| --- | --: | --- |\n| Lunes a \\| b | 3 € |\n\
             | Cerrado en **enero** | Cerrado en **enero** |\n| 月曜日 |  | extra |\n\n\\*after\\*"
        );
    }

    /// A lost cell moves the hours of one day to another.
    #[test]
    fn rows_keep_their_headers_and_cells() {
        let cases = [
            (
                "header first",
                "<tr><th>Mon</th><td>9-17</td></tr><tr><th>Tue</th><td>10-14</td></tr>",
                "Mon,9-17/Tue,10-14",
            ),
            (
                "any order",
                "<tr><td>9-17</td><th>Mon</th><td>x</td></tr><tr><th>Tue</th><td>10-14</td><th>y</th></tr>",
                "9-17,Mon,x/Tue,10-14,y",
            ),
            (
                "no headers",
                "<tr><td>Mon</td><td>9-17</td></tr><tr><td>Tue</td><td>10-14</td></tr>",
                "Mon,9-17/Tue,10-14",
            ),
            (
                "sections",
                "<thead><tr><td></td><th>Summer</th></tr><tr><td>Day</td><td>Hours</td></tr></thead>\
                 <tbody><tr><th>Mon</th><td>9-17</td></tr></tbody><tbody><tr><td>Tue</td><td></td></tr></tbody>\
                 <tfoot><tr><th>Sun</th><td>closed</td></tr></tfoot>",
                ",Summer/Day,Hours/Mon,9-17/Tue,/Sun,closed",
            ),
            (
                "spans",
                "<tr><th colspan=2>Hours</th></tr><tr><th rowspan=2>Mon</th><td>9-12</td></tr>\
                 <tr><td>15-18</td></tr><tr><th>Tue</th><td>10-14</td></tr>",
                "Hours,Hours/Mon,9-12/Mon,15-18/Tue,10-14",
            ),
            (
                // Matsumoto Castle: without its columns, adults pay what children do.
                "prices",
                "<tr><th colspan=2>Ticket</th><th>Adults</th><th>Children</th><th>Under 6</th></tr>\
                 <tr><td rowspan=2>Single</td><td>Online</td><td>1200</td><td>400</td><td rowspan=2>free</td></tr>\
                 <tr><td>Paper</td><td>1300</td><td>400</td></tr>",
                "Ticket,Ticket,Adults,Children,Under 6/Single,Online,1200,400,free/Single,Paper,1300,400,free",
            ),
            (
                "week",
                "<tr><th></th><th>Mon</th><th>Tue</th><th>Wed</th><th>Thu</th></tr>\
                 <tr><th>Tower</th><td colspan=2>closed</td><td>9-17</td><td></td></tr>\
                 <tr><td colspan=9>Last entry one hour before</td></tr>",
                ",Mon,Tue,Wed,Thu/Tower,closed,closed,9-17,/Last entry one hour before,Last entry one hour before,\
                 Last entry one hour before,Last entry one hour before,Last entry one hour before",
            ),
            (
                // The second column has no cells of its own, and the last one ends early.
                "no copies",
                "<tr><th colspan=2>Day</th><th>Hours</th><th rowspan=2>Notes</th></tr>\
                 <tr><td colspan=2>Mon</td><td>9-17</td></tr><tr><td colspan=2>Tue</td><td>9-14</td></tr>",
                "Day,Hours,Notes/Mon,9-17,Notes/Tue,9-14",
            ),
            (
                "gap",
                "<tr><td>a</td><td>b</td><td rowspan=2>c</td></tr><tr><td>d</td></tr><tr></tr><tr><td>e</td></tr>",
                "a,b,c/d,,c/e",
            ),
        ];
        for (name, rows, expected) in cases {
            let html = format!("<table>{rows}</table>");
            for out in [from_article(&html), from_html(&html)] {
                let mut lines: Vec<_> = out.lines().collect();
                assert!(lines.remove(1).starts_with("| ---"), "{name}: {out}");
                let row = |line: &str| {
                    let cells = line.trim_matches('|').split('|').map(str::trim);
                    cells.collect::<Vec<_>>().join(",")
                };
                let read: Vec<_> = lines.into_iter().map(row).collect();
                assert_eq!(read.join("/"), expected, "{name}: {out}");
            }
        }
    }

    #[test]
    fn long_texts_are_not_repeated() {
        let (note, title) = ("note ".repeat(80), "a title ".repeat(10));
        let html = format!(
            "<table><tr><th colspan=2>{title}</th></tr><tr><td>Mon</td><td rowspan=2>{note}</td></tr>\
             <tr><td>Tue</td></tr></table>"
        );
        let (note, title) = (note.trim(), title.trim());
        let table = format!("| {title} |  |\n| --- | --- |\n| Mon | {note} |\n| Tue |  |");
        assert_eq!(from_article(&html).trim(), table);
        assert_eq!(from_html(&html).trim(), table);
    }

    /// Links and styles do not count, and the copies go without them.
    #[test]
    fn a_short_label_with_long_links_is_repeated() {
        let html = format!(
            r#"<table><tr><th>A</th><th>B</th></tr><tr><td rowspan=2><style>.x{{}}</style><a href="/{}">Closed</a></td><td>1</td></tr><tr><td>2</td></tr></table>"#,
            "x".repeat(400)
        );
        let markdown = from_html(&html);
        assert!(
            markdown.trim().ends_with("x) | 1 |\n| Closed | 2 |"),
            "{markdown}"
        );
    }

    /// Each table has its own columns.
    #[test]
    fn merged_cells_of_a_nested_table_stay_in_it() {
        let html = "<table><tr><td rowspan=2>A</td><td>B<table><tr><td colspan=2>x</td></tr>\
            <tr><td>y</td><td>z</td></tr></table></td></tr><tr><td>C</td></tr></table>";
        assert_eq!(
            from_article(html).replace(CELL_LINE, " "),
            "| A | B x y z |\n| --- | --- |\n| x | x |\n| y | z |\n| A | C |\n"
        );
    }

    #[test]
    fn layout_tables_stay_paragraphs() {
        let html = "<table><tr><td><h1>Museum</h1><p>one</p><p>two</p></td><td>menu</td></tr>\
            <tr><td><table><tr><th>Mon</th><td>9-17<table><tr><th>until</th><td>May</td></tr></table></td></tr></table></td><td>end</td></tr></table>";
        assert_eq!(
            from_html(html),
            "Museum\n\none\n\ntwo\n\nmenu\n\n| Mon | 9-17\u{FDD0}until\u{FDD0}May |\n| --- | --- |\n\nend"
        );
    }

    #[test]
    fn keeps_tables_where_they_were() {
        let table = "<table><tr><td>a</td></tr><tr><td>b</td></tr></table>";
        let html = format!(
            "<p>\u{E000}0\u{E000}</p><blockquote>{table}</blockquote><pre>{table}</pre>{table}<p>end</p>"
        );
        assert_eq!(
            from_article(&html),
            "\u{E000}0\u{E000}\n\n> | a |\n> | --- |\n> | b |\n\n```\nab\n```\n\n| a |\n| --- |\n| b |\n\nend\n"
        );
    }

    #[test]
    fn nested_tables_keep_their_rows() {
        let html =
            "<table><tr><td>out<table><tr><td>x</td><td>y</td></tr></table></td></tr></table>";
        assert_eq!(
            from_article(html),
            "| out\u{FDD0}x y | x | y |\n| --- | --- | --- |\n| x | y |\n"
        );
    }

    /// Without limits each of these needs tens of times the size of the page.
    #[test]
    fn tables_grow_with_the_page() {
        let table = |rows: &str| format!("<table>{rows}</table>");
        let row = |cells: usize| format!("<tr>{}</tr>", "<td>a</td>".repeat(cells));
        let words = "word ".repeat(4000);
        let pages = [
            (
                "wide",
                table(&format!("<tr><th>{words}</th></tr>{}", row(1).repeat(1000))),
            ),
            (
                "ragged",
                table(&format!(
                    "{}{}",
                    row(1500).replace("td", "th"),
                    row(1).repeat(1500)
                )),
            ),
            (
                "spans",
                table(&format!(
                    "<tr><th>a</th></tr>{}",
                    r#"<tr><td colspan="1000000000" rowspan="1000000000">a</td></tr>"#.repeat(1000)
                )),
            ),
            // Both need a copy of each cell in each column or row.
            (
                "merged",
                table(&format!(
                    "{}{}",
                    row(1000).replace("td", "th"),
                    "<tr><td colspan=1000>a</td></tr>".repeat(3000)
                )),
            ),
            (
                "tall",
                table(&format!(
                    "{}{}",
                    row(1000).replace("<td", "<th rowspan=4000"),
                    row(1).repeat(3000)
                )),
            ),
            (
                "nested",
                format!("{}{words}", "<table><tr><th>b</th><th>".repeat(100)),
            ),
        ];
        for (name, html) in pages {
            for (way, out) in [("article", from_article(&html)), ("html", from_html(&html))] {
                assert!(
                    out.len() < 12 * html.len() + (1 << 20),
                    "{name}, {way}: {} bytes from {}",
                    out.len(),
                    html.len()
                );
                let cells = html.matches(">a<").count();
                assert!(out.matches('a').count() >= cells, "{name}, {way}");
                assert!(
                    !html.contains(&words) || out.contains(words.trim()),
                    "{name}, {way}"
                );
            }
        }
    }
}
