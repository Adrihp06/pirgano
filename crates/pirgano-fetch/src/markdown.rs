//! HTML to Markdown, with tables that grow with the page and not with its widest cell.
//!
//! Both converters fill every cell with spaces up to the longest one of its column, and every
//! row with empty cells up to the longest row, so a page of 1 MB could need gigabytes. Here
//! `quick_html2md` never sees a table and `htmd` is told not to fill.

use dom_query::{Document, NodeRef, Selection};
use htmd::element_handler::{Element, HandlerResult, Handlers};
use quick_html2md::{MarkdownOptions, to_markdown_with_options};

/// Takes the place of a line ending inside a table cell, which would end its row.
pub(crate) const CELL_LINE: char = '\u{2028}';

/// How much HTML may be written more than once. A row also holds the cells of the tables inside
/// it, so nested tables repeat their text once per level. Past this, a table is plain text of
/// the cell it is in.
pub(crate) fn repeat_limit(html: &str) -> usize {
    8 * html.len() + (1 << 20)
}

/// `htmd` completes short rows. A table that would need more empty cells than this for each
/// cell it has is written as one paragraph per cell.
const MAX_EMPTY_PER_CELL: usize = 16;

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

/// The same cells in the same order as `quick_html2md`, one line per row.
fn table_rows(table: &Selection) -> String {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut rules: Vec<&str> = Vec::new();
    for (row, cell) in [("thead tr", "th"), ("tbody tr, table > tr", "td, th")] {
        for tr in table.select(row).iter() {
            let mut cells = Vec::new();
            for (i, cell) in tr.select(cell).iter().enumerate() {
                // The first row decides the alignment, and the second one that of its extra cells.
                if i >= rules.len() && rows.len() < 2 {
                    let align = cell.attr("align").unwrap_or_default().to_lowercase();
                    rules.push(match align.as_str() {
                        "left" => " :-- |",
                        "center" => " :-: |",
                        "right" => " --: |",
                        _ => " --- |",
                    });
                }
                let mut text = String::new();
                for line in cell.text().lines() {
                    for (i, word) in line.split_whitespace().enumerate() {
                        if !text.is_empty() {
                            text.push(if i == 0 { CELL_LINE } else { ' ' });
                        }
                        text.push_str(&word.replace('|', r"\|"));
                    }
                }
                cells.push(text);
            }
            if !cells.is_empty() {
                rows.push(cells);
            }
        }
    }

    // A header with fewer cells than a row would hide the rest. Rows may be shorter.
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        out.push('|');
        for cell in row {
            out.push(' ');
            out.push_str(cell);
            out.push_str(" |");
        }
        if i == 0 {
            out.push_str(&"  |".repeat(columns - row.len()));
            out.push_str("\n|");
            for column in 0..columns {
                out.push_str(rules.get(column).unwrap_or(&" --- |"));
            }
        }
        out.push('\n');
    }
    out
}

/// The Markdown of any HTML, whose table cells keep their links.
pub(crate) fn from_html(html: &str) -> std::io::Result<String> {
    htmd::HtmlToMarkdown::builder()
        .options(htmd::options::Options {
            pad_table_cells: false,
            ..Default::default()
        })
        .add_handler(vec!["table"], even_table)
        .build()
        .convert(html)
}

fn even_table(handlers: &dyn Handlers, element: &Element) -> Option<HandlerResult> {
    let (mut rows, mut cells, mut columns) = (0, 0, 0);
    let mut row = |node: &htmd::node::Node| {
        let cell = |tag: Option<&str>| matches!(tag, Some("td" | "th"));
        let len = node
            .children()
            .iter()
            .filter(|c| cell(c.tag_name()))
            .count();
        (rows, cells, columns) = (rows + 1, cells + len, columns.max(len));
    };
    for child in element.node.children().iter() {
        match child.tag_name() {
            Some("tr") => row(&child),
            _ => child
                .children()
                .iter()
                .filter(|node| node.tag_name() == Some("tr"))
                .for_each(|node| row(&node)),
        }
    }
    if rows * columns - cells > cells * MAX_EMPTY_PER_CELL {
        return Some(handlers.walk_children(element.node, element.context));
    }
    handlers.fallback(element)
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
        let selected = from_html(html).unwrap();
        for row in [
            "| Día | Precio |   |",
            "| - | - | - |",
            "| 月曜日 |   | extra |",
        ] {
            assert!(selected.contains(row), "{row}: {selected}");
        }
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
