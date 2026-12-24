//! HTML to Markdown, with the same tables in both converters.
//!
//! `quick_html2md` and `htmd` fill every cell with spaces up to the longest one of its column, and
//! every row up to the longest row, so a page of 1 MB could need gigabytes. They also lose cells
//! of rows that mix `th` and `td`, of a second header row or of `tfoot`. Here neither writes a table.

use dom_query::{Document, NodeRef, Selection};
use htmd::element_handler::{Context, Element, Handlers};
use htmd::node::Node;
use quick_html2md::{MarkdownOptions, to_markdown_with_options};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Takes the place of a line ending inside a table cell, which would end its row.
pub(crate) const CELL_LINE: char = '\u{2028}';

/// How much HTML may be written more than once. A row also holds the cells of the tables inside
/// it, so nested tables repeat their text once per level. Past this, a table is plain text of
/// the cell it is in.
pub(crate) fn repeat_limit(html: &str) -> usize {
    8 * html.len() + (1 << 20)
}

/// The Markdown of an article, whose table cells are plain text with [`CELL_LINE`].
pub(crate) fn from_article(html: &str) -> String {
    let doc = Document::from(html);
    // Stands for a table while the rest is converted.
    let mark = ('\u{E000}'..='\u{F8FF}')
        .find(|c| !html.contains(*c))
        .unwrap_or('\u{E000}');
    let mut tables = Vec::new();
    for table in take_tables(&doc, repeat_limit(html)) {
        let markdown = table_rows(&Selection::from(table));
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

/// The outermost tables, once those that would repeat too much are text.
fn take_tables(doc: &Document, mut repeats: usize) -> Vec<NodeRef<'_>> {
    let (mut outer, mut flat) = (Vec::new(), Vec::new());
    let mut pending = vec![(doc.root(), 0)];
    while let Some((node, mut level)) = pending.pop() {
        if node.has_name("table") {
            level += 1;
            if level == 1 {
                outer.push(node);
            } else if let Some(left) = repeats.checked_sub(level * node.html().len()) {
                repeats = left;
            } else {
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

/// The text of a cell and its `align`.
type Cell = (String, String);

/// One line per row, with every cell of the row in its order.
fn write_table(rows: &[Vec<Cell>]) -> String {
    // A header with fewer cells than a row would hide the rest. Rows may be shorter.
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        out.push('|');
        for (cell, _) in row {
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
                let align = cell.map(|(_, align)| align.to_lowercase());
                out.push_str(match align.as_deref() {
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
fn cell_text(text: &str, line_end: char) -> String {
    let mut out = String::new();
    for line in text.lines() {
        for (i, word) in line.split_whitespace().enumerate() {
            if !out.is_empty() {
                out.push(if i == 0 { line_end } else { ' ' });
            }
            out.push_str(&word.replace('|', r"\|"));
        }
    }
    out
}

fn table_rows(table: &Selection) -> String {
    let mut rows = Vec::new();
    for tr in table.select("tr").iter() {
        let cell = |cell: Selection| {
            let align = cell.attr("align").unwrap_or_default();
            (cell_text(&cell.text(), CELL_LINE), align.to_string())
        };
        let row: Vec<Cell> = tr.select("td, th").iter().map(cell).collect();
        if !row.is_empty() {
            rows.push(row);
        }
    }
    write_table(&rows)
}

/// The Markdown of any HTML, whose table cells keep their links.
pub(crate) fn from_html(html: &str) -> std::io::Result<String> {
    let in_cell = AtomicBool::new(false);
    htmd::HtmlToMarkdown::builder()
        .add_handler(
            vec!["table"],
            move |handlers: &dyn Handlers, table: &Element| {
                // Inside a cell there are no tables, only their text.
                if in_cell.load(Relaxed) || is_layout(table.node) {
                    return Some(handlers.walk_children(table.node, table.context));
                }
                in_cell.store(true, Relaxed);
                let content = html_table(handlers, table.node);
                in_cell.store(false, Relaxed);
                Some(content.into())
            },
        )
        .build()
        .convert(html)
}

fn html_table(handlers: &dyn Handlers, table: &Node) -> String {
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
            let mut row: Vec<Cell> = Vec::new();
            for cell in tr.children().iter().filter(is_cell) {
                let align = cell.attr("align").map(|align| align.to_string());
                row.push((cell_text(&markdown(&cell), ' '), align.unwrap_or_default()));
            }
            if !row.is_empty() {
                rows.push(row);
            }
        }
    }
    format!("\n\n{captions}{}\n", write_table(&rows))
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

    #[test]
    fn keeps_every_cell_in_order() {
        let html = r#"<p>before</p><table><thead><tr><th>Día</th><th align="right">Precio</th></tr></thead>
            <tbody><tr><td>Lunes a | b</td><td>3 €</td></tr><tr><td colspan="2">Cerrado
            en <b>enero</b></td></tr><tr><td>月曜日</td><td></td><td>extra</td></tr></tbody></table><p>*after*</p>"#;
        assert_eq!(
            from_article(html),
            "before\n\n| Día | Precio |  |\n| --- | --: | --- |\n| Lunes a \\| b | 3 € |\n\
             | Cerrado\u{2028}en enero |\n| 月曜日 |  | extra |\n\n\\*after\\*\n"
        );
        assert_eq!(
            from_html(html).unwrap(),
            "before\n\n| Día | Precio |  |\n| --- | --: | --- |\n| Lunes a \\| b | 3 € |\n\
             | Cerrado en **enero** |\n| 月曜日 |  | extra |\n\n\\*after\\*"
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
                "Hours,/Mon,9-12/15-18/Tue,10-14",
            ),
        ];
        for (name, rows, expected) in cases {
            let html = format!("<table>{rows}</table>");
            for out in [from_article(&html), from_html(&html).unwrap()] {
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
    fn layout_tables_stay_paragraphs() {
        let html = "<table><tr><td><h1>Museum</h1><p>one</p><p>two</p></td><td>menu</td></tr>\
            <tr><td><table><tr><th>Mon</th><td>9-17<table><tr><th>until</th><td>May</td></tr></table></td></tr></table></td><td>end</td></tr></table>";
        assert_eq!(
            from_html(html).unwrap(),
            "Museum\n\none\n\ntwo\n\nmenu\n\n| Mon | 9-17 until May |\n| --- | --- |\n\nend"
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
            "| outxy | x | y |\n| --- | --- | --- |\n| x | y |\n"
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
            (
                "nested",
                format!("{}{words}", "<table><tr><th>b</th><th>".repeat(100)),
            ),
        ];
        for (name, html) in pages {
            for (way, out) in [
                ("article", from_article(&html)),
                ("html", from_html(&html).unwrap()),
            ] {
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
