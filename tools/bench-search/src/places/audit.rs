//! Extra offline diagnostics. Keep the historical substring score intact.
use super::{PlaceMetrics, place_names};
use crate::text::{casefold, is_latin_char};
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use url::Url;

// Delimit sequences explicitly. A locality and an alias must occur in the
// same result, and neither can be manufactured by joining title and snippet.
fn words(s: &str) -> String {
    let mut key = String::new();
    let mut latin = false;
    for c in casefold(&s.nfkc().collect::<String>()).nfd() {
        if c.is_alphanumeric() {
            if key.is_empty() {
                key.push(' ');
            }
            key.push(c);
            latin = is_latin_char(c);
        } else if is_combining_mark(c) {
            if !latin && !key.is_empty() && !key.ends_with(' ') {
                key.push(c);
            }
        } else if !key.is_empty() && !key.ends_with(' ') {
            key.push(' ');
        }
    }
    if !key.is_empty() && !key.ends_with(' ') {
        key.push(' ');
    }
    key
}

// Do not award the whole-name score for arbitrary substrings in running
// text. Count this source of undercoverage separately from word matches.
fn unsegmented(alias: &str) -> bool {
    static SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[\p{Han}\p{Hiragana}\p{Katakana}\p{Thai}\p{Lao}\p{Khmer}\p{Myanmar}]").unwrap()
    });
    SCRIPT.is_match(alias)
}

fn separate(fields: &[String], name: &str, locality: &str) -> bool {
    if name == locality || name.is_empty() || locality.is_empty() {
        return false;
    }
    // A name in one field can be corroborated by a locality in another.
    // In one field the padded strings can share only a delimiter space.
    fields.iter().enumerate().any(|(i, a)| {
        let Some(n) = a.find(name) else { return false };
        fields.iter().enumerate().any(|(j, b)| {
            b.rfind(locality).is_some_and(|l| {
                i != j
                    || n + name.len() - 1 <= l
                    || b.find(locality).unwrap_or(l) + locality.len() - 1
                        <= a.rfind(name).unwrap_or(n)
            })
        })
    })
}

fn web(text: &str) -> Option<Url> {
    let url = Url::parse(text.trim()).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some())
    .then_some(url)
}

fn host(url: &Url) -> Option<&str> {
    let h = url.domain()?.trim_end_matches('.');
    let h = h.strip_prefix("www.").unwrap_or(h);
    (h.contains('.') && !h.split('.').any(str::is_empty)).then_some(h)
}

fn reference_site(value: &Value) -> Option<Url> {
    let raw = value.as_str()?.trim();
    let url = if raw.contains("://") {
        web(raw)?
    } else {
        if raw.starts_with('/') || raw.chars().any(char::is_whitespace) {
            return None;
        }
        web(&format!("https://{raw}"))?
    };
    host(&url)?;
    Some(url)
}

// The path is significant for publications on shared hosts. Keep the
// host-only counter, but distinguish siblings from an actual subpage.
fn within_site(hit: &Url, reference: &Url) -> bool {
    let path = reference.path().trim_end_matches('/');
    hit.port() == reference.port()
        && hit
            .path()
            .strip_prefix(path)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
}

fn outside_projects(h: &str) -> bool {
    ![
        "wikimedia.org",
        "wikidata.org",
        "wikipedia.org",
        "wikivoyage.org",
        "openstreetmap.org",
        "osm.org",
        "wiktionary.org",
        "wikibooks.org",
        "wikiquote.org",
        "wikisource.org",
        "wikinews.org",
        "wikiversity.org",
        "mediawiki.org",
        "wikifunctions.org",
    ]
    .iter()
    .any(|suffix| h == *suffix || h.ends_with(&format!(".{suffix}")))
}

fn entity(path: &str) -> bool {
    path.strip_prefix('Q').is_some_and(|digits| {
        !digits.is_empty() && !digits.starts_with('0') && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

fn wikidata(url: &Url) -> Option<&str> {
    if host(url)? != "wikidata.org" {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    let id = path
        .strip_prefix("/wiki/")
        .or_else(|| path.strip_prefix("/entity/"))?;
    entity(id).then_some(id)
}

#[derive(Default, Serialize)]
pub(super) struct Audit {
    #[serde(skip)]
    pub(crate) rows: Vec<[Option<bool>; SIGNALS.len()]>,
    whole_name_at_3: usize,
    whole_name_first: usize,
    legacy_name_only: usize,
    whole_name_not_legacy: usize,
    with_unsegmented_alias: usize,
    unsegmented_substring_only_at_3: usize,
    legacy_page_only: usize,
    outside_projects_not_legacy: usize,
    whole_name_outside_projects_at_3: usize,
    with_locality: usize,
    name_and_locality_at_3: usize,
    with_wikidata_id: usize,
    invalid_wikidata_id: usize,
    wikidata_id_at_3: usize,
    wikidata_id_url_at_3: usize,
    wikidata_id_structured_at_3: usize,
    name_with_conflicting_id_only_at_3: usize,
    name_with_conflicting_id_at_3: usize,
    with_website_host: usize,
    website_host_at_3: usize,
    website_path_at_3: usize,
}

pub(super) const SIGNALS: [&str; 8] = [
    "whole_name_at_3",
    "name_and_locality_at_3",
    "whole_name_outside_projects_at_3",
    "wikidata_id_url_at_3",
    "wikidata_id_structured_at_3",
    "name_with_conflicting_id_only_at_3",
    "website_path_at_3",
    "empty",
];

impl Audit {
    pub(super) fn observe(
        &mut self,
        place: &Value,
        hits: &[Value],
        old: PlaceMetrics,
        row: usize,
    ) -> Result<(), String> {
        let aliases: Vec<_> = place_names(place)
            .into_iter()
            .map(words)
            .filter(|s| !s.is_empty())
            .collect();
        if aliases.is_empty() {
            return Err(format!("Missing usable name at row {row}"));
        }
        let locality = words(place["address"]["locality"].as_str().unwrap_or(""));
        let reference = place["wikidata_qid"].as_str().filter(|s| entity(s));
        let website = reference_site(&place["website"]);
        let continuous: Vec<_> = aliases
            .iter()
            .filter(|a| unsegmented(a))
            .map(|a| a.trim())
            .collect();
        self.with_unsegmented_alias += usize::from(!continuous.is_empty());
        self.invalid_wikidata_id +=
            usize::from(!place["wikidata_qid"].is_null() && reference.is_none());
        self.with_locality += usize::from(!locality.is_empty());
        self.with_wikidata_id += usize::from(reference.is_some());
        self.with_website_host += usize::from(website.is_some());

        let (mut named, mut local, mut page, mut website_seen, mut same, mut conflict) =
            (false, false, false, false, false, false);
        let (mut text_only, mut in_site, mut id_url, mut id_structured) =
            (false, false, false, false);
        for (i, hit) in hits.iter().take(3).enumerate() {
            if !hit.is_object()
                || ["title", "snippet", "url"]
                    .iter()
                    .any(|k| !hit[k].is_null() && !hit[k].is_string())
            {
                return Err(format!("Malformed result at row {row} position {}", i + 1));
            }
            let fields = ["title", "snippet"].map(|k| words(hit[k].as_str().unwrap_or("")));
            let matching = aliases
                .iter()
                .filter(|a| fields.iter().any(|f| f.contains(a.as_str())));
            let found = matching.clone().next().is_some();
            named |= found;
            text_only |= continuous
                .iter()
                .any(|a| fields.iter().any(|f| f.contains(a)));
            if i == 0 && found {
                self.whole_name_first += 1
            }
            local |= matching
                .into_iter()
                .any(|a| separate(&fields, a, &locality));
            let url = hit["url"].as_str().and_then(web);
            if let Some(link) = &url
                && let Some(domain) = host(link)
            {
                page |= found && outside_projects(domain);
                if let Some(site) = &website
                    && host(site) == Some(domain)
                {
                    website_seen = true;
                    in_site |= within_site(link, site);
                }
            }
            if let Some(expected) = reference {
                let entity_url = url.as_ref().and_then(wikidata);
                let structured = hit["place"]["wikidata"].as_str().filter(|s| entity(s));
                let different = [entity_url, structured]
                    .into_iter()
                    .flatten()
                    .any(|id| id != expected);
                if !different {
                    id_url |= entity_url.is_some();
                    id_structured |= structured.is_some();
                    same = id_url || id_structured;
                }
                conflict |= found && different;
            }
        }
        self.whole_name_at_3 += usize::from(named);
        self.legacy_name_only += usize::from(old.name_at_3 && !named);
        self.whole_name_not_legacy += usize::from(!old.name_at_3 && named);
        self.unsegmented_substring_only_at_3 += usize::from(text_only && !named);
        self.legacy_page_only += usize::from(old.page_at_3 && !page);
        self.outside_projects_not_legacy += usize::from(!old.page_at_3 && page);
        self.name_and_locality_at_3 += usize::from(local);
        self.whole_name_outside_projects_at_3 += usize::from(page);
        self.website_host_at_3 += usize::from(website_seen);
        self.website_path_at_3 += usize::from(in_site);
        self.wikidata_id_url_at_3 += usize::from(id_url);
        self.wikidata_id_structured_at_3 += usize::from(id_structured);
        self.name_with_conflicting_id_only_at_3 += usize::from(conflict && !same);
        self.wikidata_id_at_3 += usize::from(same);
        self.name_with_conflicting_id_at_3 += usize::from(conflict);
        self.rows.push([
            Some(named),
            (!locality.is_empty()).then_some(local),
            Some(page),
            reference.map(|_| id_url),
            reference.map(|_| id_structured),
            reference.map(|_| conflict && !same),
            website.map(|_| in_site),
            Some(old.empty),
        ]);
        Ok(())
    }

    pub(super) fn report(&self, places: &[Value], trace: &[u8]) -> Result<Value, String> {
        let unicode = json!({"rust":char::UNICODE_VERSION,"normalization":unicode_normalization::UNICODE_VERSION});
        let mut rules = Sha256::new();
        for part in [
            include_str!("audit.rs"),
            include_str!("../places.rs"),
            include_str!("../text.rs"),
            include_str!("../../Cargo.lock"),
        ] {
            rules.update(part.replace("\r\n", "\n").as_bytes());
            rules.update([0]);
        }
        rules.update(unicode.to_string());
        Ok(json!({
            "version":2, "counts":self, "unicode":unicode,
            "rules_sha256":format!("{:x}",rules.finalize()),
            "sample_json_sha256":super::paired::sample_hash(places)?,
            "rows_sha256":format!("{:x}", Sha256::digest(trace))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::places::metrics;
    fn score(place: Value, hits: Vec<Value>) -> Audit {
        let mut a = Audit::default();
        a.observe(&place, &hits, metrics(&place, &hits), 1).unwrap();
        a
    }

    #[test]
    fn distinguishes_whole_aliases_from_substrings_and_joined_fields() {
        let place = json!({"name":"Art","all_names":["Club Café", "", "!"]});
        let a = score(
            place.clone(),
            vec![
                json!({"title":"Cartography"}),
                json!({"title":"Club","snippet":"Cafe in Lyon"}),
                json!({"snippet":"Clubcafe"}),
                json!({"title":"Art"}),
            ],
        );
        assert_eq!((a.whole_name_at_3, a.legacy_name_only), (0, 1));
        let b = score(
            place,
            vec![json!({"snippet":"The Club—CAFÉ.","url":"https://museum.example"})],
        );
        assert_eq!(
            (b.whole_name_first, b.whole_name_outside_projects_at_3),
            (1, 1)
        );
        assert_eq!(words("Straße"), words("Strasse"));
        assert_ne!(words("カ"), words("ガ"));
        assert_eq!(words("Ｋ・ベ"), words("k ヘ\u{3099}"));
    }

    #[test]
    fn continuous_writing_is_counted_without_claiming_an_alias_boundary() {
        for (name, title) in [
            ("東京タワー", "東京タワーへの行き方"),
            ("長城", "長城的路線"),
            ("สุโขทัย", "เที่ยวสุโขทัยกัน"),
        ] {
            let a = score(json!({"name":name}), vec![json!({"title":title})]);
            assert_eq!(a.with_unsegmented_alias, 1);
            assert_eq!(a.unsegmented_substring_only_at_3, 1);
            assert_eq!(a.whole_name_at_3, 0);
        }
        let a = score(
            json!({"name":"東京タワー"}),
            vec![json!({"title":"東京タワー！"})],
        );
        assert_eq!(
            (a.unsegmented_substring_only_at_3, a.whole_name_at_3),
            (0, 1)
        );
    }

    #[test]
    fn shared_host_is_weaker_than_the_supplied_publication_path() {
        let p = json!({"name":"Alpha","website":"https://profiles.example/a/"});
        for (path, expected) in [("/b", 0), ("/ab", 0), ("/a", 1), ("/a/menu?lang=en", 1)] {
            let a = score(
                p.clone(),
                vec![json!({"url":format!("https://profiles.example{path}")})],
            );
            assert_eq!((a.website_host_at_3, a.website_path_at_3), (1, expected));
        }
        assert!(!outside_projects("en.wiktionary.org"));
        assert!(!outside_projects("osm.org"));
        assert!(outside_projects("osm.org.example"));
    }

    #[test]
    fn id_sources_can_agree_and_another_hit_can_still_be_a_homonym() {
        let place = json!({"name":"Alpha","wikidata_qid":"Q22"});
        let different = json!({"title":"Alpha","url":"https://wikidata.org/wiki/Q221"});
        let structured = json!({"title":"Alpha","place":{"wikidata":"Q22"}});
        let direct = json!({"url":"https://wikidata.org/wiki/Q22"});
        for (hits, flags) in [
            (vec![different.clone()], (0, 0, 0, 1, 1)),
            (vec![different.clone(), structured.clone()], (1, 0, 1, 1, 0)),
            (vec![direct.clone()], (1, 1, 0, 0, 0)),
            (vec![structured, direct, different], (1, 1, 1, 1, 0)),
        ] {
            let a = score(place.clone(), hits);
            assert_eq!(
                (
                    a.wikidata_id_at_3,
                    a.wikidata_id_url_at_3,
                    a.wikidata_id_structured_at_3,
                    a.name_with_conflicting_id_at_3,
                    a.name_with_conflicting_id_only_at_3
                ),
                flags
            );
        }
        assert_eq!(
            score(json!({"name":"Alpha","wikidata_qid":"Q001"}), vec![]).invalid_wikidata_id,
            1
        );
    }

    #[test]
    fn corroboration_requires_two_independent_spans_within_one_hit() {
        let a = json!({"name":"Cafe de Paris","address":{"locality":"Paris"}});
        let b = score(
            a.clone(),
            vec![
                json!({"title":"Cafe de Paris"}),
                json!({"snippet":"Paris, city guide"}),
            ],
        );
        assert_eq!(
            (b.with_locality, b.whole_name_at_3, b.name_and_locality_at_3),
            (1, 1, 0)
        );
        for h in [
            json!({"title":"Café de Paris","snippet":"in Paris"}),
            json!({"title":"Café de Paris Paris"}),
            json!({"snippet":"Paris – Café de Paris"}),
        ] {
            assert_eq!(score(a.clone(), vec![h]).name_and_locality_at_3, 1);
        }
        let ambiguous = json!({"name":"Paris","address":{"locality":"Paris"}});
        assert_eq!(
            score(ambiguous, vec![json!({"title":"Paris","snippet":"Paris"})])
                .name_and_locality_at_3,
            0
        );
    }

    #[test]
    fn project_hosts_and_supplied_labels_are_counted_separately() {
        let place = json!({"name":"Alpha","wikidata_qid":"Q22","qid":"fixture","website":"www.a.example/site"});
        let b = score(
            place.clone(),
            vec![
                json!({"title":"Alpha","url":"https://es.wikipedia.org./wiki/Example"}),
                json!({"title":"Alpha","url":"https://www.wikidata.org/wiki/Q221","place":{"wikidata":"Q22"}}),
                json!({"title":"Alpha","url":"https://a.example@phishing.invalid/"}),
            ],
        );
        assert_eq!(
            (b.whole_name_at_3, b.whole_name_outside_projects_at_3),
            (1, 0)
        );
        assert_eq!(
            (b.wikidata_id_at_3, b.name_with_conflicting_id_at_3),
            (0, 1)
        );
        assert_eq!(
            (b.with_wikidata_id, b.with_website_host, b.website_host_at_3),
            (1, 1, 0)
        );
        let c = score(
            place.clone(),
            vec![
                json!({"url":"https://wikidata.org/entity/Q22"}),
                json!({"url":"https://a.example/directory","title":"Alpha"}),
            ],
        );
        assert_eq!(
            (
                c.wikidata_id_at_3,
                c.website_host_at_3,
                c.whole_name_outside_projects_at_3
            ),
            (1, 1, 1)
        );
        let d = score(
            place,
            vec![
                json!({"url":"https://wikidata.org.example/wiki/Q22"}),
                json!({"url":"https://a.example.test/"}),
                json!({"title":"Alpha","place":{"wikidata":"Q220"}}),
            ],
        );
        assert_eq!(
            (
                d.wikidata_id_at_3,
                d.name_with_conflicting_id_at_3,
                d.website_host_at_3
            ),
            (0, 1, 0)
        );
        assert!(reference_site(&json!("/relative")).is_none());
        assert!(reference_site(&json!("ftp://example.org")).is_none());
    }
}
