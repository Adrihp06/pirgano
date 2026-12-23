use chrono::Utc;
use moka::future::Cache;
use pirgano_core::{FetchedPage, PirganoError, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Expired pages stay this long, because their ETag can still save a download.
const STALE_PAGE_SECS: i64 = 30 * 86_400;

#[derive(Debug, Clone)]
pub struct CachedPageEntry {
    pub page: FetchedPage,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub expires_at: i64,
    /// Whether the read looked for links, so that an empty list means there are none.
    pub links_extracted: bool,
}

#[derive(Clone)]
pub struct CacheStore {
    directory: Option<std::path::PathBuf>,
    pacing_directory: Option<std::path::PathBuf>,
    page_l1: Cache<String, CachedPageEntry>,
    kv_l1: Cache<String, (String, i64)>,
    db: Arc<Mutex<Connection>>,
}

/// SQLite keeps its own state consistent, so a panic elsewhere must not disable the cache.
fn lock(db: &Mutex<Connection>) -> MutexGuard<'_, Connection> {
    db.lock().unwrap_or_else(PoisonError::into_inner)
}

impl CacheStore {
    pub fn open(cache_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(cache_dir)?;
        let db_path = cache_dir.join("pirgano_cache.db");
        let conn = Connection::open(&db_path)
            .map_err(|e| PirganoError::Cache(format!("open sqlite {}: {e}", db_path.display())))?;

        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA temp_store = MEMORY;
             CREATE TABLE IF NOT EXISTS page_cache (
                 url TEXT PRIMARY KEY,
                 page_json TEXT NOT NULL,
                 etag TEXT,
                 last_modified TEXT,
                 expires_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS kv_cache (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL,
                 expires_at INTEGER NOT NULL
             );",
        )
        .map_err(|e| PirganoError::Cache(format!("init schema: {e}")))?;
        Self::add_links_column(&conn)
            .map_err(|e| PirganoError::Cache(format!("update schema: {e}")))?;

        Ok(Self {
            directory: Some(cache_dir.to_owned()),
            pacing_directory: None,
            page_l1: Cache::builder()
                .max_capacity(512)
                .time_to_live(Duration::from_secs(1_800))
                .build(),
            kv_l1: Cache::builder()
                .max_capacity(1_024)
                .time_to_live(Duration::from_secs(600))
                .build(),
            db: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()
            .map_err(|e| PirganoError::Cache(format!("open in-memory sqlite: {e}")))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS page_cache (
                 url TEXT PRIMARY KEY,
                 page_json TEXT NOT NULL,
                 etag TEXT,
                 last_modified TEXT,
                 expires_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS kv_cache (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL,
                 expires_at INTEGER NOT NULL
             );",
        )
        .map_err(|e| PirganoError::Cache(format!("init in-memory schema: {e}")))?;
        Self::add_links_column(&conn)
            .map_err(|e| PirganoError::Cache(format!("update in-memory schema: {e}")))?;

        Ok(Self {
            directory: None,
            pacing_directory: None,
            page_l1: Cache::builder()
                .max_capacity(256)
                .time_to_live(Duration::from_secs(600))
                .build(),
            kv_l1: Cache::builder()
                .max_capacity(512)
                .time_to_live(Duration::from_secs(300))
                .build(),
            db: Arc::new(Mutex::new(conn)),
        })
    }

    /// Files from earlier versions lack this column, and those versions can still use the file:
    /// they name the columns they write, and the default is what they know, "not extracted".
    fn add_links_column(conn: &Connection) -> rusqlite::Result<()> {
        let missing = || {
            conn.prepare("SELECT links_extracted FROM page_cache")
                .is_err()
        };
        if missing()
            && let Err(error) = conn.execute_batch(
                "ALTER TABLE page_cache ADD COLUMN links_extracted INTEGER NOT NULL DEFAULT 0",
            )
            // Another process may have added it in between.
            && missing()
        {
            return Err(error);
        }
        Ok(())
    }

    /// Profiles can coordinate request pacing without sharing cached content.
    pub fn with_pacing_directory(mut self, root: std::path::PathBuf) -> Self {
        self.pacing_directory = Some(root);
        self
    }

    pub fn pacing_directory(&self) -> Option<&Path> {
        self.pacing_directory
            .as_deref()
            .or_else(|| self.directory())
    }

    pub fn directory(&self) -> Option<&Path> {
        self.directory.as_deref()
    }

    /// Delete entries nobody can use any more, at most once a day per cache file. SQLite reuses
    /// the freed space, so the file stops growing with every page and query ever seen.
    fn prune(conn: &Connection, now: i64) -> rusqlite::Result<()> {
        let today = now / 86_400;
        let last: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if last == today {
            return Ok(());
        }
        conn.execute("DELETE FROM kv_cache WHERE expires_at <= ?1", params![now])?;
        conn.execute(
            "DELETE FROM page_cache WHERE expires_at <= ?1",
            params![now - STALE_PAGE_SECS],
        )?;
        // Marked last, so that a failed deletion is tried again on the next write.
        conn.execute_batch(&format!("PRAGMA user_version = {today}"))
    }

    /// Returns cached page entry even if expired (so callers can use ETag/If-Modified-Since).
    pub async fn get_page(&self, canonical_url: &str) -> Option<CachedPageEntry> {
        if let Some(hit) = self.page_l1.get(canonical_url).await {
            return Some(hit);
        }

        let db = self.db.clone();
        let key = canonical_url.to_string();
        let res = tokio::task::spawn_blocking(move || -> Option<CachedPageEntry> {
            let conn = lock(&db);
            let row: Option<(String, Option<String>, Option<String>, i64, bool)> = conn
                .query_row(
                    "SELECT page_json, etag, last_modified, expires_at, links_extracted FROM page_cache WHERE url = ?1",
                    params![key],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .ok()?;
            let (json, etag, last_modified, expires_at, links_extracted) = row?;
            let page: FetchedPage = serde_json::from_str(&json).ok()?;
            Some(CachedPageEntry {
                page,
                etag,
                last_modified,
                expires_at,
                links_extracted,
            })
        })
        .await
        .ok()?;

        if let Some(entry) = &res {
            self.page_l1
                .insert(canonical_url.to_string(), entry.clone())
                .await;
        }
        res
    }

    pub async fn put_page(
        &self,
        canonical_url: &str,
        page: &FetchedPage,
        etag: Option<String>,
        last_modified: Option<String>,
        links_extracted: bool,
        ttl_secs: u64,
    ) {
        let now = Utc::now().timestamp();
        let expires_at = now + ttl_secs as i64;
        let entry = CachedPageEntry {
            page: page.clone(),
            etag: etag.clone(),
            last_modified: last_modified.clone(),
            expires_at,
            links_extracted,
        };
        self.page_l1.insert(canonical_url.to_string(), entry).await;

        let Ok(json) = serde_json::to_string(page) else {
            return;
        };
        let db = self.db.clone();
        let key = canonical_url.to_string();
        let _ = tokio::task::spawn_blocking(move || {
            {
                let conn = lock(&db);
                let _ = conn.execute(
                    "INSERT OR REPLACE INTO page_cache (url, page_json, etag, last_modified, expires_at, updated_at, links_extracted)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![key, json, etag, last_modified, expires_at, now, links_extracted],
                );
                let _ = Self::prune(&conn, now);
            }
        })
        .await;
    }

    pub async fn get_kv(&self, key: &str) -> Option<String> {
        let now = Utc::now().timestamp();
        if let Some((v, expires_at)) = self.kv_l1.get(key).await
            && expires_at > now
        {
            return Some(v);
        }

        let db = self.db.clone();
        let k = key.to_string();
        let val = tokio::task::spawn_blocking(move || -> Option<(String, i64)> {
            let conn = lock(&db);
            conn.query_row(
                "SELECT value, expires_at FROM kv_cache WHERE key = ?1 AND expires_at > ?2",
                params![k, now],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()?
        })
        .await
        .ok()?;

        if let Some(v) = &val {
            self.kv_l1.insert(key.to_string(), v.clone()).await;
        }
        val.map(|(v, _)| v)
    }

    pub async fn put_kv(&self, key: &str, value: &str, ttl_secs: u64) {
        let expires_at = Utc::now()
            .timestamp()
            .saturating_add(i64::try_from(ttl_secs).unwrap_or(i64::MAX));
        self.kv_l1
            .insert(key.to_string(), (value.to_string(), expires_at))
            .await;
        let db = self.db.clone();
        let k = key.to_string();
        let v = value.to_string();
        let _ = tokio::task::spawn_blocking(move || {
            let conn = lock(&db);
            if let Err(error) = conn.execute(
                "INSERT OR REPLACE INTO kv_cache (key, value, expires_at) VALUES (?1, ?2, ?3)",
                params![k, v, expires_at],
            ) {
                tracing::warn!(%error, "Could not persist cache entry");
            }
            let _ = Self::prune(&conn, Utc::now().timestamp());
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn memory_cache_respects_each_records_expiration() {
        let cache = CacheStore::open_in_memory().unwrap();
        cache.put_kv("a", "valid", 60).await;
        assert_eq!(cache.get_kv("a").await.as_deref(), Some("valid"));
        cache.put_kv("a", "expired", 0).await;
        assert!(cache.get_kv("a").await.is_none());
    }

    #[tokio::test]
    async fn a_panic_elsewhere_does_not_disable_the_cache() {
        let cache = CacheStore::open_in_memory().unwrap();
        let db = cache.db.clone();
        let broken = std::thread::spawn(move || {
            let _conn = db.lock().unwrap();
            panic!("while holding the lock")
        });
        assert!(broken.join().is_err() && cache.db.is_poisoned());
        cache.put_kv("a", "kept", 60).await;
        cache.kv_l1.invalidate_all();
        assert_eq!(cache.get_kv("a").await.as_deref(), Some("kept"));
    }

    #[tokio::test]
    async fn caches_from_earlier_versions_are_kept_and_shared() {
        let dir = tempfile::tempdir().unwrap();
        let page = r#"{"url":"https://a.example/","final_url":"https://a.example/","domain":"a.example","status":"ok","extraction_quality":1.0,"content":"words","token_count":1,"cached":false,"latency_ms":1,"source_trust":"untrusted_web"}"#;
        let old_write = "INSERT OR REPLACE INTO page_cache (url, page_json, etag, last_modified, expires_at, updated_at)
             VALUES (?1, ?2, 'v1', NULL, 9999999999, 0)";
        let conn = Connection::open(dir.path().join("pirgano_cache.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE page_cache (url TEXT PRIMARY KEY, page_json TEXT NOT NULL, etag TEXT,
                 last_modified TEXT, expires_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)",
        )
        .unwrap();
        conn.execute(old_write, params!["before", page]).unwrap();
        for _ in 0..2 {
            CacheStore::open(dir.path()).unwrap();
        }
        // An earlier version still running writes to the new file too.
        conn.execute(old_write, params!["after", page]).unwrap();
        let cache = CacheStore::open(dir.path()).unwrap();
        for key in ["before", "after"] {
            let entry = cache.get_page(key).await.expect(key);
            assert_eq!(entry.etag.as_deref(), Some("v1"));
            assert!(!entry.links_extracted);
            cache
                .put_page(key, &entry.page, entry.etag, None, true, 60)
                .await;
        }
        let reopened = CacheStore::open(dir.path()).unwrap();
        assert!(reopened.get_page("before").await.unwrap().links_extracted);
    }

    #[test]
    fn daily_pruning_keeps_live_entries_and_pages_that_can_be_revalidated() {
        let cache = CacheStore::open_in_memory().unwrap();
        let conn = cache.db.lock().unwrap();
        let now = 1_000 * 86_400;
        let fill = |tag: &str| {
            for (name, expires) in [("live", now + 60), ("stale", now - 60), ("old", 0)] {
                conn.execute(
                    "INSERT INTO kv_cache VALUES (?1, '', ?2)",
                    params![format!("{name}{tag}"), expires],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO page_cache VALUES (?1, '', NULL, NULL, ?2, 0, 0)",
                    params![format!("{name}{tag}"), expires],
                )
                .unwrap();
            }
        };
        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        fill("1");
        CacheStore::prune(&conn, now).unwrap();
        assert_eq!((count("kv_cache"), count("page_cache")), (1, 2));
        // The same day only pays for one check.
        fill("2");
        CacheStore::prune(&conn, now + 10).unwrap();
        assert_eq!((count("kv_cache"), count("page_cache")), (4, 5));
        CacheStore::prune(&conn, now + 86_400).unwrap();
        assert_eq!((count("kv_cache"), count("page_cache")), (0, 4));
    }

    #[test]
    fn a_failed_pruning_is_retried_the_same_day() {
        let cache = CacheStore::open_in_memory().unwrap();
        let conn = cache.db.lock().unwrap();
        conn.execute_batch(
            "INSERT INTO kv_cache VALUES ('old', '', 0);
             INSERT INTO page_cache VALUES ('old', '', NULL, NULL, 0, 0, 0);
             CREATE TRIGGER busy BEFORE DELETE ON page_cache
             BEGIN SELECT RAISE(ABORT, 'busy'); END;",
        )
        .unwrap();
        let now = 1_000 * 86_400;
        assert!(CacheStore::prune(&conn, now).is_err());
        conn.execute_batch("DROP TRIGGER busy").unwrap();
        CacheStore::prune(&conn, now).unwrap();
        let left: i64 = conn
            .query_row("SELECT count(*) FROM page_cache", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }
}
