//! Explicit, single-domain discovery using the profile's existing HTML engines.
//! Only index snippets are consulted. A profile link is not proof of identity.
use super::{ProviderAnswer, ProviderGroup, ProviderQuery, RawHit, SearchProvider};
mod matching;
mod routes;
use async_trait::async_trait;
use matching::{Match, compact};
use pirgano_core::url_norm::domain_matches_filter;
use pirgano_core::{PirganoConfig, PirganoError, Result, SearchCategory};
use routes::{build_query, dedupe_key, slug};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use url::Host;

pub(crate) fn register(providers: &mut Vec<Arc<dyn SearchProvider>>, cfg: &PirganoConfig) {
    let web = &cfg.providers.web_engines;
    let names = if web.enabled && matches!(web.mode, pirgano_core::config::WebEnginesMode::All) {
        web.pool(SearchCategory::General)
    } else {
        web.routed_providers(SearchCategory::General)
    };
    let engines: Vec<_> = providers
        .iter()
        .filter(|p| names.contains(&p.name()))
        .cloned()
        .collect();
    for kind in [People, Pages, Discussions] {
        providers.push(Arc::new(Scoped {
            kind,
            engines: engines.clone(),
            recent: Default::default(),
        }));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    People,
    Pages,
    Discussions,
}
use Kind::*;

struct Scoped {
    kind: Kind,
    engines: Vec<Arc<dyn SearchProvider>>,
    recent: Mutex<VecDeque<(Instant, &'static str, RawHit)>>,
}

#[derive(Default, Clone)]
pub(crate) struct Scope {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

impl Scope {
    fn host(&self) -> Result<String> {
        let invalid = || {
            PirganoError::Config(
                "Use one domain, e.g. --allow-domain example.org (MCP: allow_domains)".into(),
            )
        };
        let [name] = self.allow.as_slice() else {
            return Err(invalid());
        };
        let name = name.to_ascii_lowercase();
        if name.len() > 253
            || !name.contains('.')
            || name.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
            || !matches!(Host::parse(&name), Ok(Host::Domain(_)))
            || !domain_matches_filter(&name, &[], &self.deny)
        {
            return Err(invalid());
        }
        Ok(name)
    }
}

impl Scoped {
    // Reuse only an exact handle seen by this provider instance. No disk history,
    // fabricated URLs, or extra votes for a result already found by a live engine.
    fn recall(&self, filter: &Match<'_>, group: &ProviderGroup) -> Option<ProviderAnswer> {
        let key = compact(filter.terms);
        if key.is_empty() {
            return None;
        }
        let recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        let (.., origin, hit) = recent
            .iter()
            .rev()
            .take_while(|(at, _, _)| at.elapsed() < Duration::from_secs(300))
            .find(|(_, origin, hit)| {
                group.social.permits(origin)
                    && filter.url(hit).is_some_and(|url| {
                        let handle = slug(&url);
                        handle.eq_ignore_ascii_case(filter.terms.trim_start_matches('@'))
                            || (filter.terms.contains(char::is_whitespace)
                                && compact(handle) == key
                                && compact(&hit.title).starts_with(&key))
                    })
            })?;
        Some(ProviderAnswer {
            hits: vec![hit.clone()],
            served_by: vec!["recent", *origin],
            ranked_lists: vec![(*origin, vec![hit.clone()])],
        })
    }
}

#[async_trait]
impl SearchProvider for Scoped {
    fn name(&self) -> &'static str {
        match self.kind {
            People => "people",
            Pages => "pages",
            Discussions => "discussions",
        }
    }
    async fn search(&self, _: &ProviderQuery) -> Result<Vec<RawHit>> {
        Err(PirganoError::Config(
            "Domain search needs allow_domains".into(),
        ))
    }
    async fn search_grouped(
        &self,
        q: &ProviderQuery,
        group: &ProviderGroup,
    ) -> Result<ProviderAnswer> {
        let host = group.scope.host()?;
        let terms = q.query.trim();
        if terms.is_empty()
            || (self.kind == People && terms == "@")
            || terms.split_whitespace().any(|token| {
                token
                    .trim_start_matches(['(', '+', '-', '"'])
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("site:"))
            })
        {
            return Err(PirganoError::Config(
                "Use plain search terms and set the domain separately".into(),
            ));
        }
        let filter = Match::new(&host, &group.scope.deny, self.kind, terms);
        if self.kind == People
            && terms.starts_with('@')
            && q.freshness == pirgano_core::Freshness::Any
            && let Some(answer) = self.recall(&filter, group)
        {
            return Ok(answer);
        }
        let usable = |hit: &RawHit| filter.url(hit).is_some();
        let mut query = q.clone();
        query.query = build_query(self.kind, &host, terms);
        query.category = SearchCategory::General;
        query.limit = q.limit.saturating_mul(3).clamp(15, 50);
        let answers = futures::future::join_all(
            self.engines
                .iter()
                .filter(|e| group.social.permits(e.name()))
                .map(|e| async {
                    (
                        e.name(),
                        e.search_filtered(&query, group.social.exclusions(), &usable)
                            .await,
                    )
                }),
        )
        .await;
        if answers.is_empty() {
            return Err(PirganoError::Config(
                "Enable HTML search engines with --profile web and check excluded providers".into(),
            ));
        }
        let mut out = ProviderAnswer::default();
        let mut representatives = HashMap::<String, String>::new();
        let mut failures = Vec::new();
        let mut answered = false;

        for (engine, answer) in answers {
            let mut answer = match answer {
                Ok(a) => a,
                Err(e) => {
                    failures.push((engine, e));
                    continue;
                }
            };
            answered = true;
            if answer.ranked_lists.is_empty() {
                answer.ranked_lists.push((engine, answer.hits));
            }
            for (origin, hits) in answer.ranked_lists {
                if !group.social.permits(origin) {
                    continue;
                }
                let mut scored = Vec::new();
                for mut hit in hits {
                    let Some((url, score)) = filter.evaluate(&hit) else {
                        continue;
                    };
                    let Some(key) = dedupe_key(&url, self.kind) else {
                        continue;
                    };
                    hit.url = url.into();
                    scored.push((score, key, hit));
                }
                // Stable sort preserves index order for ties. Keep the strongest
                // excerpt per profile before consuming this engine's result slots.
                scored.sort_by_key(|(score, _, _)| std::cmp::Reverse(*score));
                let mut unique = HashSet::new();
                let mut hits = Vec::new();
                for (_, key, mut hit) in scored {
                    if hits.len() == q.limit {
                        break;
                    }
                    if !unique.insert(key.clone()) {
                        continue;
                    }
                    // RRF consumes ranked_lists, not just out.hits. Preserve an
                    // actual observed URL across indexes so their votes merge.
                    match representatives.entry(key) {
                        std::collections::hash_map::Entry::Vacant(slot) => {
                            slot.insert(hit.url.clone());
                            out.hits.push(hit.clone());
                        }
                        std::collections::hash_map::Entry::Occupied(slot)
                            if self.kind == People =>
                        {
                            hit.url.clone_from(slot.get());
                        }
                        _ => {}
                    }
                    hits.push(hit);
                }
                if !hits.is_empty() {
                    out.served_by.push(origin);
                    out.ranked_lists.push((origin, hits));
                }
            }
        }
        if self.kind == People && q.freshness == pirgano_core::Freshness::Any {
            if out.hits.is_empty()
                && let Some(answer) = self.recall(&filter, group)
            {
                return Ok(answer);
            }
            {
                let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
                for (origin, list) in &out.ranked_lists {
                    for hit in list {
                        if recent.len() >= 128 {
                            recent.pop_front();
                        }
                        recent.push_back((Instant::now(), *origin, hit.clone()));
                    }
                }
            }
        }
        if out.hits.is_empty() && !failures.is_empty() {
            if answered {
                let reasons = failures
                    .into_iter()
                    .map(|(engine, error)| format!("{engine} ({error})"))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(PirganoError::IncompleteSearch(reasons));
            }
            // Preserve a real failure over skips, even if a paced engine is last.
            let index = failures
                .iter()
                .position(|(_, err)| !err.to_string().contains("paced:"))
                .unwrap_or(0);
            return Err(failures.swap_remove(index).1);
        }
        out.hits.truncate(q.limit);
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
