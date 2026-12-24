//! The Markdown of the real `pirgano-fetch` for a saved page: `oracle SELECTOR FILE...` writes `FILE.SELECTOR.md`.
fn main() {
    let mut args = std::env::args().skip(1);
    let selector = args.next().expect("selector");
    let out = args.next().expect("output directory");
    for path in args {
        let html = String::from_utf8_lossy(&std::fs::read(&path).expect("read")).into_owned();
        let doc = pirgano_fetch::extract::extract_html_with_selector(
            &html,
            "https://example.org/",
            pirgano_core::FetchFormat::Markdown,
            false,
            Some(&selector),
        );
        let selected = doc.page_type.as_deref().is_some_and(|t| t.starts_with("selector:"));
        let name = std::path::Path::new(&path).file_stem().unwrap().to_string_lossy().into_owned();
        std::fs::write(format!("{out}/{name}.{selector}.md"), if selected { doc.content } else { String::new() })
            .expect("write");
    }
}
