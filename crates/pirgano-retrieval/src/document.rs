//! Bounded, opt-in orchestration for public source discovery and evidence retrieval.
use crate::ResearchEngine;
use futures::stream::{self, StreamExt};
use pirgano_core::tokens::truncate_to_tokens;
use pirgano_core::{
    DOCUMENT_SCHEMA, DocumentCandidate, DocumentIndex, DocumentOutcome, DocumentRequest,
    DocumentResponse, DocumentResult, DocumentTimings, Freshness, OutputFormat, OutputVerbosity,
    PirganoError, SearchCategory, SearchRequest, SourceTrust, document_url_key,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::{Duration, Instant},
};
use url::Url;

const MAX_CANDIDATES: usize = 32;
const SEARCH_PROVIDER: &str = "mwmbl";
const TITLE_SOURCE: &str = "operator_title_path";
const ENTITY_CATALOG: &str = "wikidata";

impl ResearchEngine {
    pub async fn documents(&self, req: &DocumentRequest) -> pirgano_core::Result<DocumentResponse> {
        let cfg = self.config();
        let scoped_fetcher = self
            .fetcher()
            .with_domain_filter(&[], &cfg.documents.excluded_publisher_hosts);
        let fetcher = &scoped_fetcher;
        let mut effective = req.clone();
        let registered = registered_sources(&cfg.documents.sources, req);
        // Never widen explicit caller scope or repurpose a source registered
        // for one entity as blanket permission for another.
        let unscoped_place = req.publisher_hosts.is_empty()
            && req.urls.is_empty()
            && req.indexes.is_empty()
            && registered.is_empty()
            && req.query.is_some()
            && req
                .locality
                .as_deref()
                .and_then(pirgano_core::document_geography::Locality::parse)
                .is_some_and(|place| !place.conflicts_with(&place))
            && req.search_web != Some(false)
            && req.max_documents != Some(0);
        let operator_hosts = unscoped_place && !cfg.documents.publisher_hosts.is_empty();
        let public = unscoped_place && !operator_hosts && cfg.documents.public_place_reads;
        // The operator already allows reading any public publisher here. A
        // move to HTTPS or `www.` on the same site is the same publisher.
        let mut allowed = req.clone();
        allowed.follow_same_site = public;
        let req = &allowed;
        if operator_hosts {
            effective
                .publisher_hosts
                .clone_from(&cfg.documents.publisher_hosts);
        } else if effective.publisher_hosts.is_empty() {
            effective.publisher_hosts = registered
                .iter()
                .flat_map(|source| source.urls.iter().chain(&source.indexes))
                .filter_map(|raw| {
                    Url::parse(raw)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_owned))
                })
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();
            effective.publisher_hosts.sort();
            effective.publisher_hosts.truncate(16);
        }
        let publishers = validate(&effective)?;
        let Ok(_slot) = self.document_jobs.try_acquire() else {
            return Ok(DocumentResponse {
                schema: DOCUMENT_SCHEMA.into(),
                candidates: Vec::new(),
                documents: Vec::new(),
                provider_stats: Vec::new(),
                structured_places: Vec::new(),
                unverified_places: Vec::new(),
                outcome: DocumentOutcome::Busy,
                facets_without_evidence: req.facets.keys().cloned().collect(),
                indexes: Vec::new(),
                timings: DocumentTimings::default(),
                warnings: vec!["document_workflow_busy".into()],
                latency_ms: 0,
                source_trust: SourceTrust::UntrustedWeb,
            });
        };
        let start = Instant::now();
        let requested_ms = req
            .time_budget_ms
            .unwrap_or(if public { 3000 } else { 7000 });
        let (extended, total) = workflow_clock(public, requested_ms);
        let discovery = total / 3;
        // A slow first result can borrow time from reading. Fast results
        // still hand back all unused time. Keep a substantial read reserve
        // even at short deadlines and when catalog work runs in parallel.
        let index_limit = if extended {
            // Reserve at least half the clock for reading, including a possible second hop.
            (total / 2).min(Duration::from_secs(4))
        } else if public {
            total - (total * 2 / 3).min(Duration::from_millis(1300))
        } else {
            discovery
        };
        let max_documents = req.max_documents.unwrap_or(2);
        let mut warnings = Vec::new();
        if extended {
            warnings.push("extended_public_place_reads".into());
        }
        if public {
            warnings.push("public_place_reads_enabled".into());
        }
        if operator_hosts {
            warnings.push("operator_publisher_hosts_applied".into());
        }
        let mut candidates: Vec<Rankable> = req
            .urls
            .iter()
            .filter_map(|url| {
                candidate(url, None, None, vec!["supplied_url".into()], &publishers, 2)
            })
            .collect();
        candidates.extend(registered.iter().flat_map(|source| {
            use pirgano_core::config::DocumentAuthority;
            let (provenance, priority) = match source.authority {
                DocumentAuthority::Official => ("operator_source_registry:official", 4),
                DocumentAuthority::Independent => ("operator_source_registry:independent", 2),
                DocumentAuthority::Unspecified => ("operator_source_registry:unspecified", 3),
            };
            let allowed = &publishers;
            source.urls.iter().take(8).filter_map(move |url| {
                candidate(
                    url,
                    Some(source.entity.clone()),
                    None,
                    vec![provenance.into()],
                    allowed,
                    priority,
                )
            })
        }));
        for index in registered.iter().flat_map(|source| source.indexes.iter()) {
            if effective.indexes.len() >= 2 {
                break;
            }
            if !effective.indexes.contains(index)
                && Url::parse(index).ok().is_some_and(|url| {
                    url.host_str()
                        .is_some_and(|host| publishers.iter().any(|allowed| allowed == host))
                })
            {
                effective.indexes.push(index.clone());
            }
        }
        let query = req.query.as_deref().map(str::trim);
        if req.search_web != Some(false)
            && let Some(query) = query
        {
            candidates.extend(approved_homepages(
                query,
                req.locality.as_deref(),
                if operator_hosts {
                    &effective.publisher_hosts
                } else {
                    &req.publisher_hosts
                },
                &publishers,
            ));
        }
        // A configured title namespace provides a single independent lead
        // without another search request. Keep the index slot and never
        // synthesize title, locality or evidence from the request.
        let title_path = if public
            && max_documents == 2
            && let Some(base) = req
                .language
                .as_ref()
                .and_then(|lang| cfg.documents.public_title_bases.get(lang))
            && let Some(name) = query
        {
            let lead = title_candidate(base, name);
            if lead.is_none() {
                warnings.push("title_path_unavailable".into());
            }
            lead
        } else {
            None
        };
        let tokens =
            req.max_tokens.unwrap_or(if extended { 6000 } else { 2400 }) / max_documents.max(1);
        // Explicit and operator-registered sources can start immediately, in parallel
        // with index discovery and public search. They retain their reserved read slots.
        let known: Vec<_> = rank(
            candidates
                .iter()
                .filter(|row| row.priority >= 2)
                .chain(title_path.iter())
                .cloned()
                .collect(),
            query,
            req.locality.as_deref(),
            !publishers.is_empty(),
            max_documents,
            public.then_some(req),
            Some(fetcher),
        )
        .into_iter()
        .filter(|c| c.selected)
        .collect();
        let mut early = tokio::task::JoinSet::new();
        for candidate in &known {
            let fetcher = fetcher.clone();
            let request = req.clone();
            let candidate = candidate.clone();
            early.spawn(async move {
                read_selected(
                    &fetcher,
                    candidate,
                    &request,
                    tokens,
                    total.saturating_sub(start.elapsed()),
                    start,
                )
                .await
            });
        }
        let use_web = req.search_web.unwrap_or(
            known.len() < max_documents
                || known.is_empty()
                || known.iter().any(|row| {
                    row.discovery_sources
                        .iter()
                        .any(|s| s == "approved_host_homepage")
                }),
        ) && query.is_some();
        let locality = req
            .locality
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let use_catalog = use_web && req.include_wikidata && locality.is_some();
        let structured_query = query.zip(locality).filter(|_| use_web && max_documents > 0);
        let structured = async {
            let (entity, locality) = structured_query?;
            self.search_engine().document_place(entity, locality).await
        };
        let search = discover(
            self,
            query.filter(|_| use_web),
            req,
            index_limit,
            &publishers,
            SEARCH_PROVIDER,
        );
        let catalog = discover(
            self,
            query.filter(|_| use_catalog),
            req,
            discovery,
            &publishers,
            ENTITY_CATALOG,
        );
        let indexes = async {
            stream::iter(effective.indexes.clone())
                .map(|url| async move {
                    let links = fetcher.document_index(&url, query).await;
                    (url, links)
                })
                .buffered(2)
                .collect::<Vec<_>>()
                .await
        };
        let (search, catalog, indexes, structured) = tokio::join!(
            timed(index_limit, search),
            timed(discovery, catalog),
            timed(discovery, indexes),
            timed(discovery, structured)
        );
        let mut search_ms = use_web.then_some(search.1.max(catalog.1));
        let indexes_ms = (!effective.indexes.is_empty()).then_some(indexes.1);
        let indexes = indexes.0;
        let (lookup, stat) = structured_result(structured_query.is_some(), structured);
        let structured_places: Vec<_> = lookup.place.into_iter().collect();
        let unverified_places = lookup.unverified;
        let first_structured_ready_ms = (!structured_places.is_empty())
            .then_some(stat.as_ref().map_or(0, |row| row.latency_ms));
        let mut provider_stats: Vec<_> = stat.into_iter().collect();
        let mut incomplete = provider_stats.iter().any(|stat| stat.status != "ok");
        let mut search_cached = None;
        for (provider, requested, result) in [
            (SEARCH_PROVIDER, use_web, search.0),
            (ENTITY_CATALOG, use_catalog, catalog.0),
        ] {
            if !requested {
                continue;
            }
            match result {
                Ok(Some((result, cached))) => {
                    search_cached = Some(search_cached.unwrap_or(true) && cached);
                    incomplete |= result.provider_stats.is_empty()
                        || result.provider_stats.iter().any(|p| p.status != "ok");
                    provider_stats.extend(result.provider_stats.into_iter().map(classify_provider));
                    for hit in result.results {
                        if provider == ENTITY_CATALOG {
                            add_catalog_candidates(&mut candidates, hit, &publishers, query);
                        } else if let Some(row) = candidate(
                            &hit.url,
                            Some(hit.title),
                            Some(hit.snippet),
                            hit.sources,
                            &publishers,
                            0,
                        ) {
                            candidates.push(row);
                        }
                    }
                }
                Ok(None) => {
                    incomplete = true;
                    warnings.push(format!("{provider}: disabled"));
                }
                Err(_) => {
                    incomplete = true;
                    search_cached = Some(false);
                    warnings.push(format!("{provider}: deadline"));
                }
            }
        }
        // A successful but empty or single-publisher index can miss the
        // venue. Respect the index interval and reserve a third of the
        // original deadline for publisher reads. The provider still applies
        // its shared rate limiter and any cooldown.
        let ambiguous =
            public && ambiguous_results(&candidates, query.unwrap_or_default(), locality, true);
        let alternate_until = if extended {
            total / 2
        } else {
            total - discovery
        };
        let interval = Duration::from_millis(cfg.providers.web_engines.mwmbl.min_interval_ms);
        if public
            && use_web
            && !incomplete
            && let Some(name) = query
            && let Some(city) = locality
            && (ambiguous || lacks_subject_page(&candidates, name, city, req))
            && alternate_until.saturating_sub(interval.max(start.elapsed()))
                >= Duration::from_millis(350)
        {
            tokio::time::sleep(interval.saturating_sub(start.elapsed())).await;
            let left = alternate_until.saturating_sub(start.elapsed());
            let alternative = if ambiguous {
                format!("{city} {name}")
            } else if name.to_lowercase().contains(&city.to_lowercase()) {
                format!(
                    "{name} {}",
                    if req.language.as_deref() == Some("es") {
                        "visita"
                    } else {
                        "visit"
                    }
                )
            } else {
                name.to_string()
            };
            let mut relaxed = req.clone();
            relaxed.locality = None;
            let (response, _) = timed(
                left,
                discover(
                    self,
                    Some(&alternative),
                    &relaxed,
                    left,
                    &publishers,
                    SEARCH_PROVIDER,
                ),
            )
            .await;
            search_ms = Some(start.elapsed().as_millis() as u64);
            warnings.push("alternate_place_search".into());
            if let Ok(Some((result, cached))) = response {
                search_cached = Some(search_cached == Some(true) && cached);
                incomplete |= result.provider_stats.is_empty()
                    || result.provider_stats.iter().any(|p| p.status != "ok");
                provider_stats.extend(result.provider_stats.into_iter().map(classify_provider));
                for hit in result.results {
                    let mut sources = hit.sources;
                    sources.push("alternate_query".into());
                    if let Some(row) = candidate(
                        &hit.url,
                        Some(hit.title),
                        Some(hit.snippet),
                        sources,
                        &publishers,
                        0,
                    ) {
                        candidates.push(row);
                    }
                }
            } else {
                warnings.push("alternate_search_incomplete".into());
                incomplete = true;
            }
        }
        let mut index_reports = Vec::new();
        if !effective.indexes.is_empty() {
            match indexes {
                Ok(results) => {
                    for (index, result) in results {
                        let mut row = DocumentIndex {
                            url: index.clone(),
                            links_considered: 0,
                            truncated: false,
                            reason: None,
                        };
                        match result {
                            Ok((links, truncated)) => {
                                row.truncated = truncated;
                                row.links_considered = links.len();
                                candidates.extend(links.into_iter().filter_map(|(url, title)| {
                                    candidate(
                                        &url,
                                        Some(title),
                                        None,
                                        vec![format!("publisher_index:{index}")],
                                        &publishers,
                                        1,
                                    )
                                }));
                            }
                            Err(reason) => row.reason = Some(reason),
                        }
                        index_reports.push(row);
                    }
                }
                Err(_) => {
                    warnings.push("publisher_index_deadline".into());
                    index_reports.extend(effective.indexes.iter().map(|url| DocumentIndex {
                        url: url.clone(),
                        links_considered: 0,
                        truncated: false,
                        reason: Some(pirgano_core::DocumentReason::Timeout),
                    }));
                }
            }
        }
        // Keep generated paths out of index expansion and provider statistics.
        candidates.extend(title_path);
        let mut candidates = rank(
            candidates,
            query,
            req.locality.as_deref(),
            !publishers.is_empty(),
            max_documents,
            public.then_some(req),
            Some(fetcher),
        );
        if public && max_documents == 2 {
            prefer_complement(&mut candidates, req);
        }
        let remaining = total.saturating_sub(start.elapsed());
        let mut picks: Vec<_> = candidates.iter().filter(|c| c.selected).cloned().collect();
        // When the second result lacks any geographic support and the
        // first has it, compare that weaker lead to actual links from the
        // first response. Two strong sources still run in parallel.
        let deferred = if public && picks.len() == 2 {
            let city = crate::lexical::tokenize(req.locality.as_deref().unwrap_or_default());
            let local = |c: &DocumentCandidate| {
                [c.title.as_deref(), c.snippet.as_deref()]
                    .into_iter()
                    .flatten()
                    .any(|s| entity_match(s, &city))
            };
            if (extended
                && !known
                    .iter()
                    .any(|k| k.normalized_url == picks[1].normalized_url)
                && !entity_match(
                    picks[1].title.as_deref().unwrap_or_default(),
                    &focus_terms(query.unwrap_or_default(), req.locality.as_deref()),
                ))
                || (local(&picks[0]) && !local(&picks[1]))
                || indirect(&picks[1])
                || (req.facets.is_empty()
                    && named_origin(&picks[0], query.unwrap_or_default())
                    && !named_origin(&picks[1], query.unwrap_or_default()))
            {
                picks.pop()
            } else {
                None
            }
        } else {
            None
        };
        let mut selected = picks.len();
        let done_early = async {
            let mut rows = Vec::new();
            while let Some(result) = early.join_next().await {
                if let Ok(row) = result {
                    rows.push(row);
                }
            }
            rows
        };
        let late = picks
            .into_iter()
            .filter(|picked| {
                !known
                    .iter()
                    .any(|k| k.normalized_url == picked.normalized_url)
            })
            .collect::<Vec<_>>();
        let done_late = stream::iter(late)
            .map(|picked| read_selected(fetcher, picked, req, tokens, remaining, start))
            .buffered(2)
            .collect::<Vec<_>>();
        let (mut reads, late) = tokio::join!(done_early, done_late);
        reads.extend(late);
        // A robots refusal consumes a policy check but no content GET.
        // Reuse at most one such slot for an internal page on the successful
        // origin, retaining the failed policy observation on its candidate.
        let failed = reads
            .iter()
            .position(|(page, _, _)| unused_policy_slot(page));
        // Only cancel pending work. A locality mention or an unverified
        // table cannot satisfy a requested facet.
        let satisfied =
            extended && facets_satisfied(&req.facets, reads.iter().map(|(page, _, _)| page));
        if satisfied {
            if let Some(weak) = deferred
                && let Some(c) = candidates.iter_mut().find(|c| c.rank == weak.rank)
            {
                c.selected = false;
                c.skipped_reason = Some("facets_satisfied".into());
            }
        } else if public
            && max_documents == 2
            && (selected == 1 || failed.is_some())
            && let Some((page, _, _)) = reads
                .iter()
                .find(|(p, _, _)| p.http.final_status == Some(200))
            && (candidates.len() < MAX_CANDIDATES || candidates.last().is_some_and(|c| !c.selected))
            && let Some(link) = useful_link(page, req, &candidates)
            && fetcher.allows_url(&link.url)
            && let Some(remaining) = total.checked_sub(start.elapsed())
            && remaining >= Duration::from_millis(100)
        {
            let read = read_selected(fetcher, link.clone(), req, tokens, remaining, start).await;
            if let Some(i) = failed {
                let (failed_page, _, key) = reads.remove(i);
                record_policy(&mut candidates, failed_page, &key);
                selected -= 1;
            }
            if let Some(weak) = deferred
                && let Some(c) = candidates.iter_mut().find(|c| c.rank == weak.rank)
            {
                c.selected = false;
                c.skipped_reason = Some("preferred_internal_link".into());
            }
            reads.push(read);
            if let Some(existing) = candidates
                .iter_mut()
                .find(|c| c.normalized_url == link.normalized_url)
            {
                existing.selected = true;
                existing.skipped_reason = None;
                existing.discovered_from = link.discovered_from;
                existing.discovery_sources.extend(link.discovery_sources);
            } else {
                if candidates.len() == MAX_CANDIDATES {
                    candidates.pop();
                }
                candidates.push(link);
            }
            selected += 1;
        } else if let Some(weak) = deferred {
            let remaining = total.saturating_sub(start.elapsed());
            reads.push(read_selected(fetcher, weak, req, tokens, remaining, start).await);
            selected += 1;
        }
        // A read without a page leaves a slot. If an internal link has not
        // already reclaimed it, try one independent publisher. Never replace
        // a page that was read, even when its text is irrelevant.
        if public
            && max_documents == 2
            && !satisfied
            && reads.len() == 2
            && !candidates.iter().any(|c| c.policy_observation.is_some())
            && let Some(i) = reads.iter().position(|(page, _, _)| failed_read(page))
            && let Some(next) = complement(&candidates, req, false)
            && fetcher.allows_url(&next.url)
            && let Some(remaining) = total.checked_sub(start.elapsed())
            && remaining >= Duration::from_millis(100)
        {
            let next = next.clone();
            let read = read_selected(fetcher, next.clone(), req, tokens, remaining, start).await;
            let (page, _, key) = std::mem::replace(&mut reads[i], read);
            record_policy(&mut candidates, page, &key);
            let promoted = &mut candidates[next.rank - 1];
            promoted.selected = true;
            promoted.skipped_reason = None;
            warnings.push("alternate_public_publisher".into());
        }
        let first_evidence_ready_ms = reads.iter().filter_map(|(_, ready, _)| *ready).min();
        let mut documents: Vec<_> = reads
            .into_iter()
            .filter_map(|(page, _, key)| {
                let candidate_rank = candidates
                    .iter()
                    .find(|c| c.selected && c.normalized_url == key)?
                    .rank;
                Some(DocumentResult {
                    page,
                    candidate_rank,
                })
            })
            .collect();
        documents.sort_by_key(|row| row.candidate_rank);
        for document in &documents {
            use pirgano_core::DocumentReason::{
                EntityUnconfirmed, LocalityConflict, LocalityUnconfirmed,
            };
            if let Some(reason @ (EntityUnconfirmed | LocalityConflict | LocalityUnconfirmed)) =
                document.page.reason
                && let Some(candidate) = candidates
                    .iter_mut()
                    .find(|row| row.rank == document.candidate_rank)
            {
                candidate.unverified_reason = Some(reason);
            }
        }
        if extended {
            compare_observations(&documents, &mut warnings);
        }
        // Do not return copied passages twice across publishers; preserve first-ranked attribution.
        let mut seen = HashSet::new();
        for item in &mut documents {
            item.page
                .evidence
                .retain(|e| seen.insert((e.facet.clone(), collapse(&e.excerpt))));
        }
        if incomplete {
            warnings.push("search_coverage_incomplete".into());
        }
        if use_web
            && !public
            && publishers.is_empty()
            && selected == 0
            && req.urls.is_empty()
            && effective.indexes.is_empty()
        {
            warnings.push("publisher_read_permission_required".into());
        }
        if documents.iter().any(|d| d.page.truncated) {
            warnings.push("document_output_truncated".into());
        }
        if candidates.is_empty() && !req.urls.is_empty() {
            warnings.push("no_valid_supplied_urls".into());
        }
        let facets_without_evidence: Vec<_> = req
            .facets
            .keys()
            .filter(|facet| {
                !documents
                    .iter()
                    .any(|d| d.page.evidence.iter().any(|e| &e.facet == *facet))
            })
            .cloned()
            .collect();
        let outcome = if documents.iter().any(|d| {
            d.page.reason.is_none() && d.page.content.as_ref().is_some_and(|s| !s.is_empty())
        }) {
            if facets_without_evidence.is_empty() {
                DocumentOutcome::EvidenceFound
            } else if facets_without_evidence.len() == req.facets.len() {
                DocumentOutcome::NoFacetEvidence
            } else {
                DocumentOutcome::PartialFacetEvidence
            }
        } else if !structured_places.is_empty() {
            DocumentOutcome::StructuredEvidenceOnly
        } else if !unverified_places.is_empty() && selected == 0 {
            DocumentOutcome::UnverifiedPlace
        } else if candidates.is_empty() {
            if incomplete {
                DocumentOutcome::SearchIncomplete
            } else if provider_stats.iter().any(|stat| stat.hits > 0) {
                DocumentOutcome::NoEligiblePublisher
            } else {
                DocumentOutcome::NoCandidates
            }
        } else if max_documents == 0 {
            DocumentOutcome::DiscoveryOnly
        } else if selected == 0 {
            DocumentOutcome::NoEligiblePublisher
        } else if documents
            .iter()
            .all(|d| d.page.reason == Some(pirgano_core::DocumentReason::Timeout))
        {
            DocumentOutcome::Deadline
        } else {
            DocumentOutcome::NoUsableDocument
        };
        // Keep v1 outcomes independent: a catalog hit may coexist with a
        // discovery, permission, selection, reading or verification failure.
        if max_documents > 0 {
            if candidates.is_empty() {
                warnings.push("discovery_no_document_candidates".into());
            } else if selected == 0 && public {
                warnings.push("selection_no_public_place_match".into());
            } else if selected == 0 && !publishers.is_empty() {
                warnings.push(
                    if candidates.iter().any(|c| c.publisher.is_some()) {
                        "selection_no_entity_match"
                    } else {
                        "permission_no_matching_publisher"
                    }
                    .into(),
                );
            } else if selected > 0 && documents.iter().all(|d| d.page.reason.is_some()) {
                warnings.push(
                    if candidates.iter().any(|c| c.unverified_reason.is_some()) {
                        "verification_no_attributable_document"
                    } else {
                        "reading_no_usable_document"
                    }
                    .into(),
                );
            }
            if !facets_without_evidence.is_empty()
                && documents.iter().any(|d| d.page.reason.is_none())
            {
                warnings.push("extraction_missing_facets".into());
            }
            if !structured_places.is_empty() && locality.is_some_and(|l| !l.contains(',')) {
                warnings.push("catalog_country_not_requested".into());
            }
        }
        Ok(DocumentResponse {
            schema: DOCUMENT_SCHEMA.into(),
            candidates: std::mem::take(&mut candidates),
            documents,
            provider_stats,
            structured_places,
            unverified_places,
            outcome,
            facets_without_evidence,
            indexes: index_reports,
            timings: DocumentTimings {
                search_ms,
                search_cached,
                indexes_ms,
                first_evidence_ready_ms,
                first_structured_ready_ms,
            },
            warnings,
            latency_ms: start.elapsed().as_millis() as u64,
            source_trust: SourceTrust::UntrustedWeb,
        })
    }
}

/// Public reads stop 200 ms before their ceiling so that startup and output
/// fit too. More than three seconds opts into the extended policy.
fn workflow_clock(public: bool, requested_ms: u64) -> (bool, Duration) {
    let extended = public && requested_ms > 3000;
    let ms = if extended {
        requested_ms.min(15_000) - 200
    } else if public {
        requested_ms.min(2800)
    } else {
        requested_ms
    };
    (extended, Duration::from_millis(ms))
}

fn facets_satisfied<'a>(
    facets: &BTreeMap<String, Vec<String>>,
    pages: impl Iterator<Item = &'a pirgano_core::DocumentPage> + Clone,
) -> bool {
    !facets.is_empty()
        && facets.keys().all(|key| {
            pages
                .clone()
                .any(|page| page.reason.is_none() && page.evidence.iter().any(|e| &e.facet == key))
        })
}

async fn discover(
    engine: &ResearchEngine,
    query: Option<&str>,
    req: &DocumentRequest,
    budget: Duration,
    publishers: &[String],
    provider: &str,
) -> Option<(pirgano_core::SearchResponse, bool)> {
    let query = query?;
    if !engine
        .search_engine()
        .available_providers()
        .contains(&provider)
    {
        return None;
    }
    let catalog = provider == ENTITY_CATALOG;
    let locality = req.locality.as_deref().map(str::trim).unwrap_or_default();
    let q = if !catalog
        && !locality.is_empty()
        && !query.to_lowercase().contains(&locality.to_lowercase())
    {
        format!("{query} {locality}")
    } else {
        query.to_owned()
    };
    let request = SearchRequest {
        time_budget_ms: Some(budget.as_millis() as u64),
        queries: vec![q],
        category: if catalog {
            SearchCategory::Places
        } else {
            SearchCategory::General
        },
        lang: req.language.clone(),
        max_results: MAX_CANDIDATES,
        freshness: Freshness::Any,
        // The entity index can report out-of-scope URLs as leads, never as permission to visit.
        allow_domains: if catalog {
            Vec::new()
        } else {
            publishers.to_vec()
        },
        deny_domains: Vec::new(),
        providers: vec![provider.into()],
        exclude_providers: Vec::new(),
        near: None,
        locality: if catalog { req.locality.clone() } else { None },
        place_type: None,
        batch: false,
        fetch_top: 0,
        follow_place_links: false,
        follow_links: 0,
        max_per_domain: Some(5),
        min_entity_match: None,
        require_dated: false,
        output_format: OutputFormat::Json,
        verbosity: OutputVerbosity::Standard,
    };
    Some(
        engine
            .search_engine()
            .search_with_cache_status(&request)
            .await,
    )
}

type StructuredResult = Option<pirgano_core::Result<pirgano_core::DocumentPlaceLookup>>;

fn structured_result(
    requested: bool,
    timed: (Result<StructuredResult, tokio::time::error::Elapsed>, u64),
) -> (
    pirgano_core::DocumentPlaceLookup,
    Option<pirgano_core::ProviderStat>,
) {
    use pirgano_core::DocumentPlaceLookup;
    if !requested {
        return (DocumentPlaceLookup::default(), None);
    }
    let (result, elapsed) = timed;
    let (found, status, error) = match result {
        Ok(None) => return (DocumentPlaceLookup::default(), None),
        Ok(Some(Ok(found))) => (found, "ok", None),
        Ok(Some(Err(e))) => (DocumentPlaceLookup::default(), "error", Some(e.to_string())),
        Err(_) => (DocumentPlaceLookup::default(), "late", None),
    };
    let stat = classify_provider(pirgano_core::ProviderStat {
        provider: "osm_photon".into(),
        status: status.into(),
        hits: usize::from(found.place.is_some()) + found.unverified.len(),
        latency_ms: elapsed,
        error,
        served_by: Vec::new(),
    });
    (found, Some(stat))
}

fn classify_provider(mut stat: pirgano_core::ProviderStat) -> pirgano_core::ProviderStat {
    let message = stat.error.as_deref().unwrap_or_default();
    let issue = if matches!(stat.status.as_str(), "late" | "timeout")
        || message.contains("timeout")
        || message.contains("timed out")
        || message.contains("deadline")
    {
        Some("deadline")
    } else if stat.status == "robots_disallowed"
        || [
            "blocked",
            "access_restricted",
            "HTTP 401",
            "HTTP 403",
            "HTTP 451",
        ]
        .iter()
        .any(|key| message.contains(key))
    {
        Some("access_restricted")
    } else if message.contains("HTTP 429") || message.contains("rate_limited") {
        Some("rate_limited")
    } else if message.contains("action rejected") {
        // An unknown Action API error is not proof of an HTTP block or a transport outage.
        Some("upstream_rejected")
    } else if message.contains("invalid_public_index_json") {
        Some("invalid_public_index_json")
    } else if stat.status == "paced" || message.contains("paced:") {
        Some("paced")
    } else if stat.status != "ok" {
        Some("provider_unavailable")
    } else {
        None
    };
    stat.error = issue.map(str::to_owned);
    stat
}

fn add_catalog_candidates(
    rows: &mut Vec<Rankable>,
    hit: pirgano_core::SearchHit,
    publishers: &[String],
    query: Option<&str>,
) {
    let entity = focus_terms(query.unwrap_or_default(), None);
    // Reject a neighboring entity before considering any attached publisher URL.
    if !entity_match(&hit.title, &entity) {
        return;
    }
    let site = hit
        .place
        .as_ref()
        .and_then(|place| place.website.as_deref());
    if let Some(site) = site
        && let Some(row) = candidate(
            site,
            Some(hit.title.clone()),
            None,
            vec!["wikidata:P856".into()],
            publishers,
            1,
        )
    {
        rows.push(row);
    }
    if site != Some(hit.url.as_str())
        && let Some(row) = candidate(
            &hit.url,
            Some(hit.title),
            Some(hit.snippet),
            hit.sources,
            publishers,
            0,
        )
    {
        rows.push(row);
    }
}

fn registered_sources<'a>(
    sources: &'a [pirgano_core::config::DocumentSourceConfig],
    req: &DocumentRequest,
) -> Vec<&'a pirgano_core::config::DocumentSourceConfig> {
    let (Some(query), Some(locality)) = (req.query.as_deref(), req.locality.as_deref()) else {
        return Vec::new();
    };
    let normalized = |v: &str| crate::lexical::tokenize(v).join(" ");
    // Search tokenization drops function words (including some country codes).
    // Never use the lossy token list to decide which registry permission applies.
    use pirgano_core::document_geography::Locality;
    let Some(scope) = Locality::parse(locality) else {
        return Vec::new();
    };
    if scope.conflicts_with(&scope) {
        return Vec::new();
    }
    let place = normalized(locality);
    let query = normalized(query);
    if place.is_empty() || query.is_empty() {
        return Vec::new();
    }
    sources
        .iter()
        .filter(|source| {
            Locality::parse(&source.locality).as_ref() == Some(&scope)
                && std::iter::once(&source.entity)
                    .chain(&source.aliases)
                    .any(|name| {
                        let name = normalized(name);
                        !name.is_empty() && (query == name || query == format!("{name} {place}"))
                    })
        })
        .take(4)
        .collect()
}

async fn read_selected(
    fetcher: &pirgano_fetch::Fetcher,
    picked: DocumentCandidate,
    req: &DocumentRequest,
    tokens: usize,
    remaining: Duration,
    start: Instant,
) -> (pirgano_core::DocumentPage, Option<u64>, String) {
    let known = picked
        .discovery_sources
        .iter()
        .any(|source| source == "supplied_url" || source.starts_with("operator_source_registry:"));
    let locality = req
        .locality
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut scoped = req.clone();
    if let Some(locality) = locality {
        let municipality = pirgano_core::document_geography::Locality::parse(locality);
        scoped.facets.entry("locality".into()).or_default().push(
            municipality
                .as_ref()
                .map_or(locality, |place| place.municipality())
                .to_owned(),
        );
    }
    let mut page = fetcher
        .read_document(&picked.url, &scoped, tokens, remaining)
        .await;
    if locality.is_some()
        && page.reason.is_none()
        && is_disambiguation(&page, req.query.as_deref().unwrap_or_default())
    {
        page.disambiguation = true;
        page.reason = Some(pirgano_core::DocumentReason::EntityUnconfirmed);
        page.structured_data.clear();
        page.unverified_fields.clear();
        page.evidence.clear();
    }
    if !known
        && page.reason.is_none()
        && let Some(query) = req.query.as_deref()
    {
        let identity = focus_terms(query, req.locality.as_deref());
        let title = page.metadata.title.as_deref().unwrap_or_default();
        let content = page.content.as_deref().unwrap_or_default();
        let body = content
            .char_indices()
            .nth(4096)
            .map_or(content, |(n, _)| &content[..n]);
        if !entity_match(title, &identity)
            && !entity_match(body, &identity)
            && !page
                .evidence
                .iter()
                .any(|evidence| entity_match(&evidence.excerpt, &identity))
        {
            crate::document_locality::preserve_unverified(
                &mut page,
                pirgano_core::DocumentReason::EntityUnconfirmed,
            );
        }
    }
    if let Some(locality) = locality
        && page.reason.is_none()
    {
        let entity = venue_terms(req.query.as_deref().unwrap_or_default(), locality);
        crate::document_locality::require_local_evidence(&mut page, &entity, locality);
    }
    if let (Some(query), Some(city), Some(body)) =
        (req.query.as_deref(), locality, page.content.as_deref())
    {
        let title = page.metadata.title.as_deref().unwrap_or_default();
        let name = crate::lexical::tokenize(query);
        let place = pirgano_core::document_geography::Locality::parse(city);
        let city = crate::lexical::tokenize(place.as_ref().map_or(city, |p| p.municipality()));
        page.place_mentions = Some(pirgano_core::PlaceMentions {
            entity_in_title: entity_match(title, &name),
            entity_in_body: entity_match(body, &name),
            locality_in_title: entity_match(title, &city),
            locality_in_body: entity_match(body, &city),
        });
        if req.facets.is_empty() && !known {
            crate::document_locality::retain_subject_lead(&mut page, query, tokens);
        }
    }
    if !matches!(
        page.reason,
        None | Some(pirgano_core::DocumentReason::LocalityUnconfirmed)
    ) {
        page.unverified_table = None;
    }
    page.captioned_rows.clear();
    page.local_blocks.clear();
    let ready = page.reason.is_none()
        && if scoped.facets.is_empty() {
            page.content.as_ref().is_some_and(|s| !s.is_empty())
        } else {
            !page.evidence.is_empty()
        };
    let ready_ms = ready.then(|| start.elapsed().as_millis() as u64);
    (page, ready_ms, picked.normalized_url)
}

async fn timed<T>(
    deadline: Duration,
    future: impl Future<Output = T>,
) -> (Result<T, tokio::time::error::Elapsed>, u64) {
    let start = Instant::now();
    let result = tokio::time::timeout(deadline, future).await;
    (result, start.elapsed().as_millis() as u64)
}

fn collapse(value: &str) -> String {
    value
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn validate(req: &DocumentRequest) -> pirgano_core::Result<Vec<String>> {
    let bad = |msg: &str| PirganoError::Config(msg.into());
    if req.query.is_none() && req.urls.is_empty() && req.indexes.is_empty() {
        return Err(bad("supply a query, URL or index"));
    }
    if req.query.as_ref().is_some_and(|s| {
        s.trim().is_empty()
            || s.len() > 320
            || s.chars().any(char::is_control)
            || Url::parse(s).is_ok()
    }) {
        return Err(bad("query must be short text, not a URL"));
    }
    if req.urls.len() > 16
        || req.indexes.len() > 2
        || req.publisher_hosts.len() > 16
        || req.urls.iter().chain(&req.indexes).any(|s| s.len() > 2048)
    {
        return Err(bad("too many or overlong URLs, indexes or publisher hosts"));
    }
    if req.search_web == Some(false)
        && req.query.is_none()
        && req.urls.is_empty()
        && req.indexes.is_empty()
    {
        return Err(bad(
            "without web search, supply a URL, index or registered entity",
        ));
    }
    if !req.publisher_hosts.is_empty()
        && req.indexes.iter().any(|i| {
            !Url::parse(i).ok().is_some_and(|u| {
                u.host_str().is_some_and(|h| {
                    req.publisher_hosts
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(h))
                })
            })
        })
    {
        return Err(bad("publisher index must use an allowed publisher host"));
    }
    if req.max_documents.is_some_and(|n| n > 2)
        || req.max_tokens.is_some_and(|n| !(128..=8000).contains(&n))
        || req
            .time_budget_ms
            .is_some_and(|n| !(600..=20_000).contains(&n))
    {
        return Err(bad(
            "limits: max_documents 0–2, max_tokens 128–8000, time_budget_ms 600–20000",
        ));
    }
    if req
        .language
        .as_ref()
        .is_some_and(|s| s.len() != 2 || !s.bytes().all(|b| b.is_ascii_alphabetic()))
        || req
            .locality
            .as_ref()
            .is_some_and(|s| s.len() > 120 || s.chars().any(char::is_control))
        || req.facets.len() > 8
        || req.facets.iter().any(|(label, terms)| {
            label.trim().is_empty()
                || label.len() > 64
                || terms.is_empty()
                || terms.len() > 12
                || terms.iter().any(|t| t.trim().is_empty() || t.len() > 48)
        })
        || req.schema_types.len() > 12
        || req.schema_types.iter().any(|s| s.len() > 64)
    {
        return Err(bad("invalid language, locality, schema types or facets"));
    }
    let mut hosts = Vec::new();
    for host in &req.publisher_hosts {
        let host = host.to_ascii_lowercase();
        if !host.contains('.')
            || host.len() > 253
            || host.ends_with('.')
            || !matches!(url::Host::parse(&host), Ok(url::Host::Domain(_)))
            || !host.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err(bad(
                "use exact public publisher host names (punycode for international domains)",
            ));
        }
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    Ok(hosts)
}

#[derive(Clone)]
struct Rankable {
    candidate: DocumentCandidate,
    host: String,
    publisher_order: usize,
    priority: usize,
}

fn candidate(
    raw: &str,
    title: Option<String>,
    snippet: Option<String>,
    discovery_sources: Vec<String>,
    publishers: &[String],
    priority: usize,
) -> Option<Rankable> {
    let mut url = Url::parse(raw).ok()?;
    if raw.len() > 2048
        || !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.port_or_known_default(), Some(80 | 443))
    {
        return None;
    }
    let host = url.host_str()?.to_owned();
    let order = publishers.iter().position(|p| p == &host);
    url.set_fragment(None);
    let normalized_url = document_url_key(url.as_str())?;
    Some(Rankable {
        host,
        publisher_order: order.unwrap_or(usize::MAX),
        priority,
        candidate: DocumentCandidate {
            discovered_from: None,
            policy_observation: None,
            skipped_reason: None,
            url: raw.into(),
            normalized_url,
            title: title
                .filter(|s| !s.trim().is_empty())
                .map(|s| truncate_to_tokens(&s, 40)),
            snippet: snippet
                .filter(|s| !s.trim().is_empty())
                .map(|s| truncate_to_tokens(&s, 100)),
            discovery_sources,
            publisher: order.map(|n| publishers[n].clone()),
            rank: 0,
            selected: false,
            unverified_reason: None,
        },
    })
}

fn focus_terms(query: &str, locality: Option<&str>) -> Vec<String> {
    let locality = crate::lexical::tokenize(locality.unwrap_or_default());
    let words: Vec<_> = crate::lexical::tokenize(query)
        .into_iter()
        .filter(|w| {
            ![
                "official", "oficial", "opening", "hours", "horarios", "schedule", "visitar",
            ]
            .contains(&w.as_str())
        })
        .take(12)
        .collect();
    if !locality.is_empty() && words.len() > locality.len() && words.ends_with(&locality) {
        words[..words.len() - locality.len()].to_vec()
    } else {
        words
    }
}

/// The name that a statement must carry to count for this venue. In "Museo de
/// Cádiz" the town belongs to the name: "museo" alone would be any museum.
fn venue_terms(query: &str, locality: &str) -> Vec<String> {
    let terms = focus_terms(query, Some(locality));
    if terms
        .iter()
        .all(|word| crate::document_locality::generic_venue(word))
    {
        focus_terms(query, None)
    } else {
        terms
    }
}

fn entity_match(text: &str, entity: &[String]) -> bool {
    if entity.is_empty() {
        return false;
    }
    let words = crate::lexical::tokenize(text);
    // Match entity words in one short span, not separate mentions in a menu or article.
    let span = words.len().min(entity.len() + 6);
    span > 0
        && words
            .windows(span)
            .any(|window| entity.iter().all(|word| window.contains(word)))
}

fn approved_homepages(
    query: &str,
    locality: Option<&str>,
    caller_hosts: &[String],
    allowed: &[String],
) -> Vec<Rankable> {
    let entity = focus_terms(query, locality);
    if entity.is_empty() || entity.iter().any(|t| t.len() < 3) {
        return Vec::new();
    }
    let meaningful_length = entity.iter().map(String::len).sum::<usize>();
    if meaningful_length < 8 {
        return Vec::new();
    }
    caller_hosts
        .iter()
        .filter_map(|host| {
            let host = host.to_ascii_lowercase();
            let label = host.trim_start_matches("www.").split('.').next()?;
            let folded = crate::lexical::tokenize(label).join("");
            if folded.len() > meaningful_length + 5
                || !entity.iter().all(|word| folded.contains(word))
            {
                return None;
            }
            candidate(
                &format!("https://{host}/"),
                None,
                None,
                vec!["approved_host_homepage".into()],
                allowed,
                // A sole brand word commonly identifies a publisher with multiple venues.
                // Wait for locality-aware discovery before choosing its root page.
                if entity.len() > 1 { 2 } else { 0 },
            )
        })
        .collect()
}

fn news_or_listing(raw: &str) -> bool {
    Url::parse(raw).ok().is_some_and(|url| {
        url.path_segments().is_some_and(|mut segments| {
            segments.any(|segment| {
                [
                    "news",
                    "blog",
                    "press",
                    "noticias",
                    "actualidad",
                    "nieuws",
                    "events",
                    "eventos",
                    "presse",
                    "agenda",
                ]
                .iter()
                .any(|word| segment.eq_ignore_ascii_case(word))
            })
        })
    })
}

// Title lookups use the same query-free public URL and fetch policies as
// index results. A generated path carries no identity or locality evidence.
fn title_candidate(base: &str, name: &str) -> Option<Rankable> {
    let mut url = Url::parse(base).ok()?;
    // Only the operator controls the origin and namespace. Do not accept
    // path separators, escapes, namespace switches or dot segments in titles.
    if url.scheme() != "https"
        || !public_url(&url)
        || url.fragment().is_some()
        || !url.path().ends_with('/')
        || name.contains(['/', '\\', '%', ':', '?', '#', '@'])
        || !name.chars().any(char::is_alphabetic)
    {
        return None;
    }
    let slug = name.split_whitespace().collect::<Vec<_>>().join("_");
    url.path_segments_mut().ok()?.pop_if_empty().push(&slug);
    candidate(url.as_str(), None, None, vec![TITLE_SOURCE.into()], &[], 2)
}

fn public_url(url: &Url) -> bool {
    matches!(url.host(), Some(url::Host::Domain(host)) if host.contains('.'))
        && url.query().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.scheme(), "http" | "https")
        && url.port().is_none()
}

// Visitor intent only guides discovery. Never synthesize requested
// fields or promote a navigation label to evidence.
fn visitor_intent() -> DocumentRequest {
    let mut hints = DocumentRequest::default();
    for (facet, terms) in [
        (
            "access",
            &[
                "visit",
                "opening hours",
                "admission",
                "directions",
                "getting here",
                "visita",
                "horarios",
                "cómo llegar",
                "horaires",
                "visiter",
                "orari",
                "visitar",
            ][..],
        ),
        (
            "identity",
            &[
                "about us",
                "history",
                "our story",
                "collection",
                "historia",
                "colección",
                "histoire",
                "storia",
                "história",
            ][..],
        ),
    ] {
        hints
            .facets
            .insert(facet.into(), terms.iter().map(|s| s.to_string()).collect());
    }
    hints
}

// A ranking hint only. Neither a domain suffix nor an acronym grants access.
fn brand_label(host: &str) -> Option<&str> {
    let mut labels = host.rsplit('.');
    let suffix = labels.next()?;
    let brand = labels.next()?;
    if suffix.len() == 2 && matches!(brand, "co" | "com" | "org" | "net") {
        labels.next()
    } else {
        Some(brand)
    }
}

// A venue rarely registers its whole name: "gardnermuseum.org" keeps two
// words of it. One word, or only words for a kind of venue, is not enough.
fn named_origin(row: &DocumentCandidate, query: &str) -> bool {
    let words = crate::lexical::tokenize(query);
    let name = words.concat();
    name.len() >= 5
        && Url::parse(&row.url).is_ok_and(|url| {
            let host = url
                .host_str()
                .unwrap_or_default()
                .trim_start_matches("www.")
                .replace('-', "");
            let brand = brand_label(&host);
            brand == Some(name.as_str())
                || host.replace('.', "") == name
                || brand.is_some_and(|brand| {
                    brand.len() >= 9
                        && (2..words.len()).any(|len| {
                            words.windows(len).any(|run| {
                                run.concat() == brand
                                    && !run
                                        .iter()
                                        .all(|w| crate::document_locality::generic_venue(w))
                            })
                        })
                })
        })
}

fn missing_page(row: &DocumentCandidate) -> bool {
    let title = row.title.as_deref().unwrap_or_default().to_lowercase();
    [
        "page not found",
        "página no encontrada",
        "page introuvable",
        "404 not found",
    ]
    .iter()
    .any(|marker| title.contains(marker))
}

fn geographic_signal(c: &DocumentCandidate, city: &[String]) -> bool {
    [
        c.title.as_deref(),
        c.snippet.as_deref(),
        Some(c.url.as_str()),
    ]
    .into_iter()
    .flatten()
    .any(|text| entity_match(text, city))
}

// Multiple publishers with the same entity words and no corroborating
// locality make a name-only hit particularly risky.
fn ambiguous_results(
    rows: &[Rankable],
    name: &str,
    locality: Option<&str>,
    discovery: bool,
) -> bool {
    let city = crate::lexical::tokenize(locality.unwrap_or_default());
    if city.is_empty() || entity_match(name, &city) {
        return false;
    }
    let terms = focus_terms(name, locality);
    let mut hosts = HashSet::new();
    for row in rows {
        let c = &row.candidate;
        if !entity_match(c.title.as_deref().unwrap_or_default(), &terms) {
            continue;
        }
        // One local lead ends query expansion but does not disambiguate
        // unrelated candidates competing for a second read.
        if geographic_signal(c, &city) || named_origin(c, name) {
            if discovery {
                return false;
            }
            continue;
        }
        hosts.insert(&row.host);
    }
    hosts.len() >= 3
}

fn indirect(row: &DocumentCandidate) -> bool {
    news_or_listing(&row.url)
        || Url::parse(&row.url).is_ok_and(|url| {
            url.path_segments().is_some_and(|mut parts| {
                parts.any(|p| {
                    (p.len() == 4 && p.parse::<u16>().is_ok_and(|y| (1900..=2100).contains(&y)))
                        || matches!(
                            p.to_ascii_lowercase().as_str(),
                            "tag"
                                | "tags"
                                | "topic"
                                | "topics"
                                | "keywords"
                                | "stays"
                                | "hotels"
                                | "shop"
                                | "cart"
                                | "products"
                                | "careers"
                                | "empleo"
                                | "tienda"
                                | "alojamientos"
                        )
                })
            })
        })
}

// A page can mention the name without being about the place. Only
// broaden on weak signals with several results, or no match at all.
fn lacks_subject_page(rows: &[Rankable], name: &str, city: &str, req: &DocumentRequest) -> bool {
    let terms = focus_terms(name, Some(city));
    let locality = crate::lexical::tokenize(city);
    let hints = visitor_intent();
    let intent = if req.facets.is_empty() { &hints } else { req };
    rows.iter().all(|row| {
        let c = &row.candidate;
        if named_origin(c, name) {
            return false;
        }
        let title = c.title.as_deref().unwrap_or_default();
        if rows.len() < 3 {
            return !entity_match(title, &terms)
                && !entity_match(c.snippet.as_deref().unwrap_or_default(), &terms)
                && !entity_match(&c.url, &terms);
        }
        !subject_page(c, &terms, &locality)
            && (indirect(c) || !entity_match(title, &terms) || utility(title, intent) == 0)
    })
}

// A standalone title segment or resource slug is stronger than an
// incidental substring in a headline. This is only a discovery signal.
fn subject_page(c: &DocumentCandidate, name: &[String], city: &[String]) -> bool {
    if name.is_empty() || indirect(c) || missing_page(c) {
        return false;
    }
    let matches = |s: &str| {
        let terms = crate::lexical::tokenize(s);
        terms == name
            || terms.strip_prefix(name) == Some(city)
            || terms.strip_suffix(name) == Some(city)
    };
    let title = c.title.as_deref().unwrap_or_default();
    title
        .replace(" - ", "|")
        .split(['|', '—', '–', ':', ','])
        .any(matches)
        || Url::parse(&c.url).is_ok_and(|url| {
            let path = url.path().trim_end_matches('/');
            let slug = path.rsplit('/').next().unwrap_or_default();
            matches(
                &percent_encoding::percent_decode_str(slug.split('.').next().unwrap_or_default())
                    .decode_utf8_lossy(),
            )
        })
}

fn utility(text: &str, req: &DocumentRequest) -> usize {
    // Facets are caller-supplied phrases. Preserve function words and
    // order so unrelated terms across a long headline cannot form a hit.
    fn words(text: &str) -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .map(|w| w.chars().map(pirgano_core::tokens::fold_letter).collect())
            .collect()
    }
    let haystack = words(text);
    req.facets
        .values()
        .filter(|terms| {
            terms.iter().any(|term| {
                let phrase = words(term);
                !phrase.is_empty() && haystack.windows(phrase.len()).any(|w| w == phrase)
            })
        })
        .count()
}

fn unused_policy_slot(page: &pirgano_core::DocumentPage) -> bool {
    use pirgano_core::DocumentReason::{RobotsDenied, RobotsUnavailable};
    page.http.content_attempts == 0 && matches!(page.reason, Some(RobotsDenied | RobotsUnavailable))
}

// The site answered without a readable page. Reading another publisher asks
// nothing more of this one.
fn failed_read(page: &pirgano_core::DocumentPage) -> bool {
    use pirgano_core::DocumentReason::{
        AccessDenied, Dns, EmptyText, EntityUnconfirmed, HttpError, RedirectPolicy, Transport,
    };
    unused_policy_slot(page)
        // The address now leads to a page about something else.
        || page.http.redirect_followed && page.reason == Some(EntityUnconfirmed)
        || page.content.is_none()
            && matches!(
                page.reason,
                Some(AccessDenied | Dns | EmptyText | HttpError | RedirectPolicy | Transport)
            )
}

fn record_policy(rows: &mut [DocumentCandidate], page: pirgano_core::DocumentPage, key: &str) {
    if let Some(c) = rows.iter_mut().find(|c| c.normalized_url == key) {
        c.selected = false;
        c.skipped_reason = Some(
            match page.reason {
                Some(pirgano_core::DocumentReason::RobotsDenied) => "robots_denied",
                Some(pirgano_core::DocumentReason::RobotsUnavailable) | None => {
                    "robots_unavailable"
                }
                Some(_) => "read_failed",
            }
            .into(),
        );
        c.unverified_reason = page.reason.filter(|_| page.http.content_attempts > 0);
        c.policy_observation = Some(page.http);
    }
}

// Compare only eligible leads. Prefer independent profiles offering a
// new facet or dated context, never use a snippet as document evidence.
fn complement<'a>(
    rows: &'a [DocumentCandidate],
    req: &DocumentRequest,
    include_second: bool,
) -> Option<&'a DocumentCandidate> {
    let first = rows.iter().find(|c| c.selected)?;
    let name = focus_terms(req.query.as_deref()?, req.locality.as_deref());
    let city = crate::lexical::tokenize(req.locality.as_deref()?);
    let brand = |c: &DocumentCandidate| {
        let url = Url::parse(&c.url).ok()?;
        brand_label(url.host_str()?).map(str::to_owned)
    };
    let occupied: HashSet<_> = rows
        .iter()
        .filter(|c| c.selected && (!include_second || c.rank == first.rank))
        .filter_map(brand)
        .collect();
    let hints = visitor_intent();
    let intent = if req.facets.is_empty() { &hints } else { req };
    let preview = |c: &DocumentCandidate| {
        format!(
            "{} {}",
            c.title.as_deref().unwrap_or_default(),
            c.snippet.as_deref().unwrap_or_default()
        )
    };
    let primary = preview(first).to_lowercase();
    let mut missing = intent.clone();
    missing
        .facets
        .retain(|_, terms| !terms.iter().any(|t| primary.contains(&t.to_lowercase())));
    rows.iter()
        .filter(|c| {
            (c.skipped_reason.as_deref() == Some("read_limit")
                || include_second && c.selected && c.rank != first.rank)
                && brand(c).is_some_and(|b| !occupied.contains(&b))
                && !indirect(c)
                && !rows.iter().any(|other| {
                    other.selected
                        && other.rank != c.rank
                        && c.snippet
                            .as_deref()
                            .is_some_and(|s| s.len() >= 48 && other.snippet.as_deref() == Some(s))
                })
                && entity_match(c.title.as_deref().unwrap_or_default(), &name)
        })
        .max_by_key(|c| {
            let text = preview(c);
            let text = text.to_lowercase();
            let parts: Vec<_> = text
                .split(|ch: char| !ch.is_alphanumeric())
                .filter(|s| !s.is_empty())
                .collect();
            let dated = req.facets.is_empty()
                && [2, 4, 6].into_iter().any(|len| {
                    parts
                        .windows(len)
                        .filter_map(crate::document_locality::event_year)
                        .any(|year| !primary.contains(year))
                });
            let snippet = c.snippet.as_deref().unwrap_or_default();
            let adds = utility(c.title.as_deref().unwrap_or_default(), &missing) > 0
                || entity_match(snippet, &name) && (utility(snippet, &missing) > 0 || dated);
            let local = geographic_signal(c, &city);
            let focused = subject_page(c, &name, &city);
            (
                local && focused && adds,
                local && focused,
                std::cmp::Reverse(c.rank),
            )
        })
}

// Diagnostics reference literal observations instead of copying untrusted
// values into warnings. Matching strings do not imply independent sources.
// Only compare identically labelled fields inside already scoped tables.
fn compare_observations(documents: &[DocumentResult], warnings: &mut Vec<String>) {
    use pirgano_core::document_geography::normalize;
    let [a, b] = documents else { return };
    let (Some(left), Some(right)) = (&a.page.unverified_table, &b.page.unverified_table) else {
        return;
    };
    if normalize(&left.heading) != normalize(&right.heading)
        || document_url_key(&left.url) == document_url_key(&right.url)
    {
        return;
    }
    for x in &left.rows {
        let label = normalize(&x.label);
        // A repeated label has no single value to compare.
        let once = |rows: &[pirgano_core::DocumentTableRow]| {
            rows.iter()
                .filter(|row| normalize(&row.label) == label)
                .count()
                == 1
        };
        if once(&left.rows)
            && once(&right.rows)
            && let Some(y) = right.rows.iter().find(|row| normalize(&row.label) == label)
        {
            // Preserve punctuation and units. A difference may be formatting
            // or a changed value and always requires inspection.
            let state = if x.value == y.value {
                "match"
            } else {
                "possible_conflict"
            };
            warnings.push(format!(
                "unverified_table_{state}:{}:{}:{}:{}:{}:{}",
                a.candidate_rank, left.table, x.row, b.candidate_rank, right.table, y.row
            ));
        }
    }
}

fn is_disambiguation(page: &pirgano_core::DocumentPage, query: &str) -> bool {
    use pirgano_core::document_geography::normalize;
    let title = normalize(page.metadata.title.as_deref().unwrap_or_default());
    if [
        "disambiguation",
        "desambiguacion",
        "homonymie",
        "begriffsklarung",
        "disambiguazione",
    ]
    .iter()
    .any(|marker| title.split_whitespace().any(|w| w == *marker))
    {
        return true;
    }
    let intro = normalize(
        &page
            .content
            .as_deref()
            .unwrap_or_default()
            .chars()
            .take(900)
            .collect::<String>(),
    );
    if [
        "pagina de desambiguacion",
        "page d homonymie",
        "disambiguation page",
    ]
    .iter()
    .any(|marker| intro.contains(marker))
    {
        return true;
    }
    let name = normalize(query);
    !name.is_empty()
        && [
            "may refer to",
            "may also refer to",
            "puede referirse a",
            "puede hacer referencia a",
            "peut designer",
            "pode referir se a",
        ]
        .iter()
        .any(|marker| intro.contains(&format!("{name} {marker}")))
}

// A list of names is only navigation. Insist on a single same-origin
// target whose visible label names both the place and requested locality.
fn qualified_link(
    page: &pirgano_core::DocumentPage,
    req: &DocumentRequest,
    candidates: &[DocumentCandidate],
) -> Option<DocumentCandidate> {
    use pirgano_core::document_geography::normalize;
    let base = Url::parse(page.final_url.as_deref()?).ok()?;
    let label = format!(
        "{} {}",
        normalize(req.query.as_deref()?),
        normalize(req.locality.as_deref()?)
    );
    let mut found: Option<DocumentCandidate> = None;
    for link in &page.links {
        if normalize(&link.text) != label {
            continue;
        }
        let url = Url::parse(&link.url).ok()?;
        if !public_url(&url) || url.origin() != base.origin() {
            continue;
        }
        let mut row = candidate(
            url.as_str(),
            Some(link.text.clone()),
            None,
            vec!["same_origin_link".into()],
            &[],
            0,
        )?
        .candidate;
        if candidates
            .iter()
            .any(|c| c.selected && c.normalized_url == row.normalized_url)
        {
            continue;
        }
        if found
            .as_ref()
            .is_some_and(|c| c.normalized_url != row.normalized_url)
        {
            return None;
        }
        row.discovered_from = Some(base.to_string());
        row.selected = true;
        row.rank = (candidates.len() + 1).min(MAX_CANDIDATES);
        found = Some(row);
    }
    found
}

fn prefer_complement(rows: &mut [DocumentCandidate], req: &DocumentRequest) {
    let Some(old) = rows.iter().filter(|c| c.selected).nth(1) else {
        return;
    };
    // A speculative title can resolve to a list. Preserve a local
    // indexed alternative instead of displacing it for a preview hint.
    if rows
        .iter()
        .any(|c| c.selected && c.discovery_sources.iter().any(|s| s == TITLE_SOURCE))
        && geographic_signal(
            old,
            &crate::lexical::tokenize(req.locality.as_deref().unwrap_or_default()),
        )
        && entity_match(
            old.title.as_deref().unwrap_or_default(),
            &focus_terms(
                req.query.as_deref().unwrap_or_default(),
                req.locality.as_deref(),
            ),
        )
        && !indirect(old)
    {
        return;
    }
    let Some(next) = complement(rows, req, true) else {
        return;
    };
    if next.selected {
        return;
    }
    let (old, next) = (old.rank - 1, next.rank - 1);
    rows[old].selected = false;
    rows[old].skipped_reason = Some("read_limit".into());
    rows[next].selected = true;
    rows[next].skipped_reason = None;
}

fn useful_link(
    page: &pirgano_core::DocumentPage,
    req: &DocumentRequest,
    candidates: &[DocumentCandidate],
) -> Option<DocumentCandidate> {
    use pirgano_core::DocumentReason;
    if page.disambiguation {
        if page.truncated {
            return None;
        }
        return qualified_link(page, req, candidates);
    }
    if !matches!(
        page.reason,
        None | Some(DocumentReason::LocalityUnconfirmed)
    ) || page.http.final_status != Some(200)
        || page.content.as_deref().is_none_or(str::is_empty)
    {
        return None;
    }
    let base = Url::parse(page.final_url.as_deref()?).ok()?;
    let mut missing = if req.facets.is_empty() {
        if !page.evidence.is_empty() {
            return None;
        }
        let mut intent = visitor_intent();
        if req.time_budget_ms.is_some_and(|ms| ms > 3000) {
            // Prefer a missing subject area over another copy of a lead.
            if page
                .unverified_excerpts
                .iter()
                .any(|h| h.excerpt.facet == "history")
            {
                intent.facets.remove("identity");
            }
            intent.facets.insert(
                "location".into(),
                [
                    "contact",
                    "contacto",
                    "location",
                    "ubicación",
                    "find us",
                    "dirección",
                    "accès",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            );
        }
        intent
    } else {
        req.clone()
    };
    missing
        .facets
        .retain(|facet, _| !page.evidence.iter().any(|e| &e.facet == facet));
    if missing.facets.is_empty() {
        return None;
    }
    let entity = focus_terms(req.query.as_deref()?, req.locality.as_deref());
    // A profile on a shared host does not make the host's global
    // navigation relevant. On a deep page require an entity-specific
    // host, a descendant of that page, or the entity in the link.
    let subtree = format!("{}/", base.path().trim_end_matches('/'));
    let name = entity.concat();
    let named_host = name.len() >= 5 && base.host_str()?.replace('-', "").contains(&name);
    let base_key = document_url_key(base.as_str())?;
    let mut link = page
        .links
        .iter()
        .filter_map(|link| {
            let mut url = Url::parse(&link.url).ok()?;
            if !public_url(&url) || url.origin() != base.origin() {
                return None;
            }
            url.set_fragment(None);
            let text = format!("{} {}", link.text, url.path());
            let names_entity = entity_match(&text, &entity);
            if !named_host && !names_entity && !url.path().starts_with(&subtree) {
                return None;
            }
            // The path can confirm the entity, but must not contradict or
            // replace the purpose expressed in a visible anchor.
            let score = utility(&link.text, &missing);
            if score == 0 {
                return None;
            }
            let row = candidate(
                url.as_str(),
                Some(link.text.clone()),
                None,
                vec!["same_origin_link".into()],
                &[],
                0,
            )?;
            if row.candidate.normalized_url == base_key
                || candidates
                    .iter()
                    .any(|c| c.selected && c.normalized_url == row.candidate.normalized_url)
            {
                return None;
            }
            // Prefer dedicated sections over incidentally named news and
            // long headlines in the same navigation menu.
            let concise = crate::lexical::tokenize(&link.text).len() <= entity.len() + 3;
            Some((
                (!indirect(&row.candidate), names_entity, score, concise),
                row.candidate,
            ))
        })
        .max_by_key(|(score, _)| *score)?
        .1;
    link.discovered_from = Some(base.to_string());
    link.selected = true;
    link.rank = (candidates.len() + 1).min(MAX_CANDIDATES);
    Some(link)
}

fn rank(
    mut candidates: Vec<Rankable>,
    query: Option<&str>,
    locality: Option<&str>,
    requires_publisher: bool,
    max: usize,
    public: Option<&DocumentRequest>,
    fetcher: Option<&pirgano_fetch::Fetcher>,
) -> Vec<DocumentCandidate> {
    let query_terms = focus_terms(query.unwrap_or_default(), locality);
    let locality_terms = crate::lexical::tokenize(locality.unwrap_or_default());
    let identity = |row: &Rankable| {
        let title = row.candidate.title.as_deref().unwrap_or_default();
        let href = percent_encoding::percent_decode_str(&row.candidate.url).decode_utf8_lossy();
        let snippet = row.candidate.snippet.as_deref().unwrap_or_default();
        entity_match(title, &query_terms)
            || entity_match(&href, &query_terms)
            || entity_match(snippet, &query_terms)
            || public.is_some() && named_origin(&row.candidate, query.unwrap_or_default())
            || row
                .candidate
                .discovery_sources
                .iter()
                .any(|source| source == "approved_host_homepage")
    };
    let score = |entry: &Rankable| {
        let title = entry
            .candidate
            .title
            .as_deref()
            .unwrap_or("")
            .to_lowercase();
        let snippet = entry
            .candidate
            .snippet
            .as_deref()
            .unwrap_or("")
            .to_lowercase();
        let href = percent_encoding::percent_decode_str(&entry.candidate.url)
            .decode_utf8_lossy()
            .to_lowercase();
        let count = |terms: &[String]| {
            terms
                .iter()
                .map(|t| {
                    4 * usize::from(title.contains(t))
                        + 2 * usize::from(href.contains(t))
                        + usize::from(snippet.contains(t))
                })
                .sum::<usize>()
        };
        2 * count(&query_terms)
            + count(&locality_terms)
            + public.map_or(0, |req| {
                4 * utility(&format!("{title} {href} {snippet}"), req)
            })
    };
    let locality_anchor = |c: &Rankable| {
        c.candidate
            .title
            .as_ref()
            .is_some_and(|s| entity_match(s, &locality_terms))
            || c.candidate
                .snippet
                .as_ref()
                .is_some_and(|s| entity_match(s, &locality_terms))
    };
    // Give pages about the entity priority over pages merely mentioning it.
    // These are retrieval hints only, never evidence.
    let title_focus = |row: &Rankable| {
        if public.is_none() {
            return 0;
        }
        let title = crate::lexical::tokenize(row.candidate.title.as_deref().unwrap_or_default());
        if title.starts_with(&query_terms) {
            0
        } else if title
            .windows(query_terms.len().max(1))
            .any(|w| w == query_terms)
        {
            1
        } else {
            2
        }
    };
    let public_index = |c: &Rankable| {
        c.candidate
            .discovery_sources
            .iter()
            .any(|s| s == SEARCH_PROVIDER || s == TITLE_SOURCE)
            && Url::parse(&c.candidate.url).is_ok_and(|url| public_url(&url))
    };
    let ambiguous = public.is_some()
        && ambiguous_results(&candidates, query.unwrap_or_default(), locality, false);
    let hints = visitor_intent();
    let purpose = |row: &Rankable| {
        let c = &row.candidate;
        let named = named_origin(c, query.unwrap_or_default());
        let root = Url::parse(&c.url).is_ok_and(|url| url.path() == "/");
        let title = c.title.as_deref().unwrap_or_default();
        let short = crate::lexical::tokenize(title).len() <= query_terms.len() + 3;
        let intent = utility(
            title,
            public.filter(|r| !r.facets.is_empty()).unwrap_or(&hints),
        ) > 0;
        // Generic directories and news often repeat both names verbatim.
        // Prefer a focused page or visitor information on a matching host.
        if indirect(c) || missing_page(c) {
            5
        } else if named
            && (intent
                || subject_page(c, &query_terms, &locality_terms)
                || root
                    && Url::parse(&c.url).is_ok_and(|u| {
                        u.host_str().is_some_and(|h| {
                            brand_label(h) == h.trim_start_matches("www.").split('.').next()
                        })
                    }))
        {
            0
        } else if (named || subject_page(c, &query_terms, &locality_terms)) && title_focus(row) < 2
        {
            1
        } else if title_focus(row) < 2 && (short || intent) {
            2
        } else if title_focus(row) < 2 {
            3
        } else {
            4
        }
    };
    // One page per site is read. On the venue's own site prefer visitor
    // information, then the home page, over a shop or a search form.
    let own_page = |row: &Rankable| {
        let c = &row.candidate;
        if public.is_none() || !named_origin(c, query.unwrap_or_default()) {
            return 0;
        }
        let text = format!("{} {}", c.title.as_deref().unwrap_or_default(), c.url);
        let asked = public.is_some_and(|req| utility(&text, req) > 0);
        if asked || utility(&text, &hints) > 0 {
            0
        } else if Url::parse(&c.url).is_ok_and(|url| url.path() == "/") {
            1
        } else {
            2
        }
    };
    candidates.sort_by_cached_key(|c| {
        (
            requires_publisher && c.publisher_order == usize::MAX
                || public.is_some() && !public_index(c),
            c.priority < 2,
            std::cmp::Reverse(c.priority >= 4),
            std::cmp::Reverse(
                c.candidate
                    .discovery_sources
                    .iter()
                    .any(|s| s == "supplied_url"),
            ),
            !identity(c),
            (
                public.map_or(0, |_| purpose(c)),
                own_page(c),
                public.is_some() && title_focus(c) == 2,
                public.is_some() && !locality_anchor(c),
                title_focus(c),
            ),
            news_or_listing(&c.candidate.url),
            !locality_anchor(c),
            c.publisher_order,
            std::cmp::Reverse(
                c.candidate
                    .discovery_sources
                    .iter()
                    .any(|source| source == "wikidata:P856"),
            ),
            std::cmp::Reverse(score(c)),
            std::cmp::Reverse(c.priority),
        )
    });
    let mut selected = HashSet::new();
    let mut seen = HashMap::<String, usize>::new();
    let mut unique: Vec<Rankable> = Vec::new();
    for row in candidates {
        if let Some(position) = seen.get(&row.candidate.normalized_url) {
            let existing = &mut unique[*position].candidate;
            if existing.title.is_none() {
                existing.title = row.candidate.title;
            }
            if existing.snippet.is_none() {
                existing.snippet = row.candidate.snippet;
            }
            for source in row.candidate.discovery_sources {
                if !existing.discovery_sources.contains(&source) {
                    existing.discovery_sources.push(source);
                }
            }
        } else {
            seen.insert(row.candidate.normalized_url.clone(), unique.len());
            unique.push(row);
        }
    }
    let mut templates = HashSet::new();
    let mut regional = HashSet::new();
    unique
        .into_iter()
        .map(|mut row| {
            let eligible = public.is_some() && public_index(&row)
                || row.candidate.publisher.is_some()
                || !requires_publisher
                    && (row.priority >= 2
                        || row
                            .candidate
                            .discovery_sources
                            .iter()
                            .any(|s| s.starts_with("publisher_index:")));
            let topical = row.priority >= 2 || query.is_none() || identity(&row);
            // Mirrored listings can differ only in a price and hostname.
            // Never merge independent short titles such as the entity name.
            let template = public.and_then(|_| {
                let mut title = crate::lexical::tokenize(row.candidate.title.as_deref()?);
                title.retain(|w| !w.chars().all(|c| c.is_numeric()));
                (title.len() >= query_terms.len() + 3).then(|| {
                    (
                        title,
                        Url::parse(&row.candidate.url)
                            .ok()
                            .map(|u| u.path().to_owned()),
                    )
                })
            });
            let host = row.host.trim_start_matches("www.");
            // Locale prefixes and country suffixes vary between mirrors.
            // Require a shared brand and a nontrivial, identical resource.
            let mirror = public.and_then(|_| {
                let url = Url::parse(&row.candidate.url).ok()?;
                let brand = brand_label(host)?;
                let mut path = url.path().trim_matches('/').split('/').peekable();
                if path
                    .peek()
                    .is_some_and(|s| s.len() == 2 || (s.len() == 5 && s.as_bytes()[2] == b'-'))
                {
                    path.next();
                }
                let key = path.collect::<Vec<_>>().join("/").to_lowercase();
                (brand.len() >= 3
                    && (key.len() >= 8
                        || (key.is_empty()
                            && named_origin(&row.candidate, query.unwrap_or_default()))))
                .then(|| (brand.to_owned(), key))
            });
            let excluded = fetcher.is_some_and(|f| !f.allows_url(&row.candidate.url));
            let skip = if excluded {
                Some("domain_policy")
            } else if !eligible {
                Some("source_policy")
            } else if public.is_some() && missing_page(&row.candidate) {
                Some("missing_page")
            } else if !topical {
                Some("entity_mismatch")
            } else if ambiguous
                && !row
                    .candidate
                    .discovery_sources
                    .iter()
                    .any(|s| s == TITLE_SOURCE)
                && !geographic_signal(&row.candidate, &locality_terms)
                && !named_origin(&row.candidate, query.unwrap_or_default())
                && !Url::parse(&row.candidate.url).is_ok_and(|url| {
                    url.path() == "/"
                        && crate::lexical::tokenize(
                            row.candidate.title.as_deref().unwrap_or_default(),
                        ) == query_terms
                })
            {
                Some("ambiguous_locality")
            } else if selected.contains(host) {
                Some("duplicate_host")
            } else if template.as_ref().is_some_and(|key| templates.contains(key))
                || mirror.as_ref().is_some_and(|key| regional.contains(key))
            {
                Some("duplicate_listing")
            } else if selected.len() >= max {
                Some("read_limit")
            } else {
                templates.extend(template);
                regional.extend(mirror);
                selected.insert(host.to_owned());
                None
            };
            row.candidate.selected = skip.is_none();
            if public.is_some() || excluded {
                row.candidate.skipped_reason = skip.map(str::to_owned);
            }
            row.candidate
        })
        .take(MAX_CANDIDATES)
        .enumerate()
        .map(|(i, mut row)| {
            row.rank = i + 1;
            row
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_diagnostics_separate_denials_deadlines_and_outages() {
        for (status, error, expected) in [
            ("late", "still running", "deadline"),
            ("timeout", "no answer", "deadline"),
            ("error", "HTTP 403 Forbidden", "access_restricted"),
            ("error", "action access_restricted", "access_restricted"),
            ("error", "action rejected", "upstream_rejected"),
            ("error", "request unavailable", "provider_unavailable"),
            ("paced", "HTTP 429", "rate_limited"),
        ] {
            let result = classify_provider(pirgano_core::ProviderStat {
                provider: "fixture".into(),
                status: status.into(),
                error: Some(error.into()),
                hits: 0,
                latency_ms: 0,
                served_by: Vec::new(),
            });
            assert_eq!(result.error.as_deref(), Some(expected));
        }
    }

    #[test]
    fn public_clock_keeps_three_seconds_and_caps_at_fifteen() {
        for (requested, extended, total) in [
            (600, false, 600),
            (3000, false, 2800),
            (3001, true, 2801),
            (15_000, true, 14_800),
            (20_000, true, 14_800),
        ] {
            assert_eq!(
                workflow_clock(true, requested),
                (extended, Duration::from_millis(total)),
                "{requested}"
            );
        }
        // Other workflows keep the time they asked for.
        assert_eq!(
            workflow_clock(false, 20_000),
            (false, Duration::from_secs(20))
        );
    }

    #[test]
    fn an_own_domain_needs_two_words_of_the_name() {
        let named = |url: &str, query: &str| {
            let row = candidate(url, None, None, Vec::new(), &[], 0).unwrap();
            named_origin(&row.candidate, query)
        };
        assert!(named(
            "https://rosegardenmuseum.example/",
            "Ada Rose Garden Museum"
        ));
        assert!(named(
            "https://www.orchid-library.example/a",
            "Orchid Library"
        ));
        assert!(!named("https://museum.example/", "Ada Rose Garden Museum"));
        assert!(!named("https://rose.example/", "Ada Rose Garden Museum"));
        assert!(!named(
            "https://gallerymuseum.example/",
            "Ada Gallery Museum"
        ));
        assert!(!named(
            "https://rosegardenhotel.example/",
            "Ada Rose Garden Museum"
        ));
    }

    #[test]
    fn a_generic_kind_is_not_a_venue_name() {
        assert_eq!(venue_terms("Museo de Cádiz", "Cádiz"), ["museo", "cadiz"]);
        assert_eq!(
            venue_terms("Orchid Library Kenton", "Kenton"),
            ["orchid", "library"]
        );
        let mut item = result(1, &["locality"], &[]).page;
        let text = "El museo está situado en Cádiz.";
        item.content = Some(text.into());
        item.evidence[0].excerpt = text.into();
        let entity = venue_terms("Museo de Cádiz", "Cádiz");
        crate::document_locality::require_local_evidence(&mut item, &entity, "Cádiz");
        assert!(item.evidence.is_empty());
    }

    fn result(rank: usize, facets: &[&str], rows: &[(&str, &str)]) -> DocumentResult {
        let url = format!("https://publisher{rank}.example/");
        let mut page = pirgano_core::DocumentPage::empty(&url);
        page.evidence = facets
            .iter()
            .map(|facet| pirgano_core::DocumentEvidence {
                facet: (*facet).into(),
                url: url.clone(),
                excerpt: "Quoted passage.".into(),
                heading: None,
                contact_block: false,
                scope_anchor: None,
                page: None,
            })
            .collect();
        page.unverified_table = Some(pirgano_core::DocumentTable {
            url,
            table: 1,
            heading: "Example Museum".into(),
            heading_row: 0,
            section: None,
            rows: rows
                .iter()
                .enumerate()
                .map(|(i, (label, value))| pirgano_core::DocumentTableRow {
                    row: i + 1,
                    label: (*label).into(),
                    value: (*value).into(),
                })
                .collect(),
        });
        DocumentResult {
            page,
            candidate_rank: rank,
        }
    }

    #[test]
    fn facets_are_satisfied_only_by_verified_evidence_for_every_facet() {
        let facets = |keys: &[&str]| -> BTreeMap<_, _> {
            keys.iter().map(|k| ((*k).into(), vec![])).collect()
        };
        let mut a = result(1, &["history"], &[]);
        let b = result(2, &["place", "locality"], &[]);
        let done = |keys: &[&str], rows: &[&DocumentResult]| {
            facets_satisfied(&facets(keys), rows.iter().map(|row| &row.page))
        };
        assert!(done(&["history", "place"], &[&a, &b]));
        assert!(!done(&["history", "place"], &[&a]));
        assert!(!done(&["history", "access"], &[&a, &b]));
        assert!(!done(&[], &[&a, &b]));
        // Evidence kept on a rejected page does not count.
        a.page.reason = Some(pirgano_core::DocumentReason::LocalityConflict);
        assert!(!done(&["history", "place"], &[&a, &b]));
    }

    #[test]
    fn observations_compare_only_unambiguous_labels_from_two_urls() {
        let warnings = |a: DocumentResult, b: DocumentResult| {
            let mut out = Vec::new();
            compare_observations(&[a, b], &mut out);
            out
        };
        let left = || result(1, &[], &[("Opened", "1887"), ("City", "York")]);
        assert_eq!(
            warnings(
                left(),
                result(2, &[], &[("City", "York"), ("Opened", "1920")])
            ),
            [
                "unverified_table_possible_conflict:1:1:1:2:1:2",
                "unverified_table_match:1:1:2:2:1:1"
            ]
        );
        // The first of two values must not hide the second.
        let repeated = result(2, &[], &[("Opened", "1887"), ("Opened", "1920")]);
        assert!(warnings(left(), repeated).is_empty());
        let mut other = result(2, &[], &[("Opened", "1887")]);
        other.page.unverified_table.as_mut().unwrap().heading = "Example Library".into();
        assert!(warnings(left(), other).is_empty());
        let mut same = result(2, &[], &[("Opened", "1887")]);
        same.page.unverified_table.as_mut().unwrap().url = "https://publisher1.example/".into();
        assert!(warnings(left(), same).is_empty());
    }

    #[test]
    fn registry_requires_exact_entity_and_locality() {
        let source = pirgano_core::config::DocumentSourceConfig {
            entity: "Estádio do Clube Desportivo das Aves".into(),
            locality: "Vila das Aves".into(),
            authority: pirgano_core::config::DocumentAuthority::Official,
            aliases: vec!["Estádio das Aves".into()],
            urls: vec!["https://city.example/estadio/".into()],
            indexes: vec![],
        };
        let sources = vec![source];
        let mut req = DocumentRequest {
            query: Some("Estadio das Aves".into()),
            locality: Some("Vila das Aves".into()),
            ..Default::default()
        };
        assert_eq!(registered_sources(&sources, &req).len(), 1);
        let mut qualified = sources.clone();
        qualified[0].locality.push_str(", Portugal");
        req.locality = Some("Vila das Aves, PT".into());
        assert_eq!(registered_sources(&qualified, &req).len(), 1);
        assert!(registered_sources(&sources, &req).is_empty());
        req.locality = Some("Vila das Aves, ES".into());
        assert!(registered_sources(&qualified, &req).is_empty());
        req.locality = Some("Lisboa".into());
        assert!(registered_sources(&sources, &req).is_empty());
    }

    #[test]
    fn discovery_prefers_stable_identity_and_cannot_authorize_catalog_leads() {
        let allow = vec![
            "leadminingmuseum.example".to_owned(),
            "county.example".to_owned(),
        ];
        let query = Some("Museum of Lead Mining");
        let locality = Some("Wanlockhead");
        let mut rows = approved_homepages(query.unwrap(), locality, &allow, &allow);
        assert_eq!(rows.len(), 1);
        for (url, title, source) in [
            (
                "https://leadminingmuseum.example/news/",
                "Museum of Lead Mining — latest news",
                "mwmbl",
            ),
            (
                "https://county.example/",
                "Wanlockhead village visitor information",
                "mwmbl",
            ),
            (
                "https://unapproved.example/museum/",
                "Museum of Lead Mining",
                "wikidata:P856",
            ),
        ] {
            rows.push(
                candidate(
                    url,
                    Some(title.into()),
                    None,
                    vec![source.into()],
                    &allow,
                    0,
                )
                .unwrap(),
            );
        }
        let selected = rank(rows, query, locality, true, 2, None, None);
        assert_eq!(
            selected
                .iter()
                .filter(|row| row.selected)
                .map(|row| row.url.as_str())
                .collect::<Vec<_>>(),
            ["https://leadminingmuseum.example/"]
        );
        let lead = candidate(
            "https://unapproved.example/museum/",
            Some("Museum of Lead Mining".into()),
            None,
            vec!["wikidata:P856".into()],
            &[],
            1,
        )
        .unwrap();
        assert!(!rank(vec![lead], query, locality, false, 1, None, None)[0].selected);
        assert!(!entity_match(
            "Museum: souvenirs in town. Lead levels were recorded after sampling local reservoirs; mining is a regional concern.",
            &focus_terms(query.unwrap(), locality)
        ));
    }

    #[test]
    fn publisher_selection_is_exact_local_and_diverse() {
        let allow = vec!["museum.example".to_owned(), "tourism.example".to_owned()];
        let rows = [
            ("https://museum.example.bad.example/valley", "Valley"),
            ("https://museum.example/other", "Other"),
            ("https://museum.example/valley", "Valley museum"),
            (
                "https://museum.example/valley?utm_source=blah",
                "Valley museum",
            ),
            ("https://tourism.example/valley", "Valley directions"),
        ];
        let candidates = rows
            .into_iter()
            .filter_map(|(url, title)| candidate(url, Some(title.into()), None, vec![], &allow, 0))
            .collect();
        let output = rank(candidates, Some("Valley"), None, true, 2, None, None);
        assert_eq!(
            output
                .iter()
                .filter(|r| r.selected)
                .map(|r| r.url.as_str())
                .collect::<Vec<_>>(),
            [
                "https://museum.example/valley",
                "https://tourism.example/valley"
            ]
        );
        assert_eq!(output.len(), 4);
    }
}
