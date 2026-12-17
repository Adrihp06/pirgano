//! Convert local fusion records and external grades into a replay dataset.
use super::*;

pub fn build(dir: &Path, grades: &Path, count: usize) -> Result<V> {
    ensure!(count > 0, "positive query count required");
    let grades = read(grades)?;
    ensure!(grades.is_object(), "expected query-tab-url grade map");
    let mut records = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|s| s == "json") && path.is_file() {
            let rec = read(&path)?;
            let q = rec["queries"][0]
                .as_str()
                .context("missing query")?
                .to_owned();
            records.push((q, path, rec));
        }
    }
    records.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    ensure!(!records.is_empty(), "empty recording directory");
    let mut cases = vec![];
    for (q, _, mut rec) in records.into_iter().take(count) {
        let mut batches = vec![];
        let mut scores = json!({});
        for batch in rec["batches"].as_array().context("missing batches")? {
            let mut kept = vec![];
            for hit in batch[1].as_array().context("missing hits")? {
                let url = hit["url"].as_str().context("missing URL")?;
                if url.contains("bsky.app/profile") || url.contains("/@") {
                    continue;
                }
                let mut row = hit.clone();
                row["snippet"] = json!(
                    hit["snippet"]
                        .as_str()
                        .context("missing snippet")?
                        .chars()
                        .take(200)
                        .collect::<String>()
                );
                let key = format!("{q}\t{url}");
                let grade = grades
                    .get(key)
                    .map_or(Some(0), V::as_u64)
                    .context("invalid grade")?;
                ensure!(grade <= 2, "expected grade 0, 1 or 2");
                scores[url] = json!(grade);
                kept.push(row);
                if kept.len() == 10 {
                    break;
                }
            }
            if !kept.is_empty() {
                batches.push(json!([batch[0], kept]));
            }
        }
        rec["batches"] = json!(batches);
        cases.push(json!({"record":rec,"grades":scores}));
    }
    Ok(
        json!({"about":"Recorded general searches + external grades (0/1/2). See pirgano-eval fixtures.","cases":cases}),
    )
}

#[test]
fn filters_handles_before_limiting_and_keeps_unicode() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("input");
    fs::create_dir(&input)?;
    let grades = dir.path().join("grades.json");
    write(&grades, &json!({"query\thttps://example.org/0":2}))?;
    let mut hits = vec![json!({"url":"https://example.org/@name","snippet":"hidden"})];
    hits.extend(
        (0..11)
            .map(|i| json!({"url":format!("https://example.org/{i}"),"snippet":"旅".repeat(220)})),
    );
    write(
        &input.join("rec.json"),
        &json!({"queries":["query"],"batches":[["engine",hits]]}),
    )?;
    let result = build(&input, &grades, 1)?;
    let case = &result["cases"][0];
    assert_eq!(case["grades"].as_object().unwrap().len(), 10);
    assert_eq!(case["grades"]["https://example.org/0"], 2);
    assert_eq!(
        case["record"]["batches"][0][1][0]["snippet"],
        "旅".repeat(200)
    );
    assert!(!case.to_string().contains("@name"));
    Ok(())
}
