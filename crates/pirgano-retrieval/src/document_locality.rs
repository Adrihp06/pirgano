//! Conservative place grounding. A locality keyword, a page title, and the
//! venue somewhere else in the page do not establish where the venue is.
use crate::lexical::tokenize;
use pirgano_core::{DocumentPage, DocumentReason, tokens::fold_letter};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Placement {
    None,
    Requested,
    Other,
}

fn named_subject(subject: &str, entity: &[String]) -> bool {
    let words = tokenize(subject);
    words == entity
        || words.split_first().is_some_and(|(prefix, rest)| {
            matches!(
                prefix.as_str(),
                "museum" | "museo" | "musee" | "library" | "biblioteca" | "bibliotheque"
            ) && rest == entity
        })
}

fn placement(clause: &str, entity: &[String], locality: &[String]) -> Placement {
    if entity.is_empty() || locality.is_empty() {
        return Placement::None;
    }
    let folded: String = clause.chars().map(fold_letter).collect();
    // These are physical-location predicates attached to the venue as subject.
    // Do not infer this relation from invitations, visitors, event locations, or travel directions.
    for predicate in [
        " is located in ",
        " is situated in ",
        " is based in ",
        " se encuentra en ",
        " esta situado en ",
        " esta situada en ",
        " est situe a ",
        " est situee a ",
        " fica em ",
        " esta localizado em ",
        " esta localizada em ",
    ] {
        let Some((subject, tail)) = folded.split_once(predicate) else {
            continue;
        };
        if !named_subject(subject, entity) {
            continue;
        }
        // Keep geographic qualifiers: a bare homonym is not equivalent to a
        // qualified place in an explicitly different region or country.
        let city = tokenize(tail);
        if city.is_empty() || city.len() > 8 {
            return Placement::None;
        }
        return if city == locality {
            Placement::Requested
        } else {
            Placement::Other
        };
    }
    Placement::None
}

fn placements(text: &str, entity: &[String], locality: &[String]) -> (bool, bool) {
    let mut matched = false;
    let mut conflict = false;
    for clause in text.split(['\n', '.', ';', '!', '?']).take(1024) {
        match placement(clause, entity, locality) {
            Placement::Requested => matched = true,
            Placement::Other => conflict = true,
            Placement::None => {}
        }
    }
    (matched, conflict)
}

pub(crate) fn require_local_evidence(page: &mut DocumentPage, entity: &[String], locality: &str) {
    let town = tokenize(locality);
    let conflict = [&page.content, &page.metadata.title]
        .into_iter()
        .flatten()
        .any(|text| placements(text, entity, &town).1)
        || page
            .evidence
            .iter()
            .any(|e| placements(&e.excerpt, entity, &town).1);
    if conflict {
        page.evidence.clear();
        page.structured_data.clear();
        page.reason = Some(DocumentReason::LocalityConflict);
        return;
    }
    page.evidence.retain(|evidence| {
        // The fetcher alone sets this marker, after matching name, street and municipality
        // inside one visible contact block. Named headings do not confer this trust.
        (evidence.contact_block && !entity.is_empty() && !town.is_empty())
            || placements(&evidence.excerpt, entity, &town).0
    });
    if page.evidence.is_empty() {
        page.structured_data.clear();
        // The page can still be inspected as a candidate, but it is not local evidence.
        page.reason = Some(DocumentReason::LocalityUnconfirmed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pirgano_core::DocumentEvidence;

    fn page(excerpt: &str, heading: Option<&str>, contact_block: bool) -> DocumentPage {
        let mut page = DocumentPage::empty("https://museum.example/");
        page.metadata.title = Some("Example Museum".into());
        page.evidence.push(DocumentEvidence {
            facet: "locality".into(),
            url: page.original_url.clone(),
            excerpt: excerpt.into(),
            heading: heading.map(str::to_owned),
            contact_block,
            page: None,
        });
        page
    }

    #[test]
    fn audience_mentions_and_bare_headings_are_not_venue_evidence() {
        for (text, heading) in [
            (
                "Quienes nos siguen desde Madrid pueden leer la nota completa en nuestra revista digital.",
                Some("Programa en Ecuador"),
            ),
            (
                "The Example Museum invites visitors from Madrid to join a talk.",
                Some("Madrid supporters"),
            ),
            (
                "The collection is available digitally to everyone who requests it.",
                Some("Example Museum in Madrid"),
            ),
        ] {
            let mut item = page(text, heading, false);
            require_local_evidence(&mut item, &tokenize("Example Museum"), "Madrid");
            assert_eq!(item.reason, Some(DocumentReason::LocalityUnconfirmed));
            assert!(item.evidence.is_empty());
        }
    }

    #[test]
    fn geographic_qualifiers_are_not_discarded() {
        let mut item = page(
            "The Example Museum is located in Madrid, Colombia.",
            None,
            false,
        );
        require_local_evidence(&mut item, &tokenize("Example Museum"), "Madrid");
        assert_eq!(item.reason, Some(DocumentReason::LocalityConflict));
        assert!(item.evidence.is_empty());
    }

    #[test]
    fn accepts_one_explicit_placement_or_validated_contact_and_rejects_competing_placements() {
        for (text, marked) in [
            ("The Example Museum is located in Madrid.", false),
            ("Example Museum\nCalle Mayor 3\n28007 Madrid", true),
        ] {
            let mut item = page(text, None, marked);
            require_local_evidence(&mut item, &tokenize("Example Museum"), "Madrid");
            assert!(item.reason.is_none());
            assert_eq!(item.evidence.len(), 1);
        }
        let mut item = page("The Example Museum is located in Madrid.", None, false);
        item.content = Some(
            "The Example Museum is located in Quito. The Example Museum is located in Madrid."
                .into(),
        );
        require_local_evidence(&mut item, &tokenize("Example Museum"), "Madrid");
        assert_eq!(item.reason, Some(DocumentReason::LocalityConflict));
        assert!(item.evidence.is_empty());
    }
}
