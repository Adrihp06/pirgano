//! The page cache of Pírgano: same file, same table.
use crate::page::Page;
use rusqlite::{Connection, params};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn open(path: &str) -> rusqlite::Result<Connection> {
    let c = Connection::open(path)?;
    c.busy_timeout(Duration::from_secs(5))?;
    c.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
         CREATE TABLE IF NOT EXISTS page_cache (url TEXT PRIMARY KEY, page_json TEXT NOT NULL, etag TEXT, last_modified TEXT, expires_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)",
    )?;
    Ok(c)
}

pub fn find(path: &str, key: &str) -> Option<Page> {
    if path.is_empty() {
        return None;
    }
    let c = open(path).ok()?;
    let (json, until): (String, i64) = c
        .query_row("SELECT page_json, expires_at FROM page_cache WHERE url = ?1", params![key], |r| Ok((r.get(0)?, r.get(1)?)))
        .ok()?;
    if until <= now() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(&json).ok()?;
    Some(Page { title: v["title"].as_str()?.into(), markdown: v["content"].as_str()?.into() })
}

/// Whether the page was kept. A failed cache never loses the page.
pub fn keep(path: &str, key: &str, json: &str) -> bool {
    let put = || -> rusqlite::Result<usize> {
        open(path)?.execute(
            "INSERT OR REPLACE INTO page_cache (url, page_json, etag, last_modified, expires_at, updated_at) VALUES (?1, ?2, NULL, NULL, ?3, ?4)",
            params![key, json, now() + 3600, now()],
        )
    };
    put().is_ok()
}
