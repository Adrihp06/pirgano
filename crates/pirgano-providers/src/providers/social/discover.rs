use super::{ProviderAnswer, ProviderQuery, RawHit, SearchCategory, Site, Social, restore_index};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;
use url::Url;

/// One cell per query in the federated request, never shared across users or profiles.
#[derive(Default)]
pub(crate) struct Batch {
    sites: Vec<&'static str>,
    excluded: Vec<String>,
    result: OnceCell<Vec<(&'static str, ProviderAnswer)>>,
}

impl Batch {
    pub(crate) fn new(selected: &[String], excluded: &[String]) -> Self {
        let sites = ["youtube", "tiktok", "instagram", "reddit"]
            .into_iter()
            .filter(|s| selected.iter().any(|name| name == s))
            .collect();
        Self {
            sites,
            excluded: excluded.iter().map(|s| s.to_ascii_lowercase()).collect(),
            ..Default::default()
        }
    }

    pub(crate) fn exclusions(&self) -> &[String] {
        &self.excluded
    }

    pub(crate) fn permits(&self, engine: &str) -> bool {
        !self
            .excluded
            .iter()
            .any(|e| e == "web_engines" || e == engine)
    }

    fn query(&self, terms: &str) -> String {
        let clauses = self
            .sites
            .iter()
            .map(|name| match *name {
                "youtube" => "site:youtube.com/watch OR site:youtube.com/shorts",
                "instagram" => "site:instagram.com/reel OR site:instagram.com/p",
                "tiktok" => "site:tiktok.com",
                _ => "site:reddit.com/r",
            })
            .collect::<Vec<_>>()
            .join(" OR ");
        format!("{terms} ({clauses})")
    }
}

impl Social {
    async fn lookup(
        &self,
        q: &ProviderQuery,
        query: String,
        batch: &Batch,
        shared: bool,
    ) -> Vec<(&'static str, ProviderAnswer)> {
        let mut indexed = q.clone();
        indexed.query = query;
        indexed.category = SearchCategory::General;
        indexed.limit = q.limit.saturating_mul(3).clamp(15, 50);
        let answers = futures::future::join_all(self.indexes.iter().map(|engine| async {
            let name = engine.name();
            if !batch.permits(name) {
                return None;
            }
            let key = format!(
                "social:discovery:v3:{:x}",
                Sha256::digest(format!(
                    "{:?}",
                    (
                        &self.index_scope,
                        &batch.excluded,
                        name,
                        &indexed.query,
                        &indexed.lang,
                        indexed.limit,
                        indexed.freshness
                    )
                ))
            );
            if let Some(data) = self.gate.cache.get_kv(&key).await
                && let Some(answer) = restore_index(&data, indexed.limit)
            {
                return Some((name, answer));
            }
            let usable = |hit: &RawHit| {
                [
                    super::Youtube,
                    super::Tiktok,
                    super::Instagram,
                    super::Reddit,
                ]
                .into_iter()
                .any(|site| {
                    let requested = if shared {
                        batch.sites.contains(&site.name())
                    } else {
                        site == self.site
                    };
                    requested && site.indexed_url(&hit.url, &q.query).is_some()
                })
            };
            let mut answer = engine
                .search_filtered(&indexed, &batch.excluded, &usable)
                .await
                .ok()?;
            if answer.ranked_lists.is_empty() {
                answer
                    .ranked_lists
                    .push((name, std::mem::take(&mut answer.hits)));
            }
            // Cache only usable content, including in all mode. Avoid storing unrelated pages.
            answer.ranked_lists.retain_mut(|(origin, list)| {
                list.retain(&usable);
                batch.permits(origin) && !list.is_empty()
            });
            if answer.ranked_lists.is_empty() {
                return None;
            }
            if let Ok(data) = serde_json::to_string(&answer.ranked_lists) {
                self.gate.cache.put_kv(&key, &data, 120).await;
            }
            Some((name, answer))
        }))
        .await;
        answers.into_iter().flatten().collect()
    }

    fn collect_matches(
        &self,
        answers: &[(&'static str, ProviderAnswer)],
        q: &ProviderQuery,
    ) -> ProviderAnswer {
        let mut out = ProviderAnswer::default();
        for (engine, answer) in answers {
            let filtered = self.filter_index(answer.clone(), engine, q);
            out.served_by.extend(filtered.served_by);
            out.ranked_lists.extend(filtered.ranked_lists);
            out.hits.extend(filtered.hits);
        }
        let mut seen = std::collections::HashSet::new();
        out.hits.retain(|h| seen.insert(h.url.clone()));
        out.hits.truncate(q.limit);
        out
    }

    pub(super) async fn discover(&self, q: &ProviderQuery, batch: &Batch) -> ProviderAnswer {
        if batch.sites.len() > 1 && !q.query.starts_with("r/") {
            let shared = batch
                .result
                .get_or_init(|| self.lookup(q, batch.query(&q.query), batch, true))
                .await;
            let filtered = self.collect_matches(shared, q);
            if !filtered.hits.is_empty() {
                return filtered;
            }
        }
        let query = match self.site {
            Site::Youtube => format!(
                "{} (site:youtube.com/watch OR site:youtube.com/shorts)",
                q.query
            ),
            Site::Instagram => format!(
                "{} (site:instagram.com/reel OR site:instagram.com/p)",
                q.query
            ),
            Site::Reddit if q.query.starts_with("r/") => {
                format!("site:reddit.com/{} comments", q.query)
            }
            Site::Reddit => format!("{} reddit site:reddit.com/r", q.query),
            Site::Tiktok => format!("{} tiktok video site:tiktok.com", q.query),
        };
        self.collect_matches(&self.lookup(q, query, batch, false).await, q)
    }

    /// Keep discovery usable even if a platform blocks the optional metadata read.
    pub(super) async fn enrich(&self, answer: &mut ProviderAnswer, q: &ProviderQuery) {
        for (origin, hits) in &answer.ranked_lists {
            if let Err(e) = self
                .index
                .save(self.site.name(), origin, hits, None, None)
                .await
            {
                tracing::warn!(%e,"could not save social search results");
            }
        }
        let mut details = self.index.recent(&answer.hits).await.unwrap_or_default();
        let candidate = answer.hits.iter().find(|h| !details.contains_key(&h.url));
        // Bound fan-out to one new/expired page per site. Keep a margin for returning hits.
        let left = q
            .deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(3));
        if let Some(hit) = candidate
            && left > Duration::from_millis(250)
            && let Ok(url) = Url::parse(&hit.url)
            && let Ok(Ok(page)) = tokio::time::timeout(
                (left - Duration::from_millis(100)).min(Duration::from_secs(2)),
                self.direct(&url, 1, q.deadline),
            )
            .await
            && let Some(fresh) = page.into_iter().find(|v| v.url == hit.url)
        {
            details = self.index.recent(&answer.hits).await.unwrap_or(details);
            details
                .entry(fresh.url.clone())
                .or_insert(super::index::Detail {
                    hit: fresh,
                    boost: 1.0,
                });
        }
        if !details.is_empty() {
            apply_details(&mut answer.hits, &details);
            for (_, hits) in &mut answer.ranked_lists {
                apply_details(hits, &details);
            }
            answer.served_by.push(self.site.name());
        }
    }
}

fn apply_details(hits: &mut [RawHit], details: &HashMap<String, super::index::Detail>) {
    // Adjust each engine's input to rank fusion, preserving ties and the order
    // of hits with no creator baseline.
    let mut ranked = hits
        .iter()
        .enumerate()
        .map(|(i, hit)| {
            let detail = details.get(&hit.url);
            let boost = detail.map_or(1.0, |d| d.boost);
            (
                (10.0 + i as f64) / boost,
                detail.map_or(hit, |d| &d.hit).clone(),
            )
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (hit, (_, value)) in hits.iter_mut().zip(ranked) {
        *hit = value;
    }
}
