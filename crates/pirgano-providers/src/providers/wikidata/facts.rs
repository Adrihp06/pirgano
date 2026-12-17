//! A narrow subset of quantities already present in wbgetentities. A search
//! snippet must not silently turn a claim about a part or an old year into a
//! current, whole-entity fact. Ambiguous values fall back to ordinary links.
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Metric {
    Population,
    Elevation,
    Height,
    Length,
    Area,
}

impl Metric {
    pub(super) fn from_attrs(words: &[String], qualifier_len: usize) -> Option<Self> {
        let mut metric = None;
        for word in words {
            let m = match word.as_str() {
                "population" | "poblacion" | "inhabitants" | "habitantes" | "populacao"
                | "popolazione" | "einwohnerzahl" => Self::Population,
                "elevation" | "altitud" | "altitude" | "altitudine" => Self::Elevation,
                "height" | "altura" | "hauteur" | "hohe" | "altezza" => {
                    if qualifier_len >= 3 {
                        Self::Elevation
                    } else {
                        Self::Height
                    }
                }
                "length" | "longitud" | "longueur" | "lange" | "lunghezza" => Self::Length,
                "area" | "superficie" => Self::Area,
                "what" | "is" | "the" | "cual" | "es" | "la" | "el" | "how" | "many"
                | "cuantos" | "qual" | "e" | "a" | "quelle" | "est" | "le" | "was" | "ist"
                | "die" | "der" => continue,
                _ => return None,
            };
            if metric.replace(m).is_some() {
                return None;
            }
        }
        metric
    }

    pub(super) fn evidence(self, entity: &Value, lang: &str) -> Option<String> {
        let (pid, en, es) = match self {
            Self::Population => ("P1082", "Population", "Población"),
            Self::Elevation => ("P2044", "Elevation", "Altitud"),
            Self::Height => ("P2048", "Height", "Altura"),
            Self::Length => ("P2043", "Length", "Longitud"),
            Self::Area => ("P2046", "Area", "Superficie"),
        };
        let claims = entity["claims"][pid].as_array()?;
        // Never pick arbitrarily between equally ranked statements, nor use a
        // lower-ranked statement when the preferred statement is unusable.
        let rank = if claims.iter().any(|c| c["rank"] == "preferred") {
            "preferred"
        } else {
            "normal"
        };
        let mut best = claims.iter().filter(|c| c["rank"] == rank);
        let c = best.next()?;
        if best.next().is_some() {
            return None;
        }
        let snak = &c["mainsnak"];
        if snak["property"] != pid
            || snak["snaktype"] != "value"
            || snak["datavalue"]["type"] != "quantity"
        {
            return None;
        }
        let value = &snak["datavalue"]["value"];
        let amount = value["amount"].as_str()?.trim_start_matches('+');
        let number = amount.strip_prefix('-').unwrap_or(amount);
        if amount.len() > 32
            || !number
                .split('.')
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            || number.matches('.').count() > 1
            || (self != Self::Elevation && number != amount)
            || ["upperBound", "lowerBound"]
                .iter()
                .any(|key| !value[*key].is_null() && value[*key] != value["amount"])
        {
            return None;
        }
        let unit = match (self, value["unit"].as_str()?) {
            (Self::Population, "1") if !number.contains('.') => "",
            (Self::Area, "http://www.wikidata.org/entity/Q712226") => " km²",
            (Self::Area, "http://www.wikidata.org/entity/Q35852") => " ha",
            (
                Self::Elevation | Self::Height | Self::Length,
                "http://www.wikidata.org/entity/Q11573",
            ) => " m",
            (
                Self::Elevation | Self::Height | Self::Length,
                "http://www.wikidata.org/entity/Q828224",
            ) => " km",
            _ => return None,
        };
        if let Some(q) = c.get("qualifiers")
            && q.as_object()?
                .keys()
                .any(|k| !matches!(k.as_str(), "P459" | "P585" | "P7452"))
        {
            return None;
        }
        let date = if let Some(times) = c["qualifiers"].get("P585") {
            let [time] = times.as_array()?.as_slice() else {
                return None;
            };
            let t = &time["datavalue"]["value"];
            if t["calendarmodel"] != "http://www.wikidata.org/entity/Q1985727"
                || !matches!(t["precision"].as_i64()?, 9..=11)
            {
                return None;
            }
            let year = t["time"].as_str()?.strip_prefix('+')?.split_once('-')?.0;
            if year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            format!(" ({year})")
        } else if self == Self::Population {
            return None;
        } else {
            String::new()
        };
        let label = if lang == "es" { es } else { en };
        Some(format!("{label}{date} · {amount}{unit} · Wikidata {pid}"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{attribute_lookup, sitelink_sites};
    use super::*;
    use serde_json::json;

    fn quantity(property: &str, amount: &str, unit: &str) -> Value {
        json!({"rank":"preferred","mainsnak":{"snaktype":"value","property":property,"datavalue":{"type":"quantity","value":{"unit":unit,"amount":amount}}}})
    }

    #[test]
    fn only_a_single_supported_attribute_is_reported() {
        for (q, metric) in [
            ("población de El Salvador", Some(Metric::Population)),
            (
                "height of Mont Blanc above sea level",
                Some(Metric::Elevation),
            ),
            ("area of France", Some(Metric::Area)),
            ("capital and population of Canada", None),
            ("moneda de Chile", None),
        ] {
            assert_eq!(attribute_lookup(q).unwrap().1, metric, "{q}");
        }
        let sites = sitelink_sites("fr", None);
        assert!(sites.contains(&"astwiki".to_owned()));
        assert_eq!(sites.iter().filter(|s| *s == "frwiki").count(), 1);
    }

    #[test]
    fn population_requires_a_unique_preferred_dated_claim() {
        let mut claim = quantity("P1082", "+1234", "1");
        let p = |claims: Vec<Value>| {
            Metric::Population.evidence(&json!({"claims":{"P1082":claims}}), "es")
        };
        assert!(p(vec![claim.clone()]).is_none());
        claim["qualifiers"] = json!({"P585":[{"datavalue":{"value":{"time":"+2022-00-00T00:00:00Z","precision":9,"calendarmodel":"http://www.wikidata.org/entity/Q1985727"}}}],"P459":[]});
        for rank in ["normal", "deprecated"] {
            let mut other = claim.clone();
            other["rank"] = json!(rank);
            other["mainsnak"]["datavalue"]["value"]["amount"] = json!("+1000");
            assert_eq!(
                p(vec![other, claim.clone()]).unwrap(),
                "Población (2022) · 1234 · Wikidata P1082"
            );
        }
        assert!(p(vec![claim.clone(), claim.clone()]).is_none());
        claim["qualifiers"]["P518"] = json!([{}]);
        assert!(p(vec![claim]).is_none());
    }

    #[test]
    fn units_are_checked_and_never_converted_or_guessed() {
        let metres = "http://www.wikidata.org/entity/Q11573";
        let emit = |v: Value| Metric::Elevation.evidence(&json!({"claims":{"P2044":[v]}}), "en");
        assert_eq!(
            emit(quantity("P2044", "-27.5", metres)).unwrap(),
            "Elevation · -27.5 m · Wikidata P2044"
        );
        for (n, u) in [
            ("+42", "1"),
            ("NaN", metres),
            ("+9..6", metres),
            ("1 text", metres),
        ] {
            assert!(emit(quantity("P2044", n, u)).is_none());
        }
        let mut c = quantity("P2044", "+2", metres);
        c["mainsnak"]["datavalue"]["value"]["upperBound"] = json!("+3");
        assert!(emit(c).is_none());
    }
}
