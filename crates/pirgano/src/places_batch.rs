//! Stream one place request at a time through the same provider pool.
use anyhow::{Result, ensure};
use pirgano_core::{SearchCategory, SearchRequest};
use pirgano_retrieval::ResearchEngine;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn request(mut row: Value) -> Result<SearchRequest> {
    let fields = row
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("expected a JSON object"))?;
    if let Some(q) = fields.remove("query") {
        ensure!(
            !fields.contains_key("queries"),
            "provide query or queries, not both"
        );
        fields.insert("queries".into(), json!([q]));
    }
    if fields.contains_key("lat") || fields.contains_key("lon") {
        ensure!(
            !fields.contains_key("near"),
            "provide lat and lon or near, not both"
        );
        ensure!(
            fields.contains_key("lat") && fields.contains_key("lon"),
            "both lat and lon are required"
        );
        let lat = fields.remove("lat");
        let lon = fields.remove("lon");
        fields.insert("near".into(), json!({"lat":lat,"lon":lon,"radius_km":5.0}));
    }
    let mut req: SearchRequest = serde_json::from_value(row)?;
    ensure!(
        matches!(req.category, SearchCategory::Auto | SearchCategory::Places),
        "expected category places"
    );
    ensure!(
        req.queries.iter().any(|q| !q.trim().is_empty()),
        "empty query"
    );
    if let Some(near) = req.near {
        ensure!(
            (-90.0..=90.0).contains(&near.lat) && (-180.0..=180.0).contains(&near.lon),
            "invalid coordinates"
        );
    }
    req.category = SearchCategory::Places;
    req.batch = true;
    Ok(req)
}

pub async fn run(engine: &ResearchEngine) -> Result<()> {
    let mut out = std::io::stdout().lock();
    for (index, line) in std::io::stdin().lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let row = serde_json::from_str::<Value>(&line);
        let id = row.as_ref().ok().and_then(|v| v.get("id")).cloned();
        let mut response = match row.map_err(anyhow::Error::from).and_then(request) {
            Ok(req) => serde_json::to_value(engine.search_with_fetch(&req).await)?,
            Err(error) => json!({"error":error.to_string()}),
        };
        response["line"] = json!(index + 1);
        if let Some(id) = id {
            response["id"] = id;
        }
        serde_json::to_writer(&mut out, &response)?;
        writeln!(out)?;
        out.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn supported_inputs() {
        let r = request(json!({"query":"Porta","lat":41.2,"lon":2.1,"place_type":"park"})).unwrap();
        assert_eq!(r.category, SearchCategory::Places);
        assert!(r.batch);
        assert_eq!(r.queries, ["Porta"]);
        assert_eq!(r.near.unwrap().radius_km, 5.0);
        let r=request(json!({"queries":["Porta"],"near":{"lat":42,"lon":1,"radius_km":1},"time_budget_ms":800})).unwrap();
        assert_eq!(r.near.unwrap().radius_km, 1.0);
        assert_eq!(r.time_budget_ms, Some(800));
    }
    #[test]
    fn bad_rows_do_not_trigger_searches() {
        for row in [
            json!({"query":""}),
            json!({"query":"a","lat":1}),
            json!({"query":"a","category":"news"}),
            json!({"query":"a","queries":["b"]}),
            json!({"query":"a","lon":181,"lat":0}),
        ] {
            assert!(request(row).is_err());
        }
    }
}
