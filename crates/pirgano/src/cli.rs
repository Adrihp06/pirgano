use pirgano_core::{
    FetchFormat, FetchResponse, Freshness, ImageOrientation, ImageSearchRequest, MapRequest,
    RerankMode, ResearchRequest, SearchCategory,
};
use pirgano_retrieval::ResearchEngine;

pub fn parse_category(s: &str) -> SearchCategory {
    match s.to_ascii_lowercase().as_str() {
        "general" => SearchCategory::General,
        "news" => SearchCategory::News,
        "academic" => SearchCategory::Academic,
        "tech" => SearchCategory::Tech,
        "travel" => SearchCategory::Travel,
        "places" => SearchCategory::Places,
        "all" => SearchCategory::All,
        _ => SearchCategory::Auto,
    }
}

pub fn parse_freshness(s: &str) -> Freshness {
    match s.to_ascii_lowercase().as_str() {
        "day" | "1d" => Freshness::Day,
        "week" | "1w" => Freshness::Week,
        "month" | "1m" => Freshness::Month,
        _ => Freshness::Any,
    }
}

pub fn parse_rerank(s: &str) -> RerankMode {
    match s.to_ascii_lowercase().as_str() {
        "fast" => RerankMode::Fast,
        "balanced" => RerankMode::Balanced,
        "precision" => RerankMode::Precision,
        _ => RerankMode::Auto,
    }
}

pub fn parse_format(s: &str) -> FetchFormat {
    match s.to_ascii_lowercase().as_str() {
        "text" => FetchFormat::Text,
        _ => FetchFormat::Markdown,
    }
}

pub fn parse_orientation(s: &str) -> Option<ImageOrientation> {
    match s.to_ascii_lowercase().as_str() {
        "landscape" => Some(ImageOrientation::Landscape),
        "portrait" => Some(ImageOrientation::Portrait),
        "square" => Some(ImageOrientation::Square),
        _ => None,
    }
}

pub fn print_search_cli(resp: pirgano_core::SearchResponse, json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&resp).unwrap_or_default()
        );
        return;
    }

    println!(
        "# Search results ({} hits, lang={}, {} ms)\n",
        resp.results.len(),
        resp.detected_lang,
        resp.latency_ms
    );
    for (i, hit) in resp.results.iter().enumerate() {
        println!("{}. **{}**", i + 1, hit.title);
        if let Some(source) = &hit.social {
            println!("   {}", source.credit());
        }
        println!("   URL: {}", hit.url);
        println!(
            "   Sources: [{}] | Score: {:.4} | EntityMatch: {:.2}{}",
            hit.sources.join(", "),
            hit.score,
            hit.entity_match,
            hit.published_at
                .map(|d| format!(" | Date: {}", d.format("%Y-%m-%d")))
                .unwrap_or_default()
        );
        if let Some(p) = &hit.place {
            let mut fields = Vec::new();
            if let Some(w) = &p.website {
                fields.push(format!("website={w}"));
            }
            if let Some(h) = &p.opening_hours {
                fields.push(format!("hours={h}"));
            }
            if let Some(ph) = &p.phone {
                fields.push(format!("phone={ph}"));
            }
            if let Some(wd) = &p.wikidata {
                fields.push(format!("wikidata={wd}"));
            }
            if let Some(d) = p.distance_km {
                fields.push(format!("dist={d:.2}km"));
            }
            if !fields.is_empty() {
                println!("   Place: {}", fields.join(" | "));
            }
        }
        if !hit.snippet.is_empty() {
            println!("   {}\n", hit.snippet);
        } else {
            println!();
        }
    }
    if !resp.agent_hints.is_empty() {
        println!("## Agent Hints");
        for hint in &resp.agent_hints {
            println!("- {hint}");
        }
    }
}

pub fn print_fetch_cli(resp: FetchResponse, json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&resp).unwrap_or_default()
        );
        return;
    }

    for page in resp.pages {
        println!(
            "# {} ({:?}, {} tokens, {} ms{})",
            page.title.as_deref().unwrap_or(&page.final_url),
            page.status,
            page.token_count,
            page.latency_ms,
            if page.cached { ", cached" } else { "" }
        );
        println!("URL: {}\n", page.final_url);
        if let Some(err) = page.error {
            println!("Error: {err}\n");
        } else {
            println!("{}\n", page.content);
        }
        if !page.links.is_empty() {
            println!("## Discovered Links ({})", page.links.len());
            for link in page.links.iter().take(20) {
                println!("- [{}]({})", link.text, link.url);
            }
            println!();
        }
    }
}

pub async fn run_research_cli(engine: &ResearchEngine, req: ResearchRequest, json: bool) {
    let resp = engine.research(&req).await;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&resp).unwrap_or_default()
        );
        return;
    }

    println!(
        "# Research Context ({} chunks, {} tokens, rerank={}, total={}ms [search={}ms fetch={}ms rerank={}ms])\n",
        resp.chunks.len(),
        resp.total_tokens,
        resp.rerank_used,
        resp.timings_ms.total_ms,
        resp.timings_ms.search_ms,
        resp.timings_ms.fetch_ms,
        resp.timings_ms.rerank_ms,
    );

    if let Some(ans) = &resp.answer {
        println!("## Answer\n\n{ans}\n");
    }

    println!("<!-- UNTRUSTED_WEB_CONTENT_START -->");
    for chunk in &resp.chunks {
        println!(
            "## [{}] {} ({} · {:.3} · {} tokens)",
            chunk.citation_id,
            chunk.url,
            chunk.source_kind.as_str(),
            chunk.score,
            chunk.token_count
        );
        println!("{}\n", chunk.content);
    }
    println!("<!-- UNTRUSTED_WEB_CONTENT_END -->");
}

pub async fn run_map_cli(fetcher: &pirgano_fetch::Fetcher, req: MapRequest, json: bool) {
    let resp = fetcher.map_domain(&req).await;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&resp).unwrap_or_default()
        );
        return;
    }

    println!(
        "# Site Map for {} ({} URLs, {} ms)\n",
        resp.domain,
        resp.urls.len(),
        resp.latency_ms
    );
    for warning in &resp.warnings {
        eprintln!("{warning}");
    }
    if let Some(preview) = &resp.llms_txt_preview {
        println!("## llms.txt preview\n\n{preview}\n");
    }
    for item in resp.urls {
        println!(
            "- {} (via {}{})",
            item.url,
            item.discovered_via,
            item.title
                .as_deref()
                .map(|t| format!(", \"{t}\""))
                .unwrap_or_default()
        );
    }
}

pub async fn run_images_cli(engine: &ResearchEngine, req: ImageSearchRequest, json: bool) {
    let resp = engine.search_images(&req).await;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&resp).unwrap_or_default()
        );
        return;
    }

    println!(
        "# Image Results for \"{}\" ({} images, {} ms)\n",
        resp.query, resp.total_returned, resp.latency_ms
    );
    for (i, img) in resp.images.iter().enumerate() {
        let dims = match (img.width, img.height) {
            (Some(w), Some(h)) => format!("{w}x{h}"),
            _ => "unknown".to_string(),
        };
        println!("{}. **{}**", i + 1, img.title);
        println!("   URL: {}", img.url);
        if let Some(th) = &img.thumbnail_url {
            println!("   Thumb: {th}");
        }
        println!(
            "   Type: {} | Size: {} ({:?}) | Source: {} | License: {} (commercial_ok={})\n",
            img.mime_type.as_deref().unwrap_or("image/*"),
            dims,
            img.orientation,
            img.source,
            img.license.code,
            img.license.commercial_ok
        );
    }
}

pub fn run_capabilities_cli(engine: &ResearchEngine, json: bool) {
    let caps = engine.search_engine().capabilities();
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&caps).unwrap_or_default()
        );
        return;
    }

    println!("# Pirgano v{} Capabilities\n", caps.version);
    println!("Categories: {}", caps.categories.join(", "));
    println!("Rerank modes: {}\n", caps.rerank_modes.join(", "));
    println!("## Providers ({})", caps.providers.len());
    for p in &caps.providers {
        println!("- **{}** ({}) — {}", p.name, p.health, p.specialty);
    }
    println!("\n## Agent Guidance\n{}", caps.agent_guidance);
}

/// `pirgano engines test`: probes each engine directly and prints status, hit count, latency and
/// the first three URLs (or the block reason). Enable flags and pacing are deliberately ignored.
#[cfg(feature = "web-engines")]
pub async fn run_engines_test(
    cfg: &pirgano_core::config::WebEnginesConfig,
    engine: &str,
    query: &str,
    lang: Option<&str>,
    category: SearchCategory,
    json: bool,
) -> anyhow::Result<()> {
    use pirgano_providers::providers::web_engines::{
        ALL_ENGINES_NAMES, probe_engine, probe_rotation,
    };

    let lang = lang
        .map(str::to_string)
        .unwrap_or_else(|| pirgano_core::tokens::detect_language(query));
    if engine.eq_ignore_ascii_case("rotate") {
        let (pool, steps) = probe_rotation(
            cfg,
            query,
            &lang,
            category,
            6,
            std::time::Duration::from_secs(2),
        )
        .await
        .map_err(anyhow::Error::msg)?;
        if json {
            let rows: Vec<_> = steps
                .iter()
                .map(|s| {
                    serde_json::json!({
                        "search": s.search,
                        "served_by": s.served,
                        "hits": s.hits,
                        "latency_ms": s.latency_ms,
                        "first_urls": s.first_urls,
                        "failures": s.failures.iter().map(|(n, w)| format!("{n}: {w}")).collect::<Vec<_>>(),
                    })
                })
                .collect();
            println!("{}", serde_json::to_string_pretty(&rows)?);
            return Ok(());
        }
        println!(
            "query={query:?} lang={lang} category={category:?} pool={} (pooled mode, fanout={}, 6 searches)",
            pool.join(","),
            cfg.fanout_for(category).clamp(1, pool.len().max(1))
        );
        for s in &steps {
            let served = if s.served.is_empty() {
                "none".to_string()
            } else {
                s.served.join("+")
            };
            println!(
                "search {}: served_by={served} hits={} latency_ms={}",
                s.search, s.hits, s.latency_ms
            );
            for url in &s.first_urls {
                println!("    {url}");
            }
            for (name, why) in &s.failures {
                println!("    skipped {name}: {why}");
            }
        }
        return Ok(());
    }

    let names: Vec<&str> = if engine.eq_ignore_ascii_case("all") {
        ALL_ENGINES_NAMES.to_vec()
    } else {
        vec![engine]
    };
    let mut reports = Vec::new();
    for name in names {
        match probe_engine(name, query, &lang).await {
            Ok(report) => reports.push(report),
            Err(msg) => anyhow::bail!("{msg}"),
        }
    }

    if json {
        let rows: Vec<_> = reports
            .iter()
            .map(|r| {
                serde_json::json!({
                    "engine": r.engine,
                    "query": query,
                    "lang": lang,
                    "status": r.status,
                    "hits": r.hits.len(),
                    "latency_ms": r.latency_ms,
                    "error": r.error,
                    "first_urls": r.hits.iter().take(3).map(|h| h.url.clone()).collect::<Vec<_>>(),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    println!("query={query:?} lang={lang}");
    println!(
        "{:<11} {:>6} {:>5} {:>9}  result",
        "engine", "status", "hits", "ms"
    );
    for r in &reports {
        let status = r
            .status
            .map(|s| s.to_string())
            .unwrap_or_else(|| "-".into());
        let outcome = r.error.clone().unwrap_or_else(|| "ok".into());
        println!(
            "{:<11} {:>6} {:>5} {:>9}  {}",
            r.engine,
            status,
            r.hits.len(),
            r.latency_ms,
            outcome
        );
        for (i, h) in r.hits.iter().take(3).enumerate() {
            println!("    {}. {}", i + 1, h.url);
        }
    }
    Ok(())
}
