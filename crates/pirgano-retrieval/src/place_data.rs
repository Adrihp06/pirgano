//! Keep a bounded, source-local subset of a place page's structured data.
//! Never join different branches on a shared brand URL.
use pirgano_core::SearchRequest;
use serde_json::{Value, json};

pub(crate) fn schemas() -> Vec<String> {
    [
        "LocalBusiness",
        "Restaurant",
        "FoodEstablishment",
        "CafeOrCoffeeShop",
        "BarOrPub",
        "Museum",
        "TouristAttraction",
        "Place",
        "Park",
        "Hotel",
        "Store",
        "EventVenue",
        "PerformingArtsTheater",
        "Church",
        "PlaceOfWorship",
        "SportsActivityLocation",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

fn words(text: &str) -> String {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn field<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 512)
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}

fn local(v: &Value, req: &SearchRequest) -> bool {
    if let (Some(anchor), Some(geo)) = (req.near, v.get("geo")) {
        let (Some(lat), Some(lon)) = (number(&geo["latitude"]), number(&geo["longitude"])) else {
            return false;
        };
        return (-90.0..=90.0).contains(&lat)
            && (-180.0..=180.0).contains(&lon)
            && anchor.distance_km(lat, lon) <= anchor.clamped_radius_km().min(0.3);
    }
    let Some(town) = field(&v["address"], "addressLocality") else {
        return false;
    };
    req.locality
        .as_deref()
        .is_some_and(|s| !words(s).is_empty() && words(s) == words(town))
}

fn matches(v: &Value, req: &SearchRequest) -> bool {
    let Some(name) = field(v, "name") else {
        return false;
    };
    let name = words(name);
    name.chars().count() >= 2
        && req
            .queries
            .iter()
            .any(|q| format!(" {} ", words(q)).contains(&format!(" {name} ")))
        && local(v, req)
}

/// Return at most one business. Drop ambiguous directories, nested reviews and
/// tracking blobs. The URL is publisher-supplied, not an official-site verdict.
pub(crate) fn select(rows: &mut Vec<Value>, req: &SearchRequest) {
    rows.retain(|v| matches(v, req));
    if rows.len() != 1 {
        rows.clear();
        return;
    }
    let v = &rows[0];
    let mut item = json!({"name":v["name"]});
    if let Some(phone) = field(v, "telephone").filter(|s| s.len() <= 80) {
        item["telephone"] = json!(phone);
    }
    if let Some(url) = field(v, "url")
        .and_then(|s| reqwest::Url::parse(s).ok())
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
        })
    {
        item["url"] = json!(url.as_str());
    }
    for k in ["streetAddress", "addressLocality", "postalCode"] {
        if let Some(value) = field(&v["address"], k) {
            item["address"][k] = json!(value);
        }
    }
    let hours = pirgano_fetch::extract::schema_hours(v);
    if !hours.is_empty() {
        item["openingHours"] = json!(hours);
    }
    if item.as_object().is_some_and(|o| o.len() > 1) {
        rows[0] = item;
    } else {
        rows.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> SearchRequest {
        serde_json::from_value(json!({"category":"places","queries":["Casa Verde Roma"],"near":{"lat":41.9,"lon":12.5},"locality":"Roma"})).unwrap()
    }
    fn business() -> Value {
        json!({"@type":"Restaurant","name":"Casa Verde","address":{"addressLocality":"Roma"},"telephone":"+39 123","url":"https://example.org",
            "geo":{"latitude":"41.9001","longitude":12.5},"openingHoursSpecification":{"dayOfWeek":"https://schema.org/Friday","opens":"10:00","closes":"19:00"},"reviews":[1,2]})
    }
    #[test]
    fn schema_extraction_keeps_contact_and_ignores_unrelated_publisher() {
        let html = format!(
            r#"<script type="application/ld+json">{{"@graph":[{{"@type":"Organization","name":"Publisher","telephone":"000"}},{}]}}</script>"#,
            business()
        );
        let mut rows = pirgano_fetch::extract::extract_jsonld_by_schema(&html, &schemas());
        select(&mut rows, &request());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["telephone"], "+39 123");
        assert_eq!(rows[0]["openingHours"][0], "Friday: 10:00-19:00");
    }

    #[test]
    fn one_matching_business_only() {
        let mut rows = vec![
            business(),
            json!({"name":"Verdejo","address":{"addressLocality":"Roma"}}),
        ];
        select(&mut rows, &request());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["openingHours"][0], "Friday: 10:00-19:00");
        assert_eq!(rows[0]["telephone"], "+39 123");
        assert!(rows[0].get("reviews").is_none());
    }
    #[test]
    fn disallow_distant_or_ambiguous_branches() {
        let mut far = business();
        far["geo"]["latitude"] = json!(40.2);
        for mut rows in [
            vec![far],
            vec![business(), business()],
            vec![json!({"name":"Casa Verde","telephone":"123"})],
        ] {
            select(&mut rows, &request());
            assert!(rows.is_empty());
        }
    }
    #[test]
    fn explicit_town_can_validate_an_address_without_coordinates() {
        let mut row = business();
        row.as_object_mut().unwrap().remove("geo");
        row["url"] = json!("javascript:void(0)");
        let mut rows = vec![row];
        select(&mut rows, &request());
        assert_eq!(rows[0]["address"]["addressLocality"], "Roma");
        assert!(rows[0].get("url").is_none());
    }
}
