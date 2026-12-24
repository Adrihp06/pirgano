//! What a table reserves grows with the page, whatever its shape. It counts every allocation, so
//! it is alone in its executable.

mod counted;

use counted::{pages_with_tables, peak};
use pirgano_core::FetchFormat;
use pirgano_fetch::extract::extract_html_with_selector;

#[test]
fn tables_reserve_memory_in_proportion_to_the_page() {
    for (i, page) in pages_with_tables().iter().enumerate() {
        // Small pages also need the fixed part of the limits.
        let size = page.len() + (1 << 17);
        for css in [None, Some("main"), Some("table")] {
            let url = "https://example.com/";
            let (memory, output) = peak(|| {
                extract_html_with_selector(page, url, FetchFormat::Markdown, false, css)
                    .content
                    .len()
            });
            let sizes = format!("{i} {css:?} {} {memory} {output}", page.len());
            assert!(memory < 100 * size && output < 4 * size, "{sizes}");
        }
    }
}
