//! Conservative comparison of a publisher's comma-separated municipality and qualifiers.
//! This is not a gazetteer; an unqualified request cannot disambiguate global homonyms.
use crate::tokens::fold_letter;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locality {
    city: String,
    qualifiers: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalityMatch {
    Match,
    Unconfirmed,
    Conflict,
}

pub fn normalize(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().map(fold_letter).collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

// Common aliases for the locales served by the document workflow. Unknown
// qualifiers remain literal; never discard one as if it were the same country.
fn qualifier(raw: &str) -> String {
    let normalized = normalize(raw);
    let iso = match normalized.as_str() {
        "es" | "spain" | "espana" | "espagne" => "ES",
        "co" | "colombia" | "colombie" => "CO",
        "ec" | "ecuador" | "equateur" => "EC",
        "mx" | "mexico" | "mexique" => "MX",
        "ar" | "argentina" | "argentine" => "AR",
        "br" | "brazil" | "brasil" | "bresil" => "BR",
        "pt" | "portugal" => "PT",
        "fr" | "france" | "francia" => "FR",
        "de" | "germany" | "alemania" | "deutschland" => "DE",
        "it" | "italy" | "italia" | "italie" => "IT",
        "nl" | "netherlands" | "nederland" | "holanda" | "paises bajos" | "pays bas" => "NL",
        "be" | "belgium" | "belgique" | "belgien" | "belgica" => "BE",
        "gb" | "uk" | "united kingdom" | "reino unido" | "royaume uni" => "GB",
        "ie" | "ireland" | "irlanda" | "irlande" => "IE",
        "us" | "usa" | "united states" | "united states of america" | "estados unidos" => "US",
        "ca" | "canada" => "CA",
        "au" | "australia" | "australie" => "AU",
        "jp" | "japan" | "japon" | "日本" => "JP",
        _ => return normalized,
    };
    format!("iso:{iso}")
}

impl Locality {
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split(',');
        let city = normalize(parts.next()?);
        if city.is_empty() || city.split_whitespace().count() > 8 {
            return None;
        }
        let mut qualifiers = Vec::new();
        for part in parts {
            let value = qualifier(part);
            if value.is_empty() || value.split_whitespace().count() > 6 || qualifiers.len() >= 3 {
                return None;
            }
            if !qualifiers.contains(&value) {
                qualifiers.push(value);
            }
        }
        Some(Self { city, qualifiers })
    }

    /// A country code is independent of the language of a catalog label.
    pub fn country_code(&self) -> Option<&str> {
        self.qualifiers.iter().find_map(|q| q.strip_prefix("iso:"))
    }

    pub fn municipality(&self) -> &str {
        &self.city
    }

    pub fn compare(&self, reported: &Self) -> LocalityMatch {
        if self.conflicts_with(reported) {
            LocalityMatch::Conflict
        } else if self
            .qualifiers
            .iter()
            .all(|q| reported.qualifiers.contains(q))
        {
            LocalityMatch::Match
        } else {
            LocalityMatch::Unconfirmed
        }
    }

    /// Explicit non-overlapping qualifiers with unrecognized hierarchy are not proof of sameness.
    pub fn ambiguous_with(&self, other: &Self) -> bool {
        self.city == other.city
            && !self.qualifiers.is_empty()
            && !other.qualifiers.is_empty()
            && !self.qualifiers.iter().any(|q| other.qualifiers.contains(q))
    }

    pub fn conflicts_with(&self, other: &Self) -> bool {
        if self.city != other.city {
            return true;
        }
        let mut countries = self
            .qualifiers
            .iter()
            .chain(&other.qualifiers)
            .filter(|q| q.starts_with("iso:"));
        if let Some(first) = countries.next()
            && countries.any(|country| country != first)
        {
            return true;
        }
        // Two explicit region lists with no common qualifier cannot confirm the same scope.
        let first = self
            .qualifiers
            .iter()
            .filter(|q| !q.starts_with("iso:"))
            .collect::<Vec<_>>();
        let second = other
            .qualifiers
            .iter()
            .filter(|q| !q.starts_with("iso:"))
            .collect::<Vec<_>>();
        !first.is_empty() && !second.is_empty() && !first.iter().any(|q| second.contains(q))
    }
}

#[cfg(test)]
mod tests {
    use super::{Locality, LocalityMatch};

    #[test]
    fn country_aliases_are_compatible_but_cannot_hide_conflicts() {
        let city = Locality::parse("Madrid").unwrap();
        let qualified = Locality::parse("Madrid, España").unwrap();
        assert_eq!(city.compare(&qualified), LocalityMatch::Match);
        assert_eq!(
            qualified.compare(&Locality::parse("Madrid, Spain").unwrap()),
            LocalityMatch::Match
        );
        assert_eq!(qualified.compare(&city), LocalityMatch::Unconfirmed);
        assert_eq!(
            qualified.compare(&Locality::parse("Madrid, Colombia").unwrap()),
            LocalityMatch::Conflict
        );
        assert_eq!(
            qualified.compare(&Locality::parse("Madrid, España, Colombia").unwrap()),
            LocalityMatch::Conflict
        );
    }
}
