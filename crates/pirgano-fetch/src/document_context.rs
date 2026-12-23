//! Preserve bounded visible sibling paragraphs. A heading from the flattened
//! extractor isn't equivalent: it may have crossed section/card boundaries.
use crate::document_address::inline_lines;
use pirgano_core::DocumentLocalBlock;
use scraper::{ElementRef, Html, Selector};
use std::sync::OnceLock;

// Allow only a single semantic section split into a title and a body.
// Both wrappers must be anonymous and exhaust the section. Extra siblings,
// attributes (including card classes), nested content and free text all
// prevent this fallback. Read the body once in its ordinary container pass.
fn wrapped_heading(body: ElementRef<'_>) -> Option<String> {
    fn children(node: ElementRef<'_>) -> Option<Vec<ElementRef<'_>>> {
        let mut elements = Vec::new();
        for (index, child) in node.children().enumerate() {
            if index >= 128 {
                return None;
            }
            if child
                .value()
                .as_text()
                .is_some_and(|text| text.trim().is_empty())
            {
                continue;
            }
            elements.push(ElementRef::wrap(child)?);
        }
        Some(elements)
    }
    let anonymous = |node: ElementRef<'_>| {
        node.value().name() == "div" && node.value().attrs().next().is_none()
    };
    if !anonymous(body) {
        return None;
    }
    let parent = ElementRef::wrap(body.parent()?)?;
    if !matches!(parent.value().name(), "article" | "section") {
        return None;
    }
    let siblings = children(parent)?;
    let [title, content] = siblings.as_slice() else {
        return None;
    };
    if *content != body
        || !anonymous(*title)
        || !children(body)?.iter().all(|e| e.value().name() == "p")
    {
        return None;
    }
    let headings = children(*title)?;
    let [heading] = headings.as_slice() else {
        return None;
    };
    if !matches!(
        heading.value().name(),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
    ) {
        return None;
    }
    let text = inline_lines(*heading)?.join(" ");
    (!text.is_empty() && text.len() <= 220).then_some(text)
}

pub(crate) fn local_blocks(dom: &Html) -> Vec<DocumentLocalBlock> {
    static CONTAINERS: OnceLock<Selector> = OnceLock::new();
    let selector =
        CONTAINERS.get_or_init(|| Selector::parse("main, article, section, div").unwrap());
    let mut out = Vec::new();
    let mut left = 20 * 1024;
    for node in dom.select(selector).take(512) {
        let mut heading = wrapped_heading(node);
        let mut paragraphs = Vec::new();
        let flush = |out: &mut Vec<DocumentLocalBlock>,
                     heading: &mut Option<String>,
                     paragraphs: &mut Vec<String>| {
            if !paragraphs.is_empty() {
                out.push(DocumentLocalBlock {
                    heading: heading.take(),
                    paragraphs: std::mem::take(paragraphs),
                });
            } else {
                *heading = None;
            }
        };
        for child in node.children().take(128) {
            let Some(element) = ElementRef::wrap(child) else {
                if child
                    .value()
                    .as_text()
                    .is_some_and(|text| !text.trim().is_empty())
                {
                    flush(&mut out, &mut heading, &mut paragraphs);
                }
                continue;
            };
            match element.value().name() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    flush(&mut out, &mut heading, &mut paragraphs);
                    heading = inline_lines(element)
                        .map(|lines| lines.join(" "))
                        .filter(|value| !value.is_empty() && value.len() <= 220);
                }
                "p" => {
                    if paragraphs.len() == 6 {
                        flush(&mut out, &mut heading, &mut paragraphs);
                    }
                    if let Some(lines) = inline_lines(element) {
                        let paragraph = lines.join(" ");
                        if !paragraph.is_empty() {
                            if paragraph.len() > left {
                                return out;
                            }
                            left -= paragraph.len();
                            paragraphs.push(paragraph);
                        }
                    } else {
                        flush(&mut out, &mut heading, &mut paragraphs);
                    }
                }
                // No inherited scope over a new card, nested section, list, etc.
                _ => flush(&mut out, &mut heading, &mut paragraphs),
            }
            if out.len() >= 48 {
                return out;
            }
        }
        flush(&mut out, &mut heading, &mut paragraphs);
        if out.len() >= 48 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_anonymous_title_and_body_pair_shares_context() {
        let title = "<div><h2>Example Museum in Madrid</h2></div>";
        let body = "<div><p>The museum opens at nine.</p></div>";
        for (content, expected) in [
            (format!("{title}{body}"), true),
            (format!("{title}{body}{body}"), false),
            (format!("{title}Other venue{body}"), false),
            (
                format!("{title}<div class='card'><p>Other venue</p></div>"),
                false,
            ),
            (
                format!("{title}<div><p>First</p><section>Other venue</section></div>"),
                false,
            ),
        ] {
            let dom = crate::extract::visible_dom(&format!("<article>{content}</article>"));
            assert_eq!(
                local_blocks(&dom).iter().any(|b| b.heading.is_some()),
                expected,
                "{content}"
            );
        }
    }

    #[test]
    fn context_never_flows_into_nested_or_sibling_cards() {
        let dom = crate::extract::visible_dom(
            "<article><h2>Example Museum in Madrid</h2><p>The museum opens at nine.</p><section><p>The museum hosts another venue's event.</p></section><p>The museum closes at noon.</p></article>",
        );
        let blocks = local_blocks(&dom);
        let anchored = blocks
            .iter()
            .filter(|block| block.heading.is_some())
            .collect::<Vec<_>>();
        assert_eq!(anchored.len(), 1);
        assert_eq!(anchored[0].paragraphs, ["The museum opens at nine."]);
    }
}
