//! What a table reserves grows with the page, whatever its shape. It counts every allocation, so
//! it is alone in its executable.

use pirgano_core::FetchFormat;
use pirgano_fetch::extract::extract_html_with_selector;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Counted;
static USED: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: `System` does the work, and `realloc` keeps its default, which uses these two.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let used = USED.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(used, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        USED.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

/// The same numbers in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, end: u64) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end) as usize
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u64)]
    }

    /// Mostly plain cells. A few rows are long, and any cell can be merged, empty or a table.
    fn table(&mut self, level: usize) -> String {
        let mut html = String::from("<table>");
        let merged = self.pick(&[2, 20, 1000]);
        let long = self.pick(&[0, 30, 400 >> (2 * level)]);
        for _ in 0..self.pick(&[1, 5, 40, 500 >> (3 * level)]) {
            html.push_str(self.pick(&["<tr>", "<tr>", "<tr>", "</tbody><tbody><tr>"]));
            let cells = match self.below(50) {
                0 => long,
                n => n % 4,
            };
            // The last cell of a row leaves a gap in those below when it is merged.
            for cell in (0..cells).rev() {
                html.push_str(self.pick(&["<td", "<td", "<th"]));
                if self.below(merged) == 0 || cell == 0 && self.below(4) == 0 {
                    let (columns, rows) = (self.pick(SPANS), self.pick(SPANS));
                    html.push_str(&format!(" colspan={columns} rowspan={rows}"));
                }
                html.push('>');
                match self.below(300) {
                    0 if level < 2 => html.push_str(&self.table(level + 1)),
                    1 => html.push_str(&"long ".repeat(80)),
                    n if n % 5 > 0 => html.push_str("9-17"),
                    _ => {}
                }
            }
        }
        html + "</table>"
    }
}

const SPANS: &[&str] = &[
    "1",
    "1",
    "2",
    "9",
    "0",
    "1000",
    "65534",
    "99999999999",
    "-1",
];

/// How much more than before is used at some point, and the size of the result.
fn read(html: &str, css: Option<&str>) -> (usize, usize) {
    let before = USED.load(Relaxed);
    PEAK.store(before, Relaxed);
    let url = "https://example.com/";
    let doc = extract_html_with_selector(html, url, FetchFormat::Markdown, false, css);
    (PEAK.load(Relaxed) - before, doc.content.len())
}

#[test]
fn tables_reserve_memory_in_proportion_to_the_page() {
    let words = "<p>Some ordinary words about the museum.</p>".repeat(20);
    let mut random = Random(7);
    let mut tables: Vec<_> = (0..24).map(|_| random.table(0)).collect();
    // The gaps before the merged cell.
    tables.push(format!(
        "<table><tr>{}<td rowspan=65534>z{}</table>",
        "<td>a".repeat(3000),
        "<tr><td>a".repeat(3000)
    ));
    for (i, table) in tables.iter().enumerate() {
        let page = format!("<main>{words}{table}</main>");
        // Small pages also need the fixed part of the limits.
        let size = page.len() + (1 << 17);
        for css in [None, Some("main"), Some("table")] {
            let (memory, output) = read(&page, css);
            let sizes = format!("{i} {css:?} {} {memory} {output}", page.len());
            assert!(memory < 100 * size && output < 4 * size, "{sizes}");
        }
    }
}
