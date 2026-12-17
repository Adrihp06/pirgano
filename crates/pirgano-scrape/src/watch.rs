//! One polling cycle. Persist only complete snapshots, scoped by input and recipe.
use super::{Fields, Request, scrape};
use anyhow::{Context, Result, ensure};
use pirgano_fetch::Fetcher;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

type Rows = BTreeMap<String, Fields>;
#[derive(Default, Serialize, Deserialize)]
struct Snapshot {
    rows: Rows,
    documents: Rows,
}

fn same_values(a: &Fields, b: &Fields) -> bool {
    // Older snapshots lack the listing digest. The extracted fields and
    // _source already carry real changes independent of provenance format.
    fn values(row: &Fields) -> impl Iterator<Item = (&String, &String)> {
        row.iter()
            .filter(|(key, _)| !matches!(key.as_str(), "_listing_provenance" | "_listing_sha256"))
    }
    values(a).eq(values(b))
}

fn diff(old: &Rows, new: &Rows) -> Value {
    let mut changes = vec![];
    for (id, row) in new {
        match old.get(id) {
            None => changes.push(json!({"kind":"added","id":id,"row":row})),
            Some(prev) if !same_values(prev, row) => {
                changes.push(json!({"kind":"updated","id":id,"previous":prev,"row":row}))
            }
            _ => {}
        }
    }
    for (id, row) in old {
        if !new.contains_key(id) {
            changes.push(json!({"kind":"removed","id":id,"previous":row}));
        }
    }
    Value::Array(changes)
}

pub async fn poll(
    fetcher: &Fetcher,
    dir: &Path,
    request: Request,
    id_field: Option<&str>,
    changes_only: bool,
) -> Result<Value> {
    ensure!(
        request.recipe.output_tokens.is_none(),
        "watch requires complete snapshots, use changes_only instead of output_tokens"
    );
    let pdf = request.recipe.pdf.clone();
    let key = id_field
        .or(pdf.as_deref())
        .context("watch needs a stable --key field or a PDF URL field")?;
    ensure!(
        request.recipe.fields.contains_key(key) || request.recipe.captures.contains_key(key),
        "unknown identity field {key}"
    );
    let scope = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(&request, key))?)
    );
    std::fs::create_dir_all(dir)?;
    let path = dir.join("watch.sqlite3");
    let (revision, previous) = {
        let db = Connection::open(&path)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS snapshots(scope TEXT PRIMARY KEY, rev INTEGER NOT NULL, payload TEXT NOT NULL)")?;
        let saved: Option<(i64, String)> = db
            .query_row(
                "SELECT rev,payload FROM snapshots WHERE scope=?1",
                [&scope],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match saved {
            Some((rev, text)) => (rev, serde_json::from_str::<Snapshot>(&text)?),
            None => (0, Snapshot::default()),
        }
    };
    let listing_fields = request.recipe.fields.clone();
    let mut out = scrape(fetcher, request, Some(&previous.documents)).await?;
    ensure!(
        !out.truncated && out.warnings.is_empty(),
        "incomplete scan, snapshot unchanged: {:?} (truncated={})",
        out.warnings,
        out.truncated
    );
    let mut next = Snapshot::default();
    for mut row in out.rows.drain(..) {
        ensure!(
            !row.contains_key("_error") && !row.contains_key("_missing"),
            "incomplete document, snapshot unchanged: {:?}",
            row.get("_error").or_else(|| row.get("_missing"))
        );
        let id = row
            .get(key)
            .filter(|v| !v.trim().is_empty())
            .with_context(|| format!("empty identity field {key}"))?
            .clone();
        if let Some(url) = pdf.as_ref().and_then(|k| row.get(k)) {
            let mut fields = row.clone();
            fields.retain(|name, _| {
                !listing_fields.contains_key(name)
                    && !matches!(
                        name.as_str(),
                        "_source"
                            | "_listing_provenance"
                            | "_listing_sha256"
                            | "_document_conflicts"
                            | "_invalid"
                            | "_conflicts"
                    )
            });
            next.documents.insert(url.clone(), fields);
        }
        row.retain(|k, _| !k.starts_with("_watch_"));
        ensure!(
            next.rows.insert(id, row).is_none(),
            "duplicate identity, choose a unique --key"
        );
    }
    let changes = diff(&previous.rows, &next.rows);
    let payload = serde_json::to_string(&next)?;
    let db = Connection::open(&path)?;
    let written = if revision == 0 {
        db.execute(
            "INSERT OR IGNORE INTO snapshots VALUES(?1,1,?2)",
            params![scope, payload],
        )?
    } else {
        db.execute(
            "UPDATE snapshots SET rev=rev+1,payload=?2 WHERE scope=?1 AND rev=?3",
            params![scope, payload, revision],
        )?
    };
    ensure!(written == 1, "another poll updated this snapshot, retry");
    let mut report =
        json!({"initial":revision==0,"pages":out.pages,"count":next.rows.len(),"changes":changes});
    if !changes_only {
        report["rows"] = serde_json::to_value(next.rows.into_values().collect::<Vec<_>>())?;
    }
    Ok(report)
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Poll {
    /// Same url, inline recipe and limits as web_scrape. Reuse unchanged for later polls.
    pub request: Request,
    /// Unique field name for matching rows. Defaults to the PDF field.
    pub key: Option<String>,
    #[serde(default)]
    pub changes_only: bool,
}
impl Poll {
    pub async fn run(self, fetcher: &Fetcher, dir: &Path) -> Result<Value> {
        poll(
            fetcher,
            dir,
            self.request,
            self.key.as_deref(),
            self.changes_only,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_changes_without_reordering_noise() {
        let row = |v: &str| Fields::from([("amount".into(), v.into())]);
        let old = Rows::from([("a".into(), row("1")), ("b".into(), row("2"))]);
        let mut upgraded = old.clone();
        let updated = upgraded.get_mut("a").unwrap();
        updated.insert("_listing_provenance".into(), "new format".into());
        updated.insert("_listing_sha256".into(), "digest".into());
        assert_eq!(diff(&old, &upgraded), json!([]));
        let new = Rows::from([("a".into(), row("3")), ("c".into(), row("2"))]);
        assert_eq!(diff(&old, &old), json!([]));
        let changes = diff(&old, &new);
        assert_eq!(changes[0]["kind"], "updated");
        assert_eq!(changes[1]["kind"], "added");
        assert_eq!(changes[2]["kind"], "removed");
    }
}
