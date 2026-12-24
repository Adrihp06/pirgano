//! Public document reads, isolated from legacy fetch cache and behavior.
use crate::Fetcher;
use crate::extract::{
    ExtractedDocument, extract_jsonld_by_schema, extract_public_dom, extract_public_pdf, is_pdf,
};
use crate::fetcher::{Follow, SafeHttpResponse, decode_text, extract_response_bytes};
use crate::robots::RobotsRules;
use pirgano_core::tokens::{estimate_tokens, truncate_to_tokens};
use pirgano_core::{
    DocumentEvidence, DocumentPage, DocumentReason, DocumentRender, DocumentRequest, FetchFormat,
    FetchStatus, PirganoError, document_url_key,
};
use scraper::{ElementRef, Html, Selector};
use std::{
    collections::{BTreeMap, HashSet},
    sync::OnceLock,
    time::{Duration, Instant},
};
use url::Url;

pub(crate) const USER_AGENT: &str = "pirgano/1.0 (+https://github.com/Adrihp06/pirgano)";
const LINKS_MAX: usize = 32;
const JSON_LD_BYTES: usize = 8_192;

pub(crate) fn valid_http_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some()
        && (matches!(url.port_or_known_default(), Some(80 | 443))
            || cfg!(test) && url.host_str() == Some("127.0.0.1"))
}

impl Fetcher {
    pub(crate) async fn strict_document_robots(
        &self,
        url: &Url,
        mut obs: Option<&mut pirgano_core::DocumentHttp>,
    ) -> pirgano_core::Result<RobotsRules> {
        let origin = url.origin().ascii_serialization();
        if let Some(http) = obs.as_deref_mut() {
            http.robots_status = None;
            http.robots_detail = Some("pending".into());
            http.robots_location = None;
        }
        if let Some(rules) = self.document_robots.get(&origin).await {
            if let Some(http) = obs {
                http.robots_detail = Some("cached".into());
            }
            return Ok(rules);
        }
        let robots_url = url
            .join("/robots.txt")
            .map_err(|_| PirganoError::InvalidUrl("robots URL".into()))?;
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            self.document_robots_get(&robots_url),
        )
        .await;
        let (result, location) = match result {
            Ok(Ok((answer, location))) => (Ok(Ok(answer)), location),
            Ok(Err(err)) => (Ok(Err(err)), None),
            Err(late) => (Err(late), None),
        };
        let mut status = None;
        let (detail, rules) = match result {
            Ok(Ok(SafeHttpResponse::Body {
                status_code,
                content_type,
                body_bytes,
                ..
            })) => {
                status = Some(status_code);
                match status_code {
                    200 => {
                        let mime = content_type.split(';').next().unwrap_or_default().trim();
                        if !mime.is_empty() && !mime.eq_ignore_ascii_case("text/plain") {
                            ("media_type", None)
                        } else if std::str::from_utf8(&body_bytes).is_err() {
                            ("encoding", None)
                        } else if let Some(rules) =
                            RobotsRules::from_http_200(&content_type, &body_bytes, "pirgano")
                        {
                            ("parsed", Some(rules))
                        } else {
                            ("invalid_policy", None)
                        }
                    }
                    404 | 410 => ("absent", Some(RobotsRules::default())),
                    300..=399 => ("redirect", None),
                    401 | 403 | 451 => ("access_denied", None),
                    429 => ("rate_limited", None),
                    _ => ("http_status", None),
                }
            }
            Ok(Ok(SafeHttpResponse::NotModified)) => {
                status = Some(304);
                ("unexpected_not_modified", None)
            }
            Err(_) | Ok(Err(PirganoError::Timeout(_))) => ("timeout", None),
            Ok(Err(PirganoError::TooLarge { .. })) => ("too_large", None),
            Ok(Err(PirganoError::SsrfBlocked(_) | PirganoError::DomainBlocked)) => {
                ("network_policy", None)
            }
            Ok(Err(_)) => ("transport", None),
        };
        if let Some(http) = obs {
            http.robots_status = status;
            http.robots_detail = Some(detail.into());
            http.robots_location =
                location.filter(|_| matches!(status, Some(301 | 302 | 303 | 307 | 308)));
        }
        let rules =
            rules.ok_or_else(|| PirganoError::Http("document robots unavailable".into()))?;
        self.document_robots.insert(origin, rules.clone()).await;
        Ok(rules)
    }

    pub async fn read_document(
        &self,
        raw_url: &str,
        request: &DocumentRequest,
        tokens: usize,
        timeout: Duration,
    ) -> DocumentPage {
        let start = Instant::now();
        let mut page = DocumentPage::empty(raw_url);
        if tokio::time::timeout(
            timeout,
            self.read_document_inner(raw_url, request, tokens, &mut page),
        )
        .await
        .is_err()
        {
            if page.http.robots_detail.as_deref() == Some("pending") {
                page.http.robots_detail = Some("timeout".into());
                page.http.robots = pirgano_core::DocumentRobots::Unavailable;
            }
            page.reason = Some(DocumentReason::Timeout);
        }
        page.latency_ms = start.elapsed().as_millis() as u64;
        page
    }

    /// Read a caller-approved documentation index and return same-origin links only.
    /// No linked target is opened. Supports sitemap XML and simple Markdown lists in llms.txt.
    pub async fn document_index(
        &self,
        raw: &str,
        query: Option<&str>,
    ) -> Result<(Vec<(String, String)>, bool), DocumentReason> {
        let mut url = Url::parse(raw).map_err(|_| DocumentReason::InvalidUrl)?;
        if !valid_http_url(&url) {
            return Err(DocumentReason::InvalidUrl);
        }
        if !self.allows(&url) {
            return Err(DocumentReason::DomainPolicy);
        }
        url.set_fragment(None);
        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|_| DocumentReason::Transport)?;
        let body = self.document_index_get(&url).await.map_err(error_reason)?;
        let SafeHttpResponse::Body {
            status_code,
            content_type,
            body_bytes,
            ..
        } = body
        else {
            return Err(DocumentReason::HttpError);
        };
        if let Some(reason) = response_reason(status_code) {
            return Err(reason);
        }
        if body_bytes.len() > 512 * 1024 {
            return Err(DocumentReason::TooLarge);
        }
        let body = decode_text(&body_bytes, &content_type);
        let links = if body.trim_start().starts_with('<') {
            // Return page entries, not recursive sitemap-index targets.
            let (links, _) = crate::map::parse_sitemap_xml(&body);
            links
                .into_iter()
                .map(|(url, _)| (url, String::new()))
                .collect()
        } else {
            markdown_links(&body)
                .into_iter()
                .map(|(href, label)| (href.to_owned(), label.to_owned()))
                .collect::<Vec<_>>()
        };
        let mut seen = HashSet::new();
        let mut links: Vec<_> = links
            .into_iter()
            .filter_map(|(href, label)| {
                let mut dest = url.join(&href).ok()?;
                if dest.origin() != url.origin()
                    || !valid_http_url(&dest)
                    || dest.as_str().len() > 2048
                {
                    return None;
                }
                dest.set_fragment(None);
                let dest = dest.to_string();
                seen.insert(dest.clone())
                    .then(|| (dest, label.chars().take(200).collect()))
            })
            .collect();
        let terms: Vec<_> = query
            .unwrap_or_default()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| s.len() > 2)
            .take(16)
            .map(str::to_lowercase)
            .collect();
        if !terms.is_empty() {
            links.sort_by_cached_key(|(url, label)| {
                let content = format!(
                    "{} {label}",
                    percent_encoding::percent_decode_str(url).decode_utf8_lossy()
                )
                .to_lowercase();
                std::cmp::Reverse(
                    terms
                        .iter()
                        .filter(|term| content.contains(term.as_str()))
                        .count(),
                )
            });
        }
        let truncated = links.len() > 80;
        links.truncate(80);
        Ok((links, truncated))
    }

    async fn read_document_inner(
        &self,
        raw_url: &str,
        req: &DocumentRequest,
        tokens: usize,
        page: &mut DocumentPage,
    ) {
        let Ok(mut url) = Url::parse(raw_url) else {
            page.reason = Some(DocumentReason::InvalidUrl);
            return;
        };
        if !valid_http_url(&url) {
            page.reason = Some(DocumentReason::InvalidUrl);
            return;
        }
        if !self.allows(&url) {
            page.reason = Some(DocumentReason::DomainPolicy);
            return;
        }
        url.set_fragment(None);
        page.normalized_url = document_url_key(url.as_str());
        let key = serde_json::to_string(&(
            url.as_str(),
            tokens,
            &req.schema_types,
            &req.facets,
            &req.query,
            &req.locality,
        ))
        .ok();
        let cache_allowed = !req.follow_same_origin && !req.allow_js && url.query().is_none();
        let queue = Instant::now();
        let Ok(permit) = self.semaphore.clone().acquire_owned().await else {
            page.reason = Some(DocumentReason::Transport);
            return;
        };
        let http_start = Instant::now();
        page.timings.queue_ms = Some(millis(queue));
        if cache_allowed
            && !req.refresh
            && let Some(key) = &key
            && let Some((expires, mut cached)) = self.documents.get(key).await
            && expires > Instant::now()
        {
            // No outbound page read; still apply the current robots policy.
            let robots = self
                .strict_document_robots(&url, Some(&mut page.http))
                .await;
            page.timings.http_ms = Some(millis(http_start));
            if !matches!(&robots, Ok(rules) if rules.is_allowed(url.path())) {
                page.reason = Some(if robots.is_ok() {
                    page.http.robots = pirgano_core::DocumentRobots::Denied;
                    DocumentReason::RobotsDenied
                } else {
                    page.http.robots = pirgano_core::DocumentRobots::Unavailable;
                    DocumentReason::RobotsUnavailable
                });
                return;
            }
            cached.http.robots_status = page.http.robots_status;
            cached.http.robots_detail = page.http.robots_detail.take();
            cached.cached = true;
            cached.http.content_attempts = 0;
            cached.timings = page.timings.clone();
            cached.original_url = raw_url.to_owned();
            *page = cached;
            return;
        }
        let follow = if req.follow_same_site {
            Follow::Site
        } else if req.follow_same_origin {
            Follow::Origin
        } else {
            Follow::None
        };
        let body = self.document_get(&url, follow, &mut page.http).await;
        page.timings.http_ms = Some(millis(http_start));
        let extraction_start = Instant::now();
        let (bytes, ct, final_url) = match body {
            Ok(SafeHttpResponse::Body {
                final_url,
                status_code,
                body_bytes,
                content_type,
                ..
            }) => {
                page.final_url = Some(final_url.clone());
                if let Some(r) = response_reason(status_code) {
                    page.reason = Some(r);
                    return;
                }
                (body_bytes, content_type, final_url)
            }
            Ok(SafeHttpResponse::NotModified) => {
                page.reason = Some(DocumentReason::HttpError);
                return;
            }
            Err(e) => {
                page.reason = Some(error_reason(e));
                return;
            }
        };
        let is_pdf = is_pdf(&bytes, &ct, &final_url);
        let is_html = !is_pdf && (ct.is_empty() || ct.to_ascii_lowercase().contains("html"));
        let schema = req.schema_types.clone();
        let address_scope = req.query.clone().zip(req.locality.clone());
        let extract_url = final_url.clone();
        let extract_ct = ct.clone();
        let extract = move || {
            let handle = tokio::runtime::Handle::current();
            let mut aux = HtmlInfo::default();
            let doc = if is_html {
                let html = decode_text(&bytes, &extract_ct);
                let (doc, info) =
                    read_public_html(&html, &extract_url, &schema, address_scope.as_ref());
                aux = info;
                doc
            } else if is_pdf {
                extract_public_pdf(&bytes, &extract_url)
            } else {
                handle.block_on(extract_response_bytes(
                    &bytes,
                    &extract_ct,
                    &extract_url,
                    FetchFormat::Markdown,
                    false,
                    false,
                    None,
                ))
            };
            (doc, aux)
        };
        let parsed = if is_pdf {
            // Has its own limits, and stops when the request times out.
            crate::pdf::blocking(Some(permit), extract).await.ok()
        } else {
            // The permit follows the blocking work even if the request times out.
            let work = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                extract()
            });
            work.await.ok()
        };
        page.timings.extraction_ms = Some(millis(extraction_start));
        let Some((mut doc, mut aux)) = parsed else {
            page.reason = Some(DocumentReason::ExtractionFailed);
            return;
        };
        if aux.restricted || blocked_excerpt(&doc.content) || doc.status == FetchStatus::Blocked {
            page.reason = Some(DocumentReason::AccessDenied);
            return;
        }
        if doc.status == FetchStatus::JsRequired {
            page.render = DocumentRender::Disabled;
            if req.allow_js && aux.has_script {
                let render_start = Instant::now();
                let rendered = self.render_public_document(&final_url).await;
                page.timings.render_ms = Some(millis(render_start));
                match rendered {
                    Ok(html) => {
                        let extract_render_start = Instant::now();
                        let Ok(permit) = self.semaphore.clone().acquire_owned().await else {
                            page.reason = Some(DocumentReason::Transport);
                            return;
                        };
                        let rendered_url = final_url.clone();
                        let schema = req.schema_types.clone();
                        let address_scope = req.query.clone().zip(req.locality.clone());
                        let parsed = tokio::task::spawn_blocking(move || {
                            let _permit = permit;
                            read_public_html(&html, &rendered_url, &schema, address_scope.as_ref())
                        })
                        .await;
                        *page.timings.extraction_ms.get_or_insert(0) +=
                            millis(extract_render_start);
                        let Ok((rendered, info)) = parsed else {
                            page.reason = Some(DocumentReason::RendererFailed);
                            return;
                        };
                        if info.restricted
                            || blocked_excerpt(&rendered.content)
                            || rendered.status == FetchStatus::Blocked
                        {
                            page.reason = Some(DocumentReason::AccessDenied);
                            page.render = DocumentRender::Failed;
                            return;
                        }
                        if rendered.status == FetchStatus::Ok
                            && rendered.token_count > doc.token_count
                            && rendered.token_count >= 24
                        {
                            (doc, aux) = (rendered, info);
                            page.render = DocumentRender::Chromium;
                        } else {
                            page.reason = Some(DocumentReason::RendererFailed);
                            page.render = DocumentRender::Failed;
                        }
                    }
                    Err(reason) => {
                        page.reason = Some(reason);
                        page.render = DocumentRender::Failed;
                    }
                }
            }
        }
        if ct.to_ascii_lowercase().contains("text/markdown") {
            if let Some((title, body)) = front_matter(&doc.content) {
                doc.title = title.or(doc.title);
                doc.content = body;
            }
            let mut seen = HashSet::new();
            let base = Url::parse(&final_url).expect("validated response URL");
            doc.links = markdown_links(&doc.content)
                .into_iter()
                .filter_map(|(href, text)| {
                    let dest = base.join(href).ok()?;
                    if !valid_http_url(&dest) || !seen.insert(dest.to_string()) {
                        return None;
                    }
                    Some(pirgano_core::ExtractedLink {
                        url: dest.to_string(),
                        text: text.to_owned(),
                        internal: dest.origin() == base.origin(),
                    })
                })
                .take(LINKS_MAX + 1)
                .collect();
        }
        let evidence_start = Instant::now();
        // Signals and passages read the whole text, so they stay off the async
        // threads too, under a permit that lasts as long as the work.
        let Ok(permit) = self.semaphore.clone().acquire_owned().await else {
            page.reason = Some(DocumentReason::Transport);
            return;
        };
        let (mut draft, scoped) = (page.clone(), req.clone());
        let applied = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            apply_extraction(&mut draft, doc, aux, &ct, &final_url, &scoped, tokens);
            draft
        });
        match applied.await {
            Ok(draft) => *page = draft,
            Err(_) => page.reason = Some(DocumentReason::ExtractionFailed),
        }
        *page.timings.extraction_ms.get_or_insert(0) += millis(evidence_start);
        if cache_allowed
            && !page.http.redirect_followed
            && page.reason.is_none()
            && let Some(seconds) = page.http.cache_seconds
            && let Some(key) = key
        {
            self.documents
                .insert(
                    key,
                    (Instant::now() + Duration::from_secs(seconds), page.clone()),
                )
                .await;
        }
    }

    async fn render_public_document(&self, url: &str) -> Result<String, DocumentReason> {
        let endpoint = self
            .cfg
            .fetch
            .document_renderer_url
            .as_deref()
            .and_then(|u| Url::parse(u).ok())
            .filter(|u| {
                u.scheme() == "http"
                    && u.host_str() == Some("127.0.0.1")
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.query().is_none()
                    && u.fragment().is_none()
                    && u.path().starts_with("/document-render/")
            })
            .ok_or(DocumentReason::RendererUnavailable)?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| DocumentReason::RendererUnavailable)?;
        let mut response = client
            .post(endpoint)
            .json(&serde_json::json!({"url": url, "timeout_ms": 7000}))
            .send()
            .await
            .map_err(|_| DocumentReason::RendererFailed)?;
        if !response.status().is_success()
            || response
                .headers()
                .get("x-pirgano-render-policy")
                .and_then(|v| v.to_str().ok())
                != Some("public-document-v1")
        {
            return Err(DocumentReason::RendererFailed);
        }
        let mut out = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| DocumentReason::RendererFailed)?
        {
            if out.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err(DocumentReason::TooLarge);
            }
            out.extend_from_slice(&chunk);
        }
        #[derive(serde::Deserialize)]
        struct RenderOutput {
            html: String,
        }
        serde_json::from_slice::<RenderOutput>(&out)
            .map(|p| p.html)
            .map_err(|_| DocumentReason::RendererFailed)
    }
}

/// Simple inline Markdown links (including reference lists generated by llms.txt).
/// Complex Markdown links may be omitted rather than guessed.
fn markdown_links(content: &str) -> Vec<(&str, &str)> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\[([^\[\]\r\n]{1,200})\]\(([^\s()]{1,2048})\)").unwrap())
        .captures_iter(content)
        .take(160)
        .filter_map(|captures| Some((captures.get(2)?.as_str(), captures.get(1)?.as_str())))
        .collect()
}

pub(crate) fn document_cache_seconds(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    use reqwest::header::{AGE, CACHE_CONTROL, EXPIRES, SET_COOKIE, VARY};
    if headers.contains_key(SET_COOKIE)
        || headers.contains_key(VARY)
        || headers.contains_key(EXPIRES)
    {
        return None;
    }
    let mut public = false;
    let mut ttl: Option<u64> = None;
    for value in headers.get_all(CACHE_CONTROL) {
        for directive in value.to_str().ok()?.split(',') {
            let (key, value) = directive.split_once('=').unwrap_or((directive, ""));
            match key.trim().to_ascii_lowercase().as_str() {
                "public" => public = true,
                "private" | "no-store" | "no-cache" => return None,
                "max-age" | "s-maxage" => {
                    let age = value.trim().trim_matches('"').parse::<u64>().ok()?;
                    ttl = Some(ttl.map_or(age, |previous| previous.min(age)));
                }
                _ => {}
            }
        }
    }
    let age = match headers.get(AGE) {
        Some(age) => age.to_str().ok()?.parse::<u64>().ok()?,
        None => 0,
    };
    let remaining = ttl?.saturating_sub(age).min(120);
    (public && remaining > 0).then_some(remaining)
}

fn millis(start: Instant) -> u64 {
    start.elapsed().as_millis() as u64
}

fn response_reason(status: u16) -> Option<DocumentReason> {
    match status {
        200 => None,
        301 | 302 | 303 | 307 | 308 => Some(DocumentReason::RedirectPolicy),
        401 | 402 | 403 | 407 | 451 => Some(DocumentReason::AccessDenied),
        429 => Some(DocumentReason::RateLimited),
        _ => Some(DocumentReason::HttpError),
    }
}

fn error_reason(err: PirganoError) -> DocumentReason {
    match err {
        PirganoError::InvalidUrl(_) => DocumentReason::InvalidUrl,
        PirganoError::SsrfBlocked(_) => DocumentReason::SsrfBlocked,
        PirganoError::DomainBlocked => DocumentReason::DomainPolicy,
        PirganoError::Timeout(_) => DocumentReason::Timeout,
        PirganoError::RobotsDisallowed(_) => DocumentReason::RobotsDenied,
        PirganoError::TooLarge { .. } => DocumentReason::TooLarge,
        PirganoError::Http(message) if message == "document robots unavailable" => {
            DocumentReason::RobotsUnavailable
        }
        PirganoError::Http(message)
            if message.starts_with("dns lookup failed")
                || message.starts_with("no DNS records") =>
        {
            DocumentReason::Dns
        }
        PirganoError::Http(message) if message.starts_with("host cooldown") => {
            DocumentReason::RateLimited
        }
        _ => DocumentReason::Transport,
    }
}

#[derive(Default)]
struct HtmlInfo {
    table: Option<pirgano_core::DocumentTable>,
    captioned_rows: Vec<(String, String, String)>,
    fields: Vec<pirgano_core::DocumentField>,
    restricted: bool,
    has_script: bool,
    language: Option<String>,
    canonical: Option<String>,
    structured: Vec<serde_json::Value>,
    title: Option<String>,
    h1: Option<String>,
    address_excerpt: Option<String>,
    address_conflict: bool,
    local_blocks: Vec<pirgano_core::DocumentLocalBlock>,
    truncated: bool,
}

// Keep only simple, adjacent label/value pairs. Do not join cells across
// rows or nested widgets. These are publisher declarations, never evidence.
fn visible_fields(dom: &Html, url: &str) -> Vec<pirgano_core::DocumentField> {
    use crate::document_address::inline_lines;
    static LABELS: OnceLock<Selector> = OnceLock::new();
    let selector = LABELS.get_or_init(|| Selector::parse("dl > dt, tr > th:first-child").unwrap());
    dom.select(selector)
        .take(128)
        .filter_map(|node| {
            let next = node.next_siblings().find_map(scraper::ElementRef::wrap)?;
            let element = match (node.value().name(), next.value().name()) {
                ("dt", "dd") => "dl",
                ("th", "td")
                    if next
                        .next_siblings()
                        .find_map(scraper::ElementRef::wrap)
                        .is_none() =>
                {
                    "tr"
                }
                _ => return None,
            };
            let label = inline_lines(node)?.join(" ");
            let value = inline_lines(next)?.join(" ");
            if label.is_empty() || value.is_empty() || label.len() > 80 || value.len() > 256 {
                return None;
            }
            Some(pirgano_core::DocumentField {
                url: url.into(),
                label,
                value,
                element: element.into(),
            })
        })
        .take(24)
        .collect()
}

// A single literal year under its own caption can still be a subject
// hint when rich unrelated rows prevent extracting a complete table.
// Never borrow locality from another row or use a hint as evidence.
fn caption_hint(dom: &Html, entity: &str, locality: &str) -> Option<(String, String, String)> {
    use crate::document_address::inline_lines;
    use pirgano_core::document_geography::{Locality, normalize};
    let target = Locality::parse(locality)?;
    let tables = Selector::parse("table").ok()?;
    let rows = Selector::parse("tr").ok()?;
    let mut hint = None;
    let mut matched = false;
    for (i, table) in dom.select(&tables).take(13).enumerate() {
        if i == 12 {
            return None;
        }
        let mut captions = table
            .child_elements()
            .filter(|e| e.value().name() == "caption");
        let Some(caption) = captions.next().and_then(inline_lines).map(|v| v.join(" ")) else {
            continue;
        };
        if normalize(&caption) != normalize(entity) {
            continue;
        }
        if matched
            || caption.len() > 160
            || captions.next().is_some()
            || table.select(&tables).next().is_some()
            || table
                .ancestors()
                .filter_map(scraper::ElementRef::wrap)
                .any(|p| p.value().name() == "table")
        {
            return None;
        }
        matched = true;
        let mut located = false;
        for (r, row) in table.select(&rows).take(49).enumerate() {
            let mut cells = row.child_elements();
            let k = cells.next()?;
            if r >= 48 || k.value().attr("rowspan").is_some() {
                return None;
            }
            let Some(v) = cells.next() else {
                if k.value().name() == "td" && hint.is_none() {
                    continue;
                }
                return None;
            };
            if cells.next().is_some()
                || k.value().name() != "th"
                || v.value().name() != "td"
                || k.value().attr("colspan").is_some()
                || v.value().attr("colspan").is_some()
                || v.value().attr("rowspan").is_some()
            {
                return None;
            }
            let label = inline_lines(k)?.join(" ");
            let key = normalize(&label);
            let text = v.text().collect::<Vec<_>>().join(" ");
            match key.as_str() {
                "name" | "nombre" | "nom" if normalize(&text) != normalize(entity) => return None,
                "city" | "location" | "localidad" | "ubicacion" | "ciudad" | "ville" | "stadt" => {
                    let place = Locality::parse(&text)?;
                    if located
                        || text.contains([';', '/', '&'])
                        || place.municipality() != target.municipality()
                        || (text.contains(',') && place.country_code().is_none())
                    {
                        return None;
                    }
                    located = true;
                }
                "country" | "pais" | "pays" | "land" | "address" | "direccion" | "adresse" => {
                    return None;
                }
                "established" | "founded" | "opened" | "built" | "fundacion" | "inauguracion"
                | "apertura" => {
                    if hint.is_some() {
                        return None;
                    }
                    let value = inline_lines(v)?.join(" ");
                    if label.len() > 48
                        || value.len() != 4
                        || !value.bytes().all(|b| b.is_ascii_digit())
                    {
                        return None;
                    }
                    hint = Some((caption.clone(), label, value));
                }
                _ => {}
            }
        }
    }
    hint
}

// A page title cannot identify the subject of a comparison table.
// Keep row numbers relative to the visible table and fail closed on a
// change of subject, section, merged cell or a second matching table.
fn scoped_table(dom: &Html, url: &str, entity: &str, locality: &str, info: &mut HtmlInfo) {
    use crate::document_address::inline_lines;
    use pirgano_core::document_geography::{Locality, LocalityMatch, normalize};
    use pirgano_core::{DocumentTable, DocumentTableRow};
    static TABLES: OnceLock<Selector> = OnceLock::new();
    static ROWS: OnceLock<Selector> = OnceLock::new();
    let tables = TABLES.get_or_init(|| Selector::parse("table").unwrap());
    let rows = ROWS.get_or_init(|| Selector::parse("tr").unwrap());
    let Some(target) = Locality::parse(locality) else {
        return;
    };
    let name = normalize(entity);
    let mut found = None;
    for (i, table) in dom.select(tables).take(13).enumerate() {
        if i == 12 {
            return;
        }
        let mut captions = table
            .child_elements()
            .filter(|e| e.value().name() == "caption");
        let caption = captions.next();
        let first = table.select(rows).next();
        let heading = caption.or_else(|| {
            let mut cells = first?.child_elements();
            let cell = cells.next()?;
            (cell.value().name() == "th" && cells.next().is_none()).then_some(cell)
        });
        let Some(node) = heading else { continue };
        if node.value().attr("rowspan").is_some() {
            continue;
        }
        let heading = node
            .text()
            .flat_map(str::split_whitespace)
            .collect::<Vec<_>>()
            .join(" ");
        if name.is_empty() || normalize(&heading) != name {
            continue;
        }
        if found.is_some()
            || captions.next().is_some()
            || heading.len() > 160
            || table.select(tables).next().is_some()
            || table
                .ancestors()
                .filter_map(scraper::ElementRef::wrap)
                .any(|p| p.value().name() == "table")
        {
            return;
        }
        let heading_row = usize::from(caption.is_none());
        let mut result = DocumentTable {
            url: url.into(),
            table: i + 1,
            heading,
            heading_row,
            section: None,
            rows: Vec::new(),
        };
        let mut city = None;
        let mut country = None;
        let mut labels = std::collections::HashSet::new();
        let mut closed = false;
        for (r, row) in table.select(rows).enumerate().skip(heading_row).take(49) {
            if r >= 48 {
                return;
            }
            let mut cells = row.child_elements();
            let Some(k) = cells.next() else { return };
            let Some(v) = cells.next() else {
                // A location subsection is self-contained. Keep scanning
                // for contradictory anchors after its boundary, but never
                // append fields from a different subsection.
                if k.value().name() == "th" && k.value().attr("rowspan").is_none() {
                    let text = k
                        .text()
                        .flat_map(str::split_whitespace)
                        .collect::<Vec<_>>()
                        .join(" ");
                    if matches!(
                        normalize(&text).as_str(),
                        "location" | "ubicacion" | "localisation" | "localizacion" | "standort"
                    ) {
                        if !result.rows.is_empty() || result.section.is_some() || text.len() > 80 {
                            return;
                        }
                        result.section = Some((r + 1, text));
                        continue;
                    }
                    if result.section.is_some() && city.is_some() {
                        closed = true;
                        continue;
                    }
                }
                // A leading illustration has no bearing on the subject.
                if result.rows.is_empty()
                    && k.value().name() == "td"
                    && k.value().attr("rowspan").is_none()
                    && k.text().all(|t| t.trim().is_empty())
                {
                    continue;
                }
                return;
            };
            if cells.next().is_some() {
                return;
            }
            if closed {
                let key = normalize(&k.text().collect::<String>());
                if !matches!(
                    key.as_str(),
                    "established"
                        | "founded"
                        | "area"
                        | "superficie"
                        | "type"
                        | "tipo"
                        | "capacity"
                        | "capacidad"
                        | "opened"
                        | "apertura"
                        | "inauguracion"
                        | "fundacion"
                        | "built"
                        | "architect"
                        | "arquitecto"
                ) {
                    return;
                }
                continue;
            }
            if k.value().name() != "th"
                || v.value().name() != "td"
                || [k, v].iter().any(|e| {
                    e.value().attr("rowspan").is_some() || e.value().attr("colspan").is_some()
                })
            {
                return;
            }
            let Some(k) = inline_lines(k) else { return };
            if k.len() != 1 {
                return;
            }
            let label = k.join(" ");
            let key = normalize(&label);
            if matches!(
                key.as_str(),
                "website"
                    | "site web"
                    | "visitors"
                    | "visitantes"
                    | "director"
                    | "curators"
                    | "coordinates"
                    | "coordenadas"
            ) {
                continue;
            }
            let Some(v) = inline_lines(v) else { return };
            if v.len() != 1 {
                return;
            }
            let value = v.join(" ");
            if label.len() > 80 || value.len() > 192 || !labels.insert(key.clone()) {
                return;
            }
            match key.as_str() {
                "name" | "nombre" | "nom" | "nome" if normalize(&value) == name => {}
                "city" | "municipality" | "location" | "localidad" | "municipio" | "ciudad"
                | "ubicacion" | "ville" | "commune" | "cidade" | "citta" | "stadt" => {
                    if city.replace(value.clone()).is_some() || value.contains(['/', ';', '&']) {
                        return;
                    }
                }
                "country" | "pais" | "pays" | "land" | "paese" => {
                    if country.replace(value.clone()).is_some() {
                        return;
                    }
                }
                // Do not assume a street belongs to the city in another
                // row. Require the address itself to end in that city.
                "address" | "direccion" | "adresse" => {
                    let Some((street, town)) = value.split_once(',') else {
                        return;
                    };
                    if street.is_empty() || normalize(town) != target.municipality() {
                        return;
                    }
                }
                "established" | "founded" | "opened" | "built" | "fundacion" | "inauguracion"
                | "creacion" | "creation" | "ouverture" | "apertura" | "grundung" | "type"
                | "tipo" | "area" | "superficie" | "capacity" | "capacidad" | "capacite"
                | "architect" | "arquitecto" | "architecte" | "architekt"
                    if result.section.is_none() => {}
                _ => return,
            }
            result.rows.push(DocumentTableRow {
                row: r + 1,
                label,
                value,
            });
        }
        found = Some((result, city, country));
    }
    let Some((table, city, country)) = found else {
        return;
    };
    if let Some(mut location) = city {
        if let Some(country) = country {
            if location.contains(',') || country.contains(',') {
                return;
            }
            location.push_str(", ");
            location.push_str(&country);
        }
        if location.contains(',')
            && !locality.contains(',')
            && (location.matches(',').count() != 1
                || Locality::parse(&location).is_none_or(|p| p.country_code().is_none()))
        {
            return;
        }
        let Some(place) = Locality::parse(&location) else {
            return;
        };
        if target.compare(&place) != LocalityMatch::Match || table.rows.len() > 8 {
            return;
        }
        info.table = Some(table);
    }
}

/// Build the visible DOM once for the scoped fields, the links and the text.
fn read_public_html(
    html: &str,
    url: &str,
    schemas: &[String],
    address_scope: Option<&(String, String)>,
) -> (ExtractedDocument, HtmlInfo) {
    let dom = crate::extract::visible_dom(html);
    let info = inspect_scoped_html(html, &dom, url, schemas, address_scope);
    (extract_public_dom(html, dom, url), info)
}

fn inspect_scoped_html(
    html: &str,
    dom: &Html,
    base: &str,
    schemas: &[String],
    address_scope: Option<&(String, String)>,
) -> HtmlInfo {
    let mut info = inspect_html(html, base, schemas);
    if !info.restricted
        && let Some((entity, locality)) = address_scope
    {
        info.fields = visible_fields(dom, base);
        info.h1 = first_heading(dom);
        scoped_table(dom, base, entity, locality, &mut info);
        if info.table.is_none() && !locality.contains(',') {
            info.captioned_rows
                .extend(caption_hint(dom, entity, locality));
        }
        info.local_blocks = crate::document_context::local_blocks(dom);
        match crate::document_address::address_excerpt(dom, entity, locality) {
            Ok(excerpt) => info.address_excerpt = excerpt,
            Err(()) => info.address_conflict = true,
        }
    }
    info
}

fn first_heading(dom: &Html) -> Option<String> {
    static H1: OnceLock<Selector> = OnceLock::new();
    dom.select(H1.get_or_init(|| Selector::parse("h1").unwrap()))
        .take(8)
        .map(collapsed_text)
        .find(|text| !text.is_empty())
}

fn collapsed_text(node: ElementRef<'_>) -> String {
    node.text()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

fn inspect_html(html: &str, base: &str, schemas: &[String]) -> HtmlInfo {
    static HEAD: OnceLock<Selector> = OnceLock::new();
    let selector = HEAD
        .get_or_init(|| Selector::parse("title, h1, html[lang], link[rel~=canonical]").unwrap());
    let mut info = HtmlInfo::default();
    let base = Url::parse(base).ok();
    let dom = crate::parse::parse(html);
    for node in dom.select(selector).take(100) {
        match node.value().name() {
            "title" | "h1" => {
                let text = node.text().collect::<String>().trim().to_lowercase();
                info.restricted |= [
                    "just a moment",
                    "access denied",
                    "request blocked",
                    "verify you are human",
                    "verifying that you are not a robot",
                    "verify that you are not a robot",
                    "checking your browser",
                    "captcha",
                    "acceso denegado",
                    "acesso negado",
                ]
                .iter()
                .any(|marker| text.starts_with(marker));
                // Icons carry their own <title>; only the document's counts.
                if node.value().name() == "title"
                    && info.title.is_none()
                    && node
                        .parent()
                        .and_then(ElementRef::wrap)
                        .is_none_or(|parent| parent.value().name() == "head")
                {
                    info.title = Some(collapsed_text(node)).filter(|text| !text.is_empty());
                }
            }
            "html" => {
                info.language = node
                    .value()
                    .attr("lang")
                    .filter(|lang| lang.len() <= 32)
                    .map(str::to_owned)
            }
            "link" if info.canonical.is_none() => {
                info.canonical = base
                    .as_ref()
                    .and_then(|base| {
                        node.value()
                            .attr("href")
                            .and_then(|href| base.join(href).ok())
                            .filter(|target| {
                                target.origin() == base.origin()
                                    && valid_http_url(target)
                                    && target.as_str().len() <= 2048
                            })
                    })
                    .map(|target| target.to_string());
            }
            _ => {}
        }
    }
    info.has_script = html.to_ascii_lowercase().contains("<script");
    info.restricted |= html.contains("cf-browser-verification")
        || html.contains("cf-chl-")
        || html.contains("captcha-delivery.com/");
    // Schema.org paywall signal; never render or expose hidden article content from it.
    let lower = html.to_ascii_lowercase();
    info.restricted |= lower
        .match_indices("\"isaccessibleforfree\"")
        .any(|(i, key)| {
            lower[i + key.len()..]
                .trim_start()
                .strip_prefix(':')
                .is_some_and(|s| {
                    let s = s.trim_start();
                    s.starts_with("false") || s.starts_with("\"false\"")
                })
        });
    let mut budget = JSON_LD_BYTES;
    if !info.restricted && !schemas.is_empty() {
        for value in extract_jsonld_by_schema(html, schemas) {
            let size = value.to_string().len();
            if size > budget || info.structured.len() >= 8 {
                info.truncated = true;
                continue;
            }
            budget -= size;
            info.structured.push(value);
        }
    }
    info
}

/// Metadata before a Markdown body is not visible text and cannot be quoted.
fn front_matter(content: &str) -> Option<(Option<String>, String)> {
    let (header, body) = content.strip_prefix("---\n")?.split_once("\n---\n")?;
    let mut title = None;
    for line in header.lines() {
        let (key, value) = line.split_once(':')?;
        if key == "title" {
            title = Some(value.trim().trim_matches('"').to_owned()).filter(|t| !t.is_empty());
        }
    }
    Some((title, body.trim_start().to_owned()))
}

fn blocked_excerpt(content: &str) -> bool {
    let start = content.chars().take(500).collect::<String>().to_lowercase();
    [
        "subscribe to continue reading",
        "please log in to continue",
        "sign in to continue reading",
        "verify you are human",
        "verifying that you are not a robot",
        "verify that you are not a robot",
        "antes de continuar, inicia sesión",
        "inicie sessão para continuar",
    ]
    .iter()
    .any(|marker| start.contains(marker))
}

fn apply_extraction(
    page: &mut DocumentPage,
    doc: ExtractedDocument,
    info: HtmlInfo,
    ct: &str,
    url: &str,
    req: &DocumentRequest,
    tokens: usize,
) {
    page.declared_canonical_url = info.canonical;
    // The extractor may prefer a social headline or description.
    page.metadata.title = info
        .title
        .or(doc.title)
        .map(|s| s.chars().take(300).collect());
    page.metadata.language = info.language.or(doc.language);
    page.metadata.author = doc.author.map(|s| s.chars().take(300).collect());
    page.metadata.published_at = doc.published_at.map(|t| t.to_rfc3339());
    page.metadata.media_type = doc.page_type;
    page.metadata.content_type = Some(ct.chars().take(256).collect());
    let mut seen = HashSet::new();
    page.truncated = info.truncated || doc.links.len() > LINKS_MAX;
    let mut links = doc.links;
    // Rank before the output cap so long menus do not hide relevant links.
    if links.len() > LINKS_MAX && req.locality.is_some() {
        let terms: Vec<_> = req
            .facets
            .values()
            .flatten()
            .map(|t| t.to_lowercase())
            .collect();
        links.sort_by_cached_key(|link| {
            let label = format!("{} {}", link.text, link.url).to_lowercase();
            let matches = terms.iter().filter(|t| label.contains(t.as_str())).count();
            std::cmp::Reverse((matches > 0 && link.internal, matches))
        });
    }
    page.links = links
        .into_iter()
        .filter(|link| {
            link.url.len() <= 2048
                && Url::parse(&link.url).is_ok_and(|url| valid_http_url(&url))
                && seen.insert(link.url.clone())
        })
        .take(LINKS_MAX)
        .map(|mut link| {
            link.text = link.text.chars().take(200).collect();
            link
        })
        .collect();
    page.structured_data = info.structured;
    page.local_blocks = info.local_blocks;
    page.captioned_rows = info.captioned_rows;
    page.unverified_table = info.table;
    if info.address_conflict && page.reason.is_none() {
        page.reason = Some(DocumentReason::LocalityConflict);
        page.structured_data.clear();
    }
    page.reason = page.reason.or(match doc.status {
        FetchStatus::Ok if doc.content.trim().is_empty() && info.address_excerpt.is_none() => {
            Some(DocumentReason::EmptyText)
        }
        FetchStatus::Ok => None,
        FetchStatus::JsRequired => Some(DocumentReason::JsRequired),
        FetchStatus::UnsupportedContentType => Some(DocumentReason::UnsupportedType),
        _ if page.metadata.media_type.as_deref() == Some("pdf") => {
            Some(DocumentReason::PdfTextUnavailable)
        }
        _ => Some(DocumentReason::ExtractionFailed),
    });
    if page.reason.is_none() || page.reason == Some(DocumentReason::LocalityConflict) {
        page.unverified_fields = info
            .fields
            .into_iter()
            .filter(|field| {
                let label = field.label.to_lowercase();
                req.facets
                    .values()
                    .flatten()
                    .any(|term| label.contains(&term.to_lowercase()))
            })
            .take(8)
            .collect();
        if let (Some(query), Some(locality)) = (&req.query, &req.locality) {
            // Observe the whole text, before the output budget cuts it.
            page.place_signals = Some(crate::document_signals::place_signals(
                page.metadata.title.as_deref(),
                info.h1.as_deref(),
                &doc.content,
                query,
                locality,
            ));
        }
        let pdf = page.metadata.media_type.as_deref() == Some("pdf");
        let address = info
            .address_excerpt
            .filter(|excerpt| estimate_tokens(excerpt) <= tokens / 2);
        let remaining = tokens.saturating_sub(address.as_deref().map_or(0, estimate_tokens));
        let text = if doc.content.trim().is_empty() {
            address.as_deref().unwrap_or_default()
        } else {
            &doc.content
        };
        let (content, mut evidence) = retain_evidence(
            text,
            url,
            &req.facets,
            remaining,
            pdf,
            req.query.as_deref().filter(|_| req.locality.is_some()),
        );
        if let Some(excerpt) = address {
            evidence.retain(|e| e.facet != "locality");
            evidence.push(DocumentEvidence {
                facet: "locality".into(),
                url: url.into(),
                excerpt,
                heading: None,
                contact_block: true,
                scope_anchor: None,
                page: None,
            });
        }
        page.truncated |= content.len() < doc.content.len();
        page.content_format = Some(if pdf { "text" } else { "markdown" }.into());
        page.content = Some(content.replace('\u{c}', ""));
        if let Some(reason) = page.reason {
            page.unverified_excerpts = evidence
                .into_iter()
                .map(|excerpt| pirgano_core::UnverifiedDocumentExcerpt { excerpt, reason })
                .collect();
        } else {
            page.evidence = evidence;
        }
    }
}

fn term_present(text: &str, term: &str) -> bool {
    text.match_indices(term).any(|(start, hit)| {
        !text[..start]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
            && !text[start + hit.len()..]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric)
    })
}

/// Do not turn a venue name, breadcrumb or heading into an asserted datum.
fn substantive_excerpt(excerpt: &str) -> bool {
    let words = excerpt
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphabetic))
        .count();
    let lower = excerpt.to_lowercase();
    words >= 7
        || words >= 3
            && (excerpt.chars().any(|c| c.is_ascii_digit())
                || [
                    "calle ",
                    "c/ ",
                    " rua ",
                    " street",
                    " road",
                    " avenue",
                    " ausgang",
                    "entrada gratuita",
                    "entrada libre",
                    "free admission",
                ]
                .iter()
                .any(|marker| lower.contains(marker)))
}

fn retain_evidence(
    content: &str,
    url: &str,
    facets: &BTreeMap<String, Vec<String>>,
    tokens: usize,
    pdf: bool,
    name: Option<&str>,
) -> (String, Vec<DocumentEvidence>) {
    let mut heading = None;
    let mut passages = Vec::new();
    let mut page = pdf.then_some(1u32);
    for line in content.lines() {
        if line == "\u{c}" {
            page = page.map(|number| number.saturating_add(1));
            heading = None;
            continue;
        }
        let mut part = line.trim();
        if part.starts_with('#') {
            let (line, rest) = part.split_once('\n').unwrap_or((part, ""));
            heading = Some(
                line.trim_start_matches('#')
                    .trim()
                    .chars()
                    .take(160)
                    .collect::<String>(),
            );
            part = rest.trim();
        }
        if !part.is_empty() {
            let auxiliary = crate::document_passages::auxiliary(part)
                || heading
                    .as_deref()
                    .is_some_and(crate::document_passages::auxiliary_heading);
            passages.push((heading.clone(), part, page, auxiliary));
        }
    }
    let mut evidence = Vec::new();
    let mut used = HashSet::new();
    let mut left = tokens;
    let allocation = ((tokens / 2) / facets.len().max(1)).clamp(12, 72);
    // The verifier adds `locality` itself. Let requested facets choose first
    // so that it cannot take the only passage another facet needs.
    let (automatic, requested): (Vec<_>, Vec<_>) =
        facets.iter().partition(|(facet, _)| *facet == "locality");
    for (facet, terms) in requested.into_iter().chain(automatic) {
        if left < 12 {
            break;
        }
        let terms: Vec<_> = terms
            .iter()
            .map(|term| term.trim().to_lowercase())
            .collect();
        let kind = crate::document_passages::Kind::of(facet, &terms);
        if let Some((_, _, _, heading, excerpt, page)) = passages
            .iter()
            .take(2048)
            .enumerate()
            // An address or a date in a bibliography is about the source. Any
            // other facet may be asking for the sources themselves.
            .filter(|(_, (_, _, _, auxiliary))| {
                !auxiliary || kind == crate::document_passages::Kind::Other
            })
            .filter_map(|(i, (heading, passage, page, _))| {
                let heading_lc = heading.as_deref().unwrap_or("").to_lowercase();
                let heading_score = terms
                    .iter()
                    .filter(|term| term_present(&heading_lc, term))
                    .count();
                let starts = std::iter::once(0)
                    .chain(passage.char_indices().filter_map(|(j, ch)| {
                        let next = j + ch.len_utf8();
                        (matches!(ch, '.' | ';' | '!' | '?')
                            && passage[next..].starts_with(char::is_whitespace))
                        .then_some(next)
                    }))
                    .take(12);
                starts
                    .filter_map(|offset| {
                        let tail = passage[offset..].trim_start();
                        let tail = tail
                            .char_indices()
                            .nth(600)
                            .map_or(tail, |(j, _)| &tail[..j]);
                        let cap = allocation.min(left);
                        let separator = |label: &str| label.trim_end_matches(':').to_lowercase();
                        let mut excerpt = truncate_to_tokens(tail, cap);
                        if !substantive_excerpt(&excerpt)
                            && offset == 0
                            && [
                                "location",
                                "address",
                                "dirección",
                                "localização",
                                "transporte",
                                "contact",
                                "contacto",
                                "opening hours",
                                "horario",
                                "acceso",
                            ]
                            .contains(&separator(tail).as_str())
                            && let Some((next_heading, next, next_page, _)) = passages.get(i + 1)
                            && next_page == page
                            && next_heading == heading
                            && substantive_excerpt(next)
                        {
                            excerpt = truncate_to_tokens(&format!("{tail}\n{next}"), cap);
                        }
                        if !substantive_excerpt(&excerpt) || used.contains(&excerpt) {
                            return None;
                        }
                        let lower = excerpt.to_lowercase();
                        let score = heading_score
                            + kind.score(&excerpt, name)
                            + 3 * terms
                                .iter()
                                .filter(|term| term_present(&lower, term))
                                .count();
                        (score > 0).then_some((score, i, offset, heading, excerpt, page))
                    })
                    .max_by_key(|(score, _, offset, _, _, _)| (*score, std::cmp::Reverse(*offset)))
            })
            .max_by_key(|(score, i, _, _, _, _)| (*score, std::cmp::Reverse(*i)))
        {
            left = left.saturating_sub(estimate_tokens(&excerpt));
            used.insert(excerpt.clone());
            evidence.push(DocumentEvidence {
                facet: facet.clone(),
                url: url.into(),
                excerpt,
                heading: heading.clone(),
                contact_block: false,
                scope_anchor: None,
                page: *page,
            });
        }
    }
    (truncate_to_tokens(content, left), evidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_extraction_returns_the_visible_multiline_contact_as_a_single_quote() {
        let html = "<main><section><p>LA NEOMUDÉJAR</p><p>C/ Antonio Nebrija, s/n</p><p>28007 Madrid</p></section></main>";
        let url = "https://museum.example/contact/";
        let scope = ("La Neomudéjar".to_owned(), "Madrid".to_owned());
        let req = DocumentRequest {
            query: Some(scope.0.clone()),
            locality: Some(scope.1.clone()),
            ..Default::default()
        };
        let mut page = DocumentPage::empty(url);
        let (doc, info) = read_public_html(html, url, &[], Some(&scope));
        apply_extraction(&mut page, doc, info, "text/html", url, &req, 100);
        assert_eq!(page.evidence[0].facet, "locality");
        assert_eq!(
            page.evidence[0].excerpt,
            "LA NEOMUDÉJAR\nC/ Antonio Nebrija, s/n\n28007 Madrid"
        );
        assert_eq!(page.evidence[0].url, url);
    }

    #[test]
    fn identity_heading_is_not_evidence_but_a_real_address_is() {
        let facets = BTreeMap::from([
            ("identity".into(), vec!["Example Museum".into()]),
            ("access".into(), vec!["dirección".into()]),
        ]);
        let content = "EXAMPLE MUSEUM\nDirección:\nC/ Antonio Nebrija, s/n, Madrid";
        let (_, evidence) = retain_evidence(
            content,
            "https://museum.example/",
            &facets,
            200,
            false,
            None,
        );
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].facet, "access");
        assert!(evidence[0].excerpt.contains("Antonio Nebrija"));
    }

    #[test]
    fn automatic_locality_does_not_take_the_passage_of_a_requested_facet() {
        let facets = BTreeMap::from([
            ("locality".into(), vec!["kenton".into()]),
            ("place".into(), vec!["located".into()]),
        ]);
        let content = "Orchid Library is located in Kenton, United Kingdom.";
        let (_, evidence) = retain_evidence(
            content,
            "https://library.example/",
            &facets,
            200,
            false,
            None,
        );
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].facet, "place");
    }

    #[test]
    fn markdown_metadata_is_a_title_and_not_a_passage() {
        let page =
            "---\ntitle: Orchid Library in Kenton\nimage: https://x.test/a\n---\n\nReading room.";
        assert_eq!(
            front_matter(page),
            Some((
                Some("Orchid Library in Kenton".into()),
                "Reading room.".into()
            ))
        );
        assert_eq!(front_matter("---\nA rule, then prose.\n---\nMore."), None);
    }

    #[test]
    fn an_icon_title_is_not_the_page_title() {
        let html = "<html><body><svg><title>Menu</title></svg></body></html>";
        assert_eq!(inspect_html(html, "https://x.test/", &[]).title, None);
        let html = "<html><head><title>Orchid\n Library</title></head><body><svg><title>Menu</title></svg></body></html>";
        assert_eq!(
            inspect_html(html, "https://x.test/", &[]).title.as_deref(),
            Some("Orchid Library")
        );
    }

    #[test]
    fn a_bibliography_answers_only_who_asks_for_it() {
        let content = "Orchid Library opened to readers of the whole county.\n\n## References\n\n1. Smith, J. A history of the library, founded 1901, High Street 5, Kenton Press.";
        let read = |facet: &str, term: &str| {
            let facets = BTreeMap::from([(facet.into(), vec![term.into()])]);
            retain_evidence(content, "https://x.example/", &facets, 200, false, None).1
        };
        assert!(read("sources", "history")[0].excerpt.contains("Smith"));
        assert!(read("makers", "smith")[0].excerpt.contains("Smith"));
        for (facet, term) in [("history", "founded"), ("address", "street")] {
            let shown = read(facet, term);
            assert!(shown.iter().all(|e| !e.excerpt.contains("Smith")));
        }
    }

    /// Text that repeats what the signals and the passages look for.
    const HOSTILE: [&str; 6] = [
        "closed ",
        "located in Kenton ",
        "12345 Kenton ",
        "Kenton. calle 1 ",
        "[a](",
        "| Location | Kenton ",
    ];

    fn hostile_request() -> DocumentRequest {
        DocumentRequest {
            query: Some("Orchid Library".into()),
            locality: Some("Kenton".into()),
            facets: BTreeMap::from([
                ("address".into(), vec!["address".into()]),
                ("history".into(), vec!["history".into()]),
            ]),
            ..Default::default()
        }
    }

    #[test]
    fn a_page_of_one_line_costs_time_in_proportion_to_its_size() {
        let (done, finished) = std::sync::mpsc::channel();
        for pattern in HOSTILE {
            let done = done.clone();
            // A quadratic search would never end: leave its thread behind.
            std::thread::spawn(move || {
                for size in [256 << 10, 1 << 20, 4 << 20] {
                    let doc = ExtractedDocument {
                        content: pattern.repeat(size / pattern.len()),
                        ..crate::extract::extract_plain_or_json("", "text/plain", "https://x.test/")
                    };
                    let doc = ExtractedDocument {
                        status: FetchStatus::Ok,
                        ..doc
                    };
                    let mut page = DocumentPage::empty("https://x.test/");
                    let (info, url) = (HtmlInfo::default(), "https://x.test/");
                    apply_extraction(&mut page, doc, info, "", url, &hostile_request(), 1200);
                    assert!(page.place_signals.is_some());
                    done.send((pattern, size)).unwrap();
                }
            });
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        for n in 0..3 * HOSTILE.len() {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(finished.recv_timeout(left).is_ok(), "only {n} pages ended");
        }
    }

    /// Each took minutes, and hours in a debug build, of a thread that nobody can stop.
    #[test]
    fn empty_elements_do_not_cost_the_square_of_the_page() {
        let (done, finished) = std::sync::mpsc::channel();
        let pages = crate::parse::tests::costly_pages(1 << 20).into_iter();
        let pages: Vec<_> = pages.filter(|(name, _)| name.contains("blank")).collect();
        let count = pages.len();
        for (name, html) in pages {
            let done = done.clone();
            // It would not end: leave its thread behind.
            std::thread::spawn(move || {
                let (doc, _) = read_public_html(&html, "https://example.com/", &[], None);
                assert!(doc.content.contains("ordinary words"), "{name}");
                done.send(name).unwrap();
            });
        }
        let deadline = Instant::now() + Duration::from_secs(120);
        for n in 0..count {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(finished.recv_timeout(left).is_ok(), "only {n} pages ended");
        }
    }

    /// The extractors recurse into the page, and overflowing the stack ends the process.
    #[test]
    fn public_pages_are_cut_at_a_readable_depth() {
        let html = format!("<main>{}<p>Some ordinary words.", "<b><i>".repeat(20_000));
        let dom = crate::extract::visible_dom(&html);
        let depth = dom
            .tree
            .nodes()
            .map(|node| node.ancestors().take(600).count());
        assert!(depth.max().unwrap() < 600);
        let (doc, _) = read_public_html(&html, "https://example.com/", &[], None);
        assert!(doc.content.contains("ordinary words"));
    }

    /// The whole way of a public page: its fields, text, signals and passages.
    #[test]
    fn tables_of_public_documents_reserve_memory_in_proportion_to_the_page() {
        const ALONE: &str = "PIRGANO_TEST_ALONE";
        if std::env::var_os(ALONE).is_none() {
            // It counts every allocation, so no other test can run at the same time.
            let name = "tables_of_public_documents_reserve_memory_in_proportion_to_the_page";
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    &format!("document::tests::{name}"),
                    "--nocapture",
                ])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{output:?}");
            assert!(text.contains("1 passed"), "{text}");
            return;
        }
        let request = hostile_request();
        let scope = request.query.clone().zip(request.locality.clone());
        let url = "https://example.com/";
        for (i, html) in crate::counted::pages_with_tables().iter().enumerate() {
            let size = html.len() + (1 << 17);
            let (memory, output) = crate::counted::peak(|| {
                let (doc, info) = read_public_html(html, url, &[], scope.as_ref());
                let output = doc.content.len();
                let mut page = DocumentPage::empty(url);
                apply_extraction(&mut page, doc, info, "text/html", url, &request, 1200);
                assert!(page.place_signals.is_some());
                output
            });
            let sizes = format!("{i} {} {memory} {output}", html.len());
            assert!(memory < 100 * size && output < 4 * size, "{sizes}");
        }
    }

    #[test]
    fn hostile_reads_leave_the_async_threads_free() {
        let (done, finished) = std::sync::mpsc::channel();
        // A blocked runtime cannot be stopped: leave its thread behind.
        std::thread::spawn(move || {
            read_hostile_pages_together();
            done.send(()).unwrap();
        });
        assert!(finished.recv_timeout(Duration::from_secs(60)).is_ok());
    }

    fn read_hostile_pages_together() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                while let Ok((mut socket, _)) = listener.accept().await {
                    tokio::spawn(async move {
                        let mut buf = [0; 2048];
                        let n = socket.read(&mut buf).await.unwrap_or(0);
                        let robots = buf[..n].starts_with(b"GET /robots.txt ");
                        let body = if robots {
                            "User-agent: *\nDisallow:\n".to_owned()
                        } else {
                            "closed located in Kenton ".repeat(12_000)
                        };
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(reply.as_bytes()).await;
                    });
                }
            });
            let mut cfg = pirgano_core::PirganoConfig::default();
            cfg.fetch.per_domain_rps = 50;
            cfg.fetch.max_concurrency = 2;
            let mut fetcher =
                Fetcher::new(std::sync::Arc::new(cfg), crate::CacheStore::open_in_memory().unwrap()).unwrap();
            fetcher.document_ssrf = crate::SsrfGuard::new(true).unwrap(); // loopback fixture only
            let request = hostile_request();
            let wait = Duration::from_secs(60);
            let reads = futures::future::join_all((0..6).map(|n| {
                let (fetcher, request) = (fetcher.clone(), request.clone());
                let url = format!("{origin}/{n}");
                tokio::spawn(async move { fetcher.read_document(&url, &request, 1200, wait).await })
            }));
            tokio::pin!(reads);
            let mut slowest = Duration::ZERO;
            let pages = loop {
                let start = Instant::now();
                let answer = tokio::spawn(async {});
                tokio::select! {
                    pages = &mut reads => break pages,
                    _ = answer => {}
                }
                slowest = slowest.max(start.elapsed());
                tokio::time::sleep(Duration::from_millis(5)).await;
            };
            for page in pages {
                let page = page.unwrap();
                assert!(page.place_signals.is_some(), "{:?}", page.reason);
            }
            assert!(slowest < Duration::from_secs(1), "{slowest:?}");
            // A caller that goes away leaves the permit with the work.
            let url = format!("{origin}/abandoned");
            let late = Duration::from_millis(30);
            for _ in 0..4 {
                fetcher.read_document(&url, &request, 1200, late).await;
            }
            let all = tokio::time::timeout(wait, fetcher.semaphore.acquire_many(2)).await;
            assert!(all.expect("the abandoned work ends").is_ok());
        });
    }

    #[test]
    fn challenge_and_paywall_are_not_evidence() {
        for html in [
            "<title>Just a moment...</title><article>long fake text</article>",
            "<script type='application/ld+json'>{\"isAccessibleForFree\": false}</script>",
        ] {
            assert!(inspect_html(html, "https://museum.example/", &[]).restricted);
        }
    }

    #[test]
    fn canonical_is_declarative_and_same_origin() {
        let html = "<html lang='pt-PT'><link rel='canonical' href='https://other.example/x'><link rel='canonical' href='/percurso'></html>";
        let info = inspect_html(html, "https://museum.example/index", &[]);
        assert_eq!(
            info.canonical.as_deref(),
            Some("https://museum.example/percurso")
        );
        assert_eq!(info.language.as_deref(), Some("pt-PT"));
    }

    #[test]
    fn bounded_evidence_can_find_a_late_section_without_inventing_a_facet() {
        let facets = BTreeMap::from([
            ("history".into(), vec!["history".into()]),
            ("prices".into(), vec!["euros".into()]),
        ]);
        let text = format!(
            "{}\n\n## History\nThe museum opened in 1970.",
            "More introductory text. ".repeat(90)
        );
        let (content, evidence) =
            retain_evidence(&text, "https://museum.example/", &facets, 72, false, None);
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].facet, "history");
        assert_eq!(evidence[0].excerpt, "The museum opened in 1970.");
        assert!(content.len() < text.len());
        assert!(estimate_tokens(&content) + estimate_tokens(&evidence[0].excerpt) <= 72);
    }

    #[test]
    fn redirect_and_access_never_become_text() {
        assert_eq!(response_reason(301), Some(DocumentReason::RedirectPolicy));
        assert_eq!(response_reason(403), Some(DocumentReason::AccessDenied));
        assert_eq!(response_reason(429), Some(DocumentReason::RateLimited));
    }

    #[tokio::test]
    async fn local_http_observation_checks_robots_never_follows_by_default_and_caches_public() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            sync::{Arc, Mutex},
        };
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let paths = Arc::new(Mutex::new(Vec::new()));
        let received = paths.clone();
        std::thread::spawn(move || {
            for stream in server.incoming().take(6) {
                let mut stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(n) if n > 0 => request.extend_from_slice(&buffer[..n]),
                        _ => break,
                    }
                }
                let raw = String::from_utf8_lossy(&request);
                let path = raw.split_whitespace().nth(1).unwrap_or_default();
                assert!(raw.to_ascii_lowercase().contains("user-agent: pirgano/1.0"));
                received.lock().unwrap().push(path.to_owned());
                let (status, extra, body) = match path {
                    "/robots.txt" => (
                        "200 OK",
                        "Content-Type: text/plain\r\n",
                        "User-agent: *\nDisallow: /denied\n",
                    ),
                    "/redirect" => ("301 Moved Permanently", "Location: /docs\r\n", ""),
                    "/docs" => (
                        "200 OK",
                        "Content-Type: text/markdown\r\nCache-Control: public, max-age=60\r\n",
                        "# History\nThe museum opened in 1970. [Details](/details)",
                    ),
                    "/busy" => (
                        "429 Too Many Requests",
                        "Retry-After: 30\r\n",
                        "do not use as evidence",
                    ),
                    _ => panic!("unexpected path: {path}"),
                };
                write!(stream, "HTTP/1.1 {status}\r\n{extra}Connection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let mut cfg = pirgano_core::PirganoConfig::default();
        cfg.fetch.per_domain_rps = 10;
        let mut fetcher =
            Fetcher::new(Arc::new(cfg), crate::CacheStore::open_in_memory().unwrap()).unwrap();
        let request = DocumentRequest {
            facets: BTreeMap::from([("history".into(), vec!["history".into()])]),
            ..Default::default()
        };
        let timeout = Duration::from_secs(3);
        let private = fetcher
            .read_document(&format!("{origin}/docs"), &request, 128, timeout)
            .await;
        assert_eq!(private.reason, Some(DocumentReason::SsrfBlocked));
        fetcher.document_ssrf = crate::SsrfGuard::new(true).unwrap(); // loopback fixture only
        let redirect = fetcher
            .read_document(&format!("{origin}/redirect"), &request, 128, timeout)
            .await;
        assert_eq!(redirect.http.initial_status, Some(301));
        assert_eq!(redirect.http.location.as_deref(), Some("/docs"));
        assert_eq!(redirect.reason, Some(DocumentReason::RedirectPolicy));
        assert_eq!(&*paths.lock().unwrap(), &["/robots.txt", "/redirect"]);
        let follow = DocumentRequest {
            follow_same_origin: true,
            ..request.clone()
        };
        let doc = fetcher
            .read_document(&format!("{origin}/redirect"), &follow, 128, timeout)
            .await;
        assert_eq!(doc.http.initial_status, Some(301));
        assert_eq!(doc.http.final_status, Some(200));
        assert!(doc.http.redirect_followed);
        assert_eq!(doc.evidence[0].facet, "history");
        assert!(doc.links[0].url.ends_with("/details"));
        let forbidden = fetcher
            .read_document(&format!("{origin}/denied"), &request, 128, timeout)
            .await;
        assert_eq!(forbidden.reason, Some(DocumentReason::RobotsDenied));
        let url = format!("{origin}/docs");
        assert!(
            !fetcher
                .read_document(&url, &request, 128, timeout)
                .await
                .cached
        );
        assert!(
            fetcher
                .read_document(&url, &request, 128, timeout)
                .await
                .cached
        );
        let url = format!("{origin}/busy");
        let blocked = fetcher.read_document(&url, &request, 128, timeout).await;
        assert_eq!(blocked.reason, Some(DocumentReason::RateLimited));
        assert!(blocked.content.is_none());
        assert_eq!(
            &*paths.lock().unwrap(),
            &[
                "/robots.txt",
                "/redirect",
                "/redirect",
                "/docs",
                "/docs",
                "/busy"
            ]
        );
    }

    /// The test process reads PDFs itself, so this looks at what stops an endless one: it waits
    /// its turn without the general permit, which only `pdf::blocking` returns.
    #[test]
    fn a_pdf_takes_its_own_limits_wherever_its_header_is() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in server.incoming() {
                let mut stream = stream.unwrap();
                let mut buffer = [0; 4096];
                let size = stream.read(&mut buffer).unwrap_or(0);
                let (status, body) = match buffer[..size].starts_with(b"GET /robots.txt") {
                    true => ("404 Not Found", ""),
                    false => ("200 OK", "\n\n%PDF-1.4\nbroken"),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let mut cfg = pirgano_core::PirganoConfig::default();
        cfg.fetch.max_concurrency = 1;
        let cache = crate::CacheStore::open_in_memory().unwrap();
        let mut fetcher = Fetcher::new(std::sync::Arc::new(cfg), cache).unwrap();
        fetcher.document_ssrf = crate::SsrfGuard::new(true).unwrap(); // loopback fixture only
        // The only blocking thread is busy, so the extraction cannot finish.
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        runtime.spawn_blocking(move || blocked.recv());
        runtime.block_on(async {
            let request = DocumentRequest::default();
            let url = format!("{origin}/shifted.pdf");
            let time = Duration::from_millis(1500);
            let page = fetcher.read_document(&url, &request, 128, time).await;
            assert_eq!(page.http.final_status, Some(200));
            assert_eq!(page.reason, Some(DocumentReason::Timeout));
            assert_eq!(fetcher.semaphore.available_permits(), 1);
        });
        release.send(()).unwrap();
    }
}
