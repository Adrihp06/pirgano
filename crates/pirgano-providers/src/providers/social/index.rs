//! A profile's local corpus is independent of request and robots caches.
//! Only observed results are stored. No queries, HTML, cookies or credentials.
use super::{CacheStore, PirganoError, ProviderQuery, RawHit, Result, SearchProvider};
use async_trait::async_trait;
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

const INDEXED_RETENTION: i64 = 7 * 86400;
const RETENTION: i64 = 30 * 86400;
const REFRESH: i64 = 6 * 3600;

#[derive(Default, Debug)]
pub(super) struct Metrics {
    pub author: String,
    pub views: i64,
}

pub(super) struct Detail {
    pub hit: RawHit,
    pub boost: f64,
}

pub(super) struct Index {
    path: Option<PathBuf>,
    db: Mutex<Option<Connection>>,
}

pub(super) struct Local(pub Arc<Index>);

fn open(path: Option<&PathBuf>) -> rusqlite::Result<Connection> {
    let mut conn = match path {
        Some(p) => Connection::open(p)?,
        None => Connection::open_in_memory()?,
    };
    // Keep contention bounded inside the provider deadline.
    conn.busy_timeout(std::time::Duration::from_secs(1))?;
    // Like CacheStore, this is a rebuildable cache. One transaction avoids a
    // separate disk sync per table, index and trigger on first use.
    conn.execute_batch("
        PRAGMA journal_mode=WAL;
        PRAGMA synchronous=NORMAL;
        BEGIN;
        CREATE TABLE IF NOT EXISTS docs(
          id INTEGER PRIMARY KEY, url TEXT UNIQUE NOT NULL, site TEXT NOT NULL,
          title TEXT NOT NULL, snippet TEXT NOT NULL, published INTEGER,
          origin TEXT NOT NULL, seen INTEGER NOT NULL, verified INTEGER,
          author TEXT, views INTEGER, byline TEXT, views_verified INTEGER
        );
        CREATE INDEX IF NOT EXISTS docs_seen ON docs(seen);
        CREATE INDEX IF NOT EXISTS creators ON docs(site,author,published);
        CREATE VIRTUAL TABLE IF NOT EXISTS social_fts USING fts5(
          title,snippet,url,content='docs',content_rowid='id',tokenize='unicode61 remove_diacritics 2'
        );
        CREATE TRIGGER IF NOT EXISTS docs_ai AFTER INSERT ON docs BEGIN
          INSERT INTO social_fts(rowid,title,snippet,url) VALUES(new.id,new.title,new.snippet,new.url);
        END;
        CREATE TRIGGER IF NOT EXISTS docs_ad AFTER DELETE ON docs BEGIN
          INSERT INTO social_fts(social_fts,rowid,title,snippet,url)
          VALUES('delete',old.id,old.title,old.snippet,old.url);
        END;
        CREATE TRIGGER IF NOT EXISTS docs_au AFTER UPDATE OF title,snippet ON docs
        WHEN old.title != new.title OR old.snippet != new.snippet BEGIN
          INSERT INTO social_fts(social_fts,rowid,title,snippet,url)
          VALUES('delete',old.id,old.title,old.snippet,old.url);
          INSERT INTO social_fts(rowid,title,snippet,url) VALUES(new.id,new.title,new.snippet,new.url);
        END;
        COMMIT;
    ")?;
    // Older indexes store a machine ID in author. Never present it as a byline.
    let has_column = |db: &Connection, name: &str| {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('docs') WHERE name=?1)",
            [name],
            |r| r.get::<_, bool>(0),
        )
    };
    if !has_column(&conn, "byline")? || !has_column(&conn, "views_verified")? {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // Another process may have upgraded the database before we obtained the lock.
        if !has_column(&tx, "byline")? {
            tx.execute("ALTER TABLE docs ADD COLUMN byline TEXT", [])?;
        }
        if !has_column(&tx, "views_verified")? {
            tx.execute("ALTER TABLE docs ADD COLUMN views_verified INTEGER", [])?;
            // Before 0.2.1, a verified refresh replaced or cleared the count.
            tx.execute(
                "UPDATE docs SET views_verified=verified WHERE views IS NOT NULL",
                [],
            )?;
        }
        tx.commit()?;
    }
    Ok(conn)
}

impl Index {
    pub fn new(cache: &CacheStore) -> Arc<Self> {
        Arc::new(Self {
            path: cache.directory().map(|dir| dir.join("social.sqlite3")),
            db: Mutex::new(None),
        })
    }

    async fn with_db<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T> {
        let this = self.clone();
        let err = |e: String| PirganoError::Cache(format!("social index: {e}"));
        tokio::task::spawn_blocking(move || {
            let mut slot = this.db.lock().unwrap_or_else(PoisonError::into_inner);
            if slot.is_none() {
                *slot = Some(open(this.path.as_ref()).map_err(|e| err(e.to_string()))?);
            }
            f(slot.as_mut().unwrap()).map_err(|e| err(e.to_string()))
        })
        .await
        .map_err(|e| err(e.to_string()))?
    }

    // Index snippets never overwrite verified metadata or advance the verification clock.
    pub async fn save(
        self: &Arc<Self>,
        site: &'static str,
        origin: &'static str,
        hits: &[RawHit],
        verified_url: Option<&str>,
        metrics: Option<Metrics>,
    ) -> Result<()> {
        if hits.is_empty() {
            return Ok(());
        }
        let verified_url = verified_url.map(str::to_owned);
        let hits = hits.to_vec();
        self.with_db(move |db| {
            let now = Utc::now().timestamp();
            let tx = db.transaction()?;
            tx.execute(
                "DELETE FROM docs WHERE seen < ?1 OR verified < ?1 OR (verified IS NULL AND seen < ?2)",
                [now - RETENTION, now - INDEXED_RETENTION],
            )?;

            for h in hits {
                let verified = (verified_url.as_ref() == Some(&h.url)).then_some(now);
                let metrics = verified.and(metrics.as_ref());
                tx.execute("INSERT INTO docs(url,site,title,snippet,published,origin,seen,verified,author,views,byline,views_verified)
                    VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,CASE WHEN ?10 IS NOT NULL THEN ?8 END)
                    ON CONFLICT(url) DO UPDATE SET
                    seen=CASE WHEN excluded.verified IS NULL THEN docs.seen ELSE excluded.seen END,
                    title=CASE WHEN excluded.verified IS NOT NULL OR docs.verified IS NULL THEN excluded.title ELSE docs.title END,
                    snippet=CASE WHEN excluded.verified IS NOT NULL OR docs.verified IS NULL THEN excluded.snippet ELSE docs.snippet END,
                    published=CASE WHEN excluded.verified IS NULL THEN COALESCE(docs.published,excluded.published)
                                   ELSE COALESCE(excluded.published,docs.published) END,
                    origin=CASE WHEN excluded.verified IS NOT NULL OR docs.verified IS NULL THEN excluded.origin ELSE docs.origin END,
                    verified=COALESCE(excluded.verified,docs.verified),
                    byline=CASE WHEN excluded.author IS NOT NULL AND docs.author IS NOT NULL AND excluded.author<>docs.author
                                     THEN excluded.byline
                                WHEN excluded.verified IS NOT NULL THEN coalesce(excluded.byline,docs.byline)
                                ELSE coalesce(docs.byline,excluded.byline) END,
                    author=coalesce(excluded.author,docs.author),
                    views=coalesce(excluded.views,docs.views),
                    views_verified=coalesce(excluded.views_verified,docs.views_verified)",
                    params![
                        h.url, site,
                        h.title.chars().take(500).collect::<String>(),
                        h.snippet.chars().take(1600).collect::<String>(),
                        h.published_at.map(|d| d.timestamp()), origin, now, verified,
                        metrics.map(|m| &m.author), metrics.map(|m| m.views), h.social.as_ref().and_then(|s|s.author.as_deref())
                    ],
                )?;
            }
            tx.execute("DELETE FROM docs WHERE id IN (SELECT id FROM docs ORDER BY seen DESC,id DESC LIMIT -1 OFFSET 20000)",[])?;
            tx.commit()
        })
        .await
    }

    pub async fn recent(self: &Arc<Self>, hits: &[RawHit]) -> Result<HashMap<String, Detail>> {
        let urls: Vec<_> = hits.iter().map(|h| h.url.clone()).collect();
        self.with_db(move |db| {
            let mut stmt = db.prepare(
                "SELECT url,title,snippet,published,origin,author,views,site,verified,byline,views_verified FROM docs WHERE url=?1 AND verified>=?2",
            )?;
            let mut out = HashMap::new();
            let cutoff = Utc::now().timestamp() - REFRESH;
            for url in urls {
                if let Some(hit) = stmt
                    .query_row(params![url, cutoff], |r| detail(db, r, cutoff, false))
                    .optional()?
                {
                    out.insert(url, hit);
                }
            }
            Ok(out)
        })
        .await
    }

    pub async fn find(self: &Arc<Self>, query: &str, limit: usize) -> Result<Vec<RawHit>> {
        // Literal terms only. User input must never become FTS query syntax.
        let terms = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .take(24)
            .map(|w| format!("\"{w}\""))
            .collect::<Vec<_>>()
            .join(" AND ");
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        self.with_db(move |db| {
            let now = Utc::now().timestamp();
            let mut stmt = db.prepare("SELECT d.url,d.title,d.snippet,d.published,d.origin,d.author,d.views,d.site,d.verified,d.byline,d.views_verified,
                bm25(social_fts,5.0,1.0,0.5) AS relevance,coalesce(d.verified,d.seen)
                FROM social_fts JOIN docs d ON d.id=social_fts.rowid
                WHERE social_fts MATCH ?1 AND d.seen>=?2
                  AND (d.verified>=?2 OR (d.verified IS NULL AND d.seen>=?3))
                ORDER BY relevance,d.seen DESC,d.id DESC LIMIT 100")?;
            let mut rows = stmt.query(params![terms, now - RETENTION, now - INDEXED_RETENTION])?;
            let mut ranked = Vec::new();
            while let Some(row) = rows.next()? {
                let Detail { mut hit, boost } = detail(db, row, now - REFRESH, true)?;
                let origin: String = row.get(4)?;
                let score = -row.get::<_, f64>(11)? * boost;
                let when = chrono::DateTime::from_timestamp(row.get(12)?, 0).unwrap_or_default();
                let label = match hit.social.as_deref() {
                    Some(s) if s.verified_at.is_none() => "unverified, found",
                    Some(s) if s.stale => "stale, verified",
                    _ => "verified",
                };
                hit.snippet = format!("[Local · {origin} · {label} {}] {}", when.date_naive(), hit.snippet);
                ranked.push((score, hit));
            }
            ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
            Ok(ranked.into_iter().take(limit).map(|(_, h)| h).collect())
        })
        .await
    }
}

fn row_hit(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawHit> {
    let date = row
        .get::<_, Option<i64>>(3)?
        .and_then(|v| chrono::DateTime::from_timestamp(v, 0));
    Ok(RawHit::simple(row.get(0)?, row.get(1)?, row.get(2)?, date))
}

fn detail(
    db: &Connection,
    row: &rusqlite::Row<'_>,
    cutoff: i64,
    local: bool,
) -> rusqlite::Result<Detail> {
    let mut hit = row_hit(row)?;
    let mut boost = 1.0;
    let verified = row.get::<_, Option<i64>>(8)?;
    let fresh = verified.is_some_and(|t| t >= cutoff);
    hit.social = Some(Box::new(pirgano_core::SocialSource {
        site: row.get(7)?,
        author: row.get(9)?,
        origin: row.get(4)?,
        access: if local {
            pirgano_core::SocialAccess::Local
        } else {
            pirgano_core::SocialAccess::Direct
        },
        verified_at: verified.and_then(|ts| chrono::DateTime::from_timestamp(ts, 0)),
        stale: !fresh,
    }));
    if fresh
        && row.get::<_, Option<i64>>(10)?.is_some_and(|t| t >= cutoff)
        && let (Some(author), Some(views)) = (
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<i64>>(6)?,
        )
        && let Some((ratio, n)) = outlier(
            db,
            &row.get::<_, String>(7)?,
            &author,
            &hit.url,
            views,
            cutoff,
        )?
    {
        boost += ratio.max(1.0).log2().min(5.0) * 0.08;
        hit.snippet = format!("[{ratio:.1}× median views ({n} videos)] {}", hit.snippet);
    }
    Ok(Detail { hit, boost })
}

fn outlier(
    db: &Connection,
    site: &str,
    author: &str,
    url: &str,
    views: i64,
    cutoff: i64,
) -> rusqlite::Result<Option<(f64, usize)>> {
    let mut stmt = db.prepare_cached(
        "SELECT views FROM docs WHERE site=?1 AND author=?2 AND url<>?3 AND verified>=?4 AND views_verified>=?4
        AND views IS NOT NULL ORDER BY published DESC,verified DESC,id DESC LIMIT 20",
    )?;
    let mut values = stmt
        .query_map(params![site, author, url, cutoff], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let n = values.len();
    if n < 5 {
        return Ok(None);
    }
    values.sort_unstable();
    let median = (values[(n - 1) / 2] as f64 + values[n / 2] as f64) / 2.0;
    Ok((median > 0.0).then(|| (views as f64 / median, n)))
}

#[async_trait]
impl SearchProvider for Local {
    fn name(&self) -> &'static str {
        "social_local"
    }
    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        self.0.find(&q.query, q.limit).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hit(id: usize) -> RawHit {
        RawHit::simple(
            format!("https://www.tiktok.com/@test/video/{id}"),
            "Café volcánico".into(),
            "Canarias".into(),
            None,
        )
    }

    #[tokio::test]
    async fn literal_search_refresh_and_expiry() {
        let db = Index::new(&CacheStore::open_in_memory().unwrap());
        let mut h = hit(1);
        let save = |h: RawHit, direct: bool| {
            let db = db.clone();
            async move {
                db.save(
                    "tiktok",
                    if direct { "tiktok" } else { "bing" },
                    std::slice::from_ref(&h),
                    direct.then_some(h.url.as_str()),
                    None,
                )
                .await
                .unwrap();
            }
        };
        save(h.clone(), false).await;
        assert_eq!(db.find("CAFE + (canarias)", 10).await.unwrap().len(), 1);
        assert!(db.find("cafe OR \"nope\"*", 10).await.unwrap().is_empty());
        assert!(db.find("*", 10).await.unwrap().is_empty());
        assert!(
            db.recent(std::slice::from_ref(&h))
                .await
                .unwrap()
                .is_empty()
        );
        h.title = "Tenerife".into();
        save(h.clone(), true).await;
        save(hit(1), false).await;
        assert!(db.find("cafe", 10).await.unwrap().is_empty());
        assert_eq!(db.find("tenerife", 10).await.unwrap().len(), 1);
        assert_eq!(db.recent(std::slice::from_ref(&h)).await.unwrap().len(), 1);
        db.with_db(|c| c.execute("UPDATE docs SET verified=verified-?1", [REFRESH + 1]))
            .await
            .unwrap();
        assert!(db.recent(&[h]).await.unwrap().is_empty());
        let aged = db.find("tenerife", 10).await.unwrap().remove(0);
        let source = aged.social.unwrap();
        assert!(source.stale && source.verified_at.is_some());
        assert!(aged.snippet.contains("stale, verified"));
        db.with_db(|c| c.execute("UPDATE docs SET seen=0", []))
            .await
            .unwrap();
        assert!(db.find("tenerife", 10).await.unwrap().is_empty());
        save(hit(2), false).await;
        assert_eq!(
            db.with_db(|c| c.query_row("SELECT count(*) FROM docs", [], |r| r.get::<_, usize>(0)))
                .await
                .unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn rediscovery_does_not_refresh_unverified_links() {
        let db = Index::new(&CacheStore::open_in_memory().unwrap());
        db.save("tiktok", "bing", &[hit(1)], None, None)
            .await
            .unwrap();
        db.with_db(|c| c.execute("UPDATE docs SET seen=seen-3600", []))
            .await
            .unwrap();
        db.save("tiktok", "bing", &[hit(1)], None, None)
            .await
            .unwrap();
        let link = db.find("cafe", 1).await.unwrap().remove(0);
        let source = link.social.unwrap();
        assert!(source.stale && source.verified_at.is_none());
        assert_eq!(source.origin, "bing");
        assert!(link.snippet.contains("unverified"));
        db.with_db(|c| c.execute("UPDATE docs SET seen=seen-?1", [INDEXED_RETENTION - 1800]))
            .await
            .unwrap();
        assert!(db.find("cafe", 1).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn comparable_videos_only_and_bounded_boost() {
        let db = Index::new(&CacheStore::open_in_memory().unwrap());
        for i in 0..7 {
            let h = hit(i);
            db.save(
                "tiktok",
                "tiktok",
                std::slice::from_ref(&h),
                Some(&h.url),
                Some(Metrics {
                    author: if i == 1 { "other" } else { "test" }.into(),
                    views: if i == 0 { 10_000 } else { 100 },
                }),
            )
            .await
            .unwrap();
            if i == 5 {
                assert!(
                    db.find("cafe", 10)
                        .await
                        .unwrap()
                        .iter()
                        .all(|h| !h.snippet.contains("median"))
                );
            }
        }
        let best = db.find("cafe", 1).await.unwrap().remove(0);
        assert_eq!(best.url, hit(0).url);
        assert!(best.snippet.contains("100.0× median views (5 videos)"));
        assert_eq!(db.recent(&[hit(0)]).await.unwrap()[&best.url].boost, 1.4);
        db.with_db(|c| c.execute("UPDATE docs SET views=0 WHERE views=100", []))
            .await
            .unwrap();
        assert_eq!(db.recent(&[hit(0)]).await.unwrap()[&best.url].boost, 1.0);
    }
    #[tokio::test]
    async fn partial_refresh_retains_credit_without_refreshing_views() {
        let db = Index::new(&CacheStore::open_in_memory().unwrap());
        for i in 0..6 {
            let h = super::super::pages::credit(hit(i), super::super::Tiktok, Some("@test".into()));
            db.save(
                "tiktok",
                "tiktok",
                std::slice::from_ref(&h),
                Some(&h.url),
                Some(Metrics {
                    author: "test".into(),
                    views: if i == 0 { 10000 } else { 100 },
                }),
            )
            .await
            .unwrap();
        }
        let h = hit(0);
        assert!(db.recent(std::slice::from_ref(&h)).await.unwrap()[&h.url].boost > 1.0);
        db.with_db(|c| {
            c.execute(
                "UPDATE docs SET views_verified=views_verified-?1 WHERE views=10000",
                [REFRESH + 60],
            )
        })
        .await
        .unwrap();
        db.save(
            "tiktok",
            "tiktok",
            std::slice::from_ref(&h),
            Some(&h.url),
            None,
        )
        .await
        .unwrap();
        let details = db.recent(std::slice::from_ref(&h)).await.unwrap();
        assert_eq!(
            details[&h.url]
                .hit
                .social
                .as_ref()
                .unwrap()
                .author
                .as_deref(),
            Some("@test")
        );
        assert_eq!(details[&h.url].boost, 1.0);
        let saved = db
            .with_db(|c| {
                c.query_row(
                    "SELECT author,views,views_verified<verified FROM docs WHERE views=10000",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, bool>(2)?,
                        ))
                    },
                )
            })
            .await
            .unwrap();
        assert_eq!(saved, ("test".into(), 10000, true));
    }
}
