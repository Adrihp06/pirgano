//! Keep Unicode code point offsets and the original SQLite FTS5 schema.
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, params, params_from_iter, types::Value as Sql};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

pub fn attach(doc: &mut Value) -> Result<Vec<String>> {
    let mut refs = vec![];
    let mut texts = vec![];
    for field in [
        "description",
        "stickers",
        "comments",
        "subtitles",
        "transcript",
        "ocr",
    ] {
        let v = &doc[field];
        let rows: &[Value] = if v.is_string() {
            std::slice::from_ref(v)
        } else {
            v.as_array().map(Vec::as_slice).unwrap_or_default()
        };
        for (i, row) in rows.iter().enumerate() {
            let text = row
                .as_str()
                .or_else(|| row["text"].as_str())
                .context("invalid evidence text")?;
            let pointer = if v.is_string() {
                format!("/{field}")
            } else if row.is_string() {
                format!("/{field}/{i}")
            } else {
                format!("/{field}/{i}/text")
            };
            let chars: Vec<_> = text.chars().collect();
            let mut start = 0;
            while start < chars.len() {
                let mut end = (start + 600).min(chars.len());
                if end < chars.len() {
                    let range = start + 300..end;
                    let boundary = range.clone().rev().find(|&j| {
                        matches!(chars[j], '\n' | '。' | '！' | '？')
                            || (matches!(chars[j], '.' | '!' | '?')
                                && j + 1 < end
                                && chars[j + 1].is_whitespace())
                    });
                    if let Some(j) = boundary.or_else(|| range.rev().find(|&j| chars[j] == ' ')) {
                        end = j + 1;
                    }
                }
                let chunk: String = chars[start..end].iter().collect();
                let mut r = json!({"pointer":pointer,"start":start,"end":end,"sha256":hex::encode(Sha256::digest(chunk.as_bytes()))});
                start = end;
                if chunk.trim().is_empty() {
                    continue;
                }
                for key in ["start_ms", "end_ms", "id", "parent_id", "box", "confidence"] {
                    if let Some(val) = row.get(key) {
                        r[key] = val.clone();
                    }
                }
                r["author"] = if field == "comments" {
                    row["author"].clone()
                } else {
                    doc["author"].clone()
                };
                match field {
                    "transcript" | "ocr" => {
                        r["source"] = doc["media_source"].clone();
                        if let Some(item) = doc.get("media_item") {
                            r["item"] = item.clone();
                        }
                        if doc["media_mode"] == "thumbnail" {
                            r["thumbnail_sha256"] = doc["thumbnail"]["sha256"].clone();
                        }
                        if doc["media_mode"] == "browser" {
                            r["timeline"] = json!("tab_capture");
                            if doc["capture_verified"] == false {
                                r["capture_verified"] = json!(false);
                            }
                        }
                        if field == "transcript" {
                            r["method"] = json!("local_asr");
                            if let Some(src) = doc.get("transcript_source") {
                                r["engine"] = src["engine"].clone();
                            }
                        } else {
                            r["method"] = json!("local_ocr");
                        }
                    }
                    "comments" => {
                        r["method"] = json!(doc["comment_source"].as_str().unwrap_or("embedded"))
                    }
                    "subtitles" => {
                        r["track"] = doc
                            .get("subtitle_source")
                            .cloned()
                            .unwrap_or_else(|| json!({}))
                    }
                    _ => {}
                }
                refs.push(r);
                texts.push(chunk);
            }
        }
    }
    doc["evidence"] = Value::Array(refs);
    Ok(texts)
}

fn open(path: &Path, write: bool) -> Result<Connection> {
    if write {
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        ensure!(
            opts.open(path)?.metadata()?.is_file(),
            "expected regular SQLite file"
        );
    }
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let conn = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    conn.pragma_update(None, "trusted_schema", false)?;
    Ok(conn)
}
pub fn save(path: &Path, doc: &Value, texts: &[String]) -> Result<()> {
    let mut conn = open(path, true)?;
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS records(source TEXT PRIMARY KEY,payload TEXT);
    CREATE VIRTUAL TABLE IF NOT EXISTS passages USING fts5(source UNINDEXED,n UNINDEXED,text);",
    )?;
    let key = doc
        .get("archive_key")
        .unwrap_or(&doc["source"])
        .as_str()
        .context("missing archive key")?;
    tx.execute(
        "INSERT OR REPLACE INTO records VALUES(?,?)",
        params![key, doc.to_string()],
    )?;
    tx.execute("DELETE FROM passages WHERE source=?", [key])?;
    {
        let mut stmt = tx.prepare("INSERT INTO passages VALUES(?,?,?)")?;
        for (i, text) in texts.iter().enumerate() {
            stmt.execute(params![key, i, text])?;
        }
    }
    Ok(tx.commit()?)
}
pub fn lookup(path: &Path, source: Option<&str>, query: &str, limit: usize) -> Result<Value> {
    let db = open(path, false)?;
    if let Some(key) = source {
        let payload: String = db
            .query_row("SELECT payload FROM records WHERE source=?", [key], |r| {
                r.get(0)
            })
            .context("no archived record for this exact source")?;
        return Ok(serde_json::from_str(&payload)?);
    }
    let tokens: Vec<_> = regex::Regex::new(r"[\p{L}\p{N}]+")?
        .find_iter(query)
        .map(|m| m.as_str())
        .collect();
    ensure!(
        query.chars().count() <= 512 && (1..=32).contains(&tokens.len()),
        "supply 1 to 32 search terms"
    );
    let (clause, mut args) = if query.chars().any(
        |c| matches!(c,'\u{3040}'..='\u{30ff}'|'\u{3400}'..='\u{9fff}'|'\u{ac00}'..='\u{d7af}'),
    ) {
        (
            vec!["instr(lower(text),lower(?))>0"; tokens.len()].join(" AND "),
            tokens.into_iter().map(|t| Sql::Text(t.into())).collect(),
        )
    } else {
        (
            "passages MATCH ? ORDER BY rank".into(),
            vec![Sql::Text(
                tokens
                    .iter()
                    .map(|s| format!("\"{s}\""))
                    .collect::<Vec<_>>()
                    .join(" AND "),
            )],
        )
    };
    args.push(Sql::Integer(limit as i64));
    let mut stmt = db.prepare(&format!(
        "SELECT source,n,text FROM passages WHERE {clause} LIMIT ?"
    ))?;
    let mut rows = stmt.query(params_from_iter(args))?;
    let mut results = vec![];
    let mut doc = Value::Null;
    let mut last = None;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let n: usize = row.get(1)?;
        if last.as_ref() != Some(&key) {
            let raw: String =
                db.query_row("SELECT payload FROM records WHERE source=?", [&key], |r| {
                    r.get(0)
                })?;
            doc = serde_json::from_str(&raw)?;
            last = Some(key);
        }
        let mut hit = json!({"source":doc["source"],"captured_at":doc["captured_at"],"origin":doc["origin"],"evidence":doc["evidence"][n],"text":row.get::<_,String>(2)?});
        if let Some(key) = doc.get("archive_key") {
            hit["archive_key"] = key.clone();
        }
        results.push(hit);
    }
    Ok(json!({"results":results}))
}
