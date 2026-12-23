//! A bounded contact-block extractor. Do not recover addresses from flattened HTML text:
//! the renderer/extractor may have discarded the boundaries between different venues.
#[cfg(test)]
use crate::extract::visible_dom;
use pirgano_core::document_geography::{Locality, LocalityMatch};
use scraper::{ElementRef, Html, Selector};
use std::sync::OnceLock;

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn street(line: &str) -> bool {
    let lower = line.to_lowercase();
    let named_prefix = [
        "c/", "calle ", "avenida ", "av. ", "plaza ", "paseo ", "rua ", "rue ", "via ",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix));
    let numbered = lower
        .split_whitespace()
        .next()
        .is_some_and(|s| s.bytes().any(|b| b.is_ascii_digit()))
        && [" road", " street", " avenue", " lane", " way"]
            .iter()
            .any(|suffix| lower.contains(suffix));
    (named_prefix || numbered) && (3..=18).contains(&words(line).len())
}

fn match_block(
    lines: &[String],
    name: &[String],
    town: &Locality,
    found: &mut Option<(String, Vec<String>, String, Locality)>,
) -> Result<(), ()> {
    for (i, title) in lines.iter().enumerate() {
        let title_words = words(title);
        let matches = title_words == name
            || title_words.split_first().is_some_and(|(prefix, rest)| {
                matches!(
                    prefix.as_str(),
                    "museo" | "museum" | "musée" | "biblioteca" | "library"
                ) && rest == name
            });
        if !matches {
            continue;
        }
        let mut next = i + 1;
        if lines.get(next).is_some_and(|line| {
            matches!(
                line.trim_end_matches(':').to_lowercase().as_str(),
                "dirección" | "address" | "morada" | "adresse"
            )
        }) {
            next += 1;
        }
        let Some((street_line, town_line)) = lines.get(next).zip(lines.get(next + 1)) else {
            continue;
        };
        let mut pieces = town_line.split_whitespace();
        let post = pieces
            .next()
            .unwrap_or_default()
            .trim_end_matches([',', ';']);
        if !street(street_line)
            || !(4..=6).contains(&post.len())
            || !post.bytes().all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let Some(reported) = Locality::parse(&pieces.collect::<Vec<_>>().join(" ")) else {
            continue;
        };
        if town.compare(&reported) == LocalityMatch::Conflict {
            return Err(());
        }
        let address = words(street_line);
        if let Some((previous_excerpt, previous_address, previous_post, previous_town)) = found {
            if *previous_address != address
                || previous_post != post
                || previous_town.conflicts_with(&reported)
                || previous_town.ambiguous_with(&reported)
            {
                return Err(());
            }
            if reported.compare(previous_town) == LocalityMatch::Unconfirmed {
                *previous_town = reported;
                *previous_excerpt = lines[i..=next + 1].join("\n");
            }
        } else {
            *found = Some((
                lines[i..=next + 1].join("\n"),
                address,
                post.to_owned(),
                reported,
            ));
        }
    }
    Ok(())
}

pub(crate) fn inline_lines(node: ElementRef<'_>) -> Option<Vec<String>> {
    let mut raw = String::new();
    for (i, child) in node.descendants().skip(1).take(129).enumerate() {
        if i == 128 {
            return None;
        }
        if let Some(element) = child.value().as_element() {
            match element.name() {
                "br" => raw.push('\n'),
                "span" | "a" | "strong" | "em" | "small" | "b" | "i" | "abbr" | "sup" => {}
                _ => return None,
            }
        } else if let Some(text) = child.value().as_text() {
            raw.push_str(&text.split_whitespace().collect::<Vec<_>>().join(" "));
            raw.push(' ');
        }
        if raw.len() > 900 {
            return None;
        }
    }
    Some(
        raw.lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

#[cfg(test)]
fn html_address_excerpt(html: &str, entity: &str, locality: &str) -> Result<Option<String>, ()> {
    address_excerpt(&visible_dom(html), entity, locality)
}

pub(crate) fn address_excerpt(
    dom: &Html,
    entity: &str,
    locality: &str,
) -> Result<Option<String>, ()> {
    let name = words(entity);
    let Some(town) = Locality::parse(locality) else {
        return Ok(None);
    };
    if name.is_empty() {
        return Ok(None);
    }
    static CONTAINERS: OnceLock<Selector> = OnceLock::new();
    let selector = CONTAINERS
        .get_or_init(|| Selector::parse("address, article, section, main, div, p").unwrap());
    let mut found = None;
    for group in dom.select(selector).take(1024) {
        let mut blocks = Vec::new();
        if let Some(lines) = inline_lines(group) {
            blocks.push(lines);
        } else {
            // Consider only direct sibling text blocks, not the contents of a neighboring card.
            let mut lines = Vec::new();
            for child in group.children().filter_map(ElementRef::wrap).take(64) {
                let same_block =
                    matches!(child.value().name(), "p" | "h1" | "h2" | "h3" | "h4" | "h5");
                if same_block && let Some(part) = inline_lines(child) {
                    lines.extend(part);
                } else if !lines.is_empty() {
                    blocks.push(std::mem::take(&mut lines));
                }
            }
            blocks.push(lines);
        }
        for lines in blocks {
            match_block(&lines, &name, &town, &mut found)?;
        }
    }
    Ok(found.and_then(|(excerpt, _, _, place)| {
        (town.compare(&place) == LocalityMatch::Match).then_some(excerpt)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replays_the_multiline_madrid_contact_and_rejects_a_neighboring_branch() {
        let venue = "La Neomudéjar";
        let html = "<section><p>LA NEOMUDÉJAR</p><p>C/ Antonio Nebrija, s/n</p><p>28007 Madrid</p></section>\
                    <section><p>Otra sede</p><p>Calle Diferente 5</p><p>16001 Cuenca</p></section>";
        assert_eq!(
            html_address_excerpt(html, venue, "Madrid")
                .unwrap()
                .as_deref(),
            Some("LA NEOMUDÉJAR\nC/ Antonio Nebrija, s/n\n28007 Madrid")
        );
        assert!(html_address_excerpt(html, venue, "Cuenca").is_err());
        let split = "<section><p>LA NEOMUDÉJAR</p><p>C/ Antonio Nebrija, s/n</p></section><section><p>28007 Madrid</p></section>";
        assert_eq!(html_address_excerpt(split, venue, "Madrid"), Ok(None));
        let cards =
            "<div><div>LA NEOMUDÉJAR</div><div>C/ Antonio Nebrija, s/n<br>28007 Madrid</div></div>";
        assert_eq!(html_address_excerpt(cards, venue, "Madrid"), Ok(None));
        let hidden = "<article><p>LA NEOMUDÉJAR</p><p hidden>C/ Antonio Nebrija, s/n</p><p>28007 Madrid</p></article>";
        assert_eq!(html_address_excerpt(hidden, venue, "Madrid"), Ok(None));
    }

    #[test]
    fn conflicting_named_contact_blocks_do_not_establish_a_local_venue() {
        let local =
            "<section><p>Example Museum</p><p>Calle Mayor 3</p><p>28007 Madrid</p></section>";
        let foreign =
            "<section><p>Example Museum</p><p>Calle Norte 9</p><p>17010 Quito</p></section>";
        let second =
            "<section><p>Example Museum</p><p>Calle Este 2</p><p>28009 Madrid</p></section>";
        assert!(
            html_address_excerpt(&format!("{local}{foreign}"), "Example Museum", "Madrid").is_err()
        );
        assert!(
            html_address_excerpt(&format!("{local}{second}"), "Example Museum", "Madrid").is_err()
        );
        assert!(
            html_address_excerpt(&format!("{local}{local}"), "Example Museum", "Madrid")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn br_and_label_inside_one_block_are_preserved() {
        let html =
            "<address>Museo Ejemplo<br>Dirección:<br>Calle Mayor 3<br>28007 Madrid</address>";
        assert!(
            html_address_excerpt(html, "Museo Ejemplo", "Madrid")
                .unwrap()
                .unwrap()
                .contains("Calle Mayor 3\n28007 Madrid")
        );
    }
}
