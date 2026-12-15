mod cli;
mod config_cmd;
mod doctor;
mod http;
mod install;
mod lazy;
mod mcp;
mod mcp_lite;
mod places_batch;
mod profile;
#[cfg(feature = "scrape")]
use pirgano_doc as scrape;
mod setup;

use anyhow::Result;
use clap::{Parser, Subcommand};
use pirgano_core::{
    FetchRequest, GeoNear, ImageSearchRequest, MapRequest, PirganoConfig, ResearchRequest,
    SearchRequest,
};
use pirgano_fetch::{CacheStore, Fetcher};
use pirgano_providers::{ImageSearchEngine, SearchEngine};
use pirgano_retrieval::ResearchEngine;
use rmcp::ServiceExt;
use std::path::PathBuf;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "pirgano",
    version,
    about = "Federated web search, extraction and reranking for agents"
)]
struct Args {
    /// Path to config.toml (defaults to $PIRGANO_CONFIG or OS config dir)
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,
    /// Isolated modules and cache: web, pdf, fetch, scrape, auto, watch, map or a named profile TOML
    #[arg(long, global = true)]
    profile: Option<String>,

    /// Emit structured JSON logs to stderr
    #[arg(long, global = true)]
    log_json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Optional social extension. Use extract --help for available modes.
    #[cfg(feature = "social-extract")]
    #[command(disable_help_flag = true)]
    Extract {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },
    #[cfg(feature = "social-extract")]
    #[command(hide = true)]
    SocialSource,
    /// Extract structured rows and linked PDFs from a known URL without search
    #[cfg(feature = "scrape")]
    Scrape(scrape::Options),
    /// Compare a complete listing with the last successful snapshot
    #[cfg(feature = "scrape")]
    Watch(scrape::Watch),
    /// Read place requests as JSON Lines from stdin and write one response per line
    PlacesBatch,
    /// Validate local configuration and test connectivity to selected search providers
    Doctor {
        /// Skip connectivity checks
        #[arg(long)]
        offline: bool,
        #[arg(long)]
        json: bool,
    },
    /// Federated search across open, zero-key providers
    Search {
        /// One or more search queries executed in parallel
        #[arg(required = true)]
        queries: Vec<String>,
        /// Provider collection budget (milliseconds), excluding optional page reads
        #[arg(long)]
        time_budget_ms: Option<u64>,
        #[arg(long, default_value = "auto", ignore_case = true, value_parser = ["auto","general","places","tech","news","academic","travel","all"])]
        category: String,
        #[arg(long)]
        lang: Option<String>,
        #[arg(long, default_value_t = 10)]
        max_results: usize,
        #[arg(long, default_value = "any", ignore_case = true, value_parser = ["any","day","week","month","1d","1w","1m"])]
        freshness: String,
        #[arg(long)]
        allow_domain: Vec<String>,
        #[arg(long)]
        deny_domain: Vec<String>,
        /// Experimental providers people, pages and discussions require one --allow-domain. Use --profile web to enable web engines.
        /// Only query these sources (repeatable). Use social for all four sites, youtube/tiktok/instagram/reddit for one, or social_local for offline search.
        #[arg(long)]
        provider: Vec<String>,
        #[arg(long)]
        exclude_provider: Vec<String>,
        /// Optional geographic latitude for `near` geo-filtering
        #[arg(long)]
        lat: Option<f64>,
        /// Optional geographic longitude for `near` geo-filtering
        #[arg(long)]
        lon: Option<f64>,
        /// Radius in km for `near` geo-filtering (default: 10.0)
        #[arg(long, default_value_t = 10.0)]
        radius_km: f64,
        /// Town or municipality of the place (places): skips the reverse geocoding lookup
        #[arg(long)]
        locality: Option<String>,
        /// Optional venue type for places, e.g. restaurant, church, park
        #[arg(long)]
        place_type: Option<String>,
        /// Optional 1-call search+fetch: fetch top N matching pages (0..=5)
        #[arg(long, default_value_t = 0)]
        fetch_top: usize,
        /// When --fetch-top > 0, follow 1-hop internal place subpages for opening hours/visit info
        #[arg(long)]
        follow_place_links: bool,
        #[arg(long)]
        json: bool,
    },

    /// Fetch and extract clean Markdown/Text/PDF from one or more URLs
    Fetch {
        #[arg(required = true)]
        urls: Vec<String>,
        #[arg(long, default_value = "markdown")]
        format: String,
        #[arg(long)]
        max_tokens: Option<usize>,
        /// Optional focus query: chunks and reranks the page instead of truncating from top
        #[arg(long)]
        query: Option<String>,
        /// Reranking tier used with --query (fast|balanced|precision|auto)
        #[arg(long, default_value = "auto")]
        rerank: String,
        /// Optional CSS selector (e.g. "main", "article", "table")
        #[arg(long)]
        selector: Option<String>,
        #[arg(long)]
        links: bool,
        /// Follow up to 3 internal place subpages (hours, visit, access, contact) in parallel
        #[arg(long)]
        follow_place_links: bool,
        #[arg(long)]
        force_refresh: bool,
        /// Skip robots.txt check for an explicit user-supplied URL (SSRF still enforced)
        #[arg(long)]
        ignore_robots: bool,
        #[arg(long)]
        json: bool,
    },

    /// Full AI research pipeline: search + speculative fetch + rerank + token packing
    Research {
        #[arg(required = true)]
        queries: Vec<String>,
        #[arg(long, default_value = "auto", ignore_case = true, value_parser = ["auto","general","places","tech","news","academic","travel","all"])]
        category: String,
        #[arg(long)]
        lang: Option<String>,
        #[arg(long, default_value = "any", ignore_case = true, value_parser = ["any","day","week","month","1d","1w","1m"])]
        freshness: String,
        #[arg(long, default_value_t = 4000)]
        max_tokens: usize,
        #[arg(long, default_value_t = 6)]
        max_pages: usize,
        #[arg(long, default_value = "auto")]
        rerank: String,
        #[arg(long)]
        include_answer: bool,
        #[arg(long)]
        allow_domain: Vec<String>,
        #[arg(long)]
        deny_domain: Vec<String>,
        #[arg(long)]
        provider: Vec<String>,
        #[arg(long)]
        exclude_provider: Vec<String>,
        /// Optional geographic latitude for `near` geo-filtering
        #[arg(long)]
        lat: Option<f64>,
        /// Optional geographic longitude for `near` geo-filtering
        #[arg(long)]
        lon: Option<f64>,
        /// Radius in km for `near` geo-filtering (default: 10.0)
        #[arg(long, default_value_t = 10.0)]
        radius_km: f64,
        #[arg(long)]
        json: bool,
    },

    /// Discover URLs on a domain via llms.txt, sitemap.xml, and optional Common Crawl CDX
    Map {
        domain: String,
        /// Rank pages on the requested host by title and URL keywords
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        filter: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        common_crawl: bool,
        #[arg(long)]
        json: bool,
    },

    /// Search open-licensed images (Openverse, Wikimedia Commons, NASA) with typed metadata
    Images {
        query: String,
        #[arg(long, default_value_t = 10)]
        max_results: usize,
        /// Optional orientation filter (landscape|portrait|square)
        #[arg(long)]
        orientation: Option<String>,
        #[arg(long)]
        min_width: Option<u32>,
        #[arg(long)]
        min_height: Option<u32>,
        /// Only include images with licenses allowing commercial use
        #[arg(long)]
        commercial_only: bool,
        #[arg(long)]
        mime: Vec<String>,
        #[arg(long)]
        source: Vec<String>,
        #[arg(long)]
        json: bool,
    },

    /// List live provider health, specialties, and AI-agent search strategies
    Capabilities {
        #[arg(long)]
        json: bool,
    },

    /// Opt-in web engines add-on: probe the secondary engines directly
    #[cfg(feature = "web-engines")]
    Engines {
        #[command(subcommand)]
        action: EnginesAction,
    },
    /// Run Model Context Protocol (MCP) server (stdio by default, or Streamable HTTP with --http)
    Mcp {
        /// Optional bind address (e.g. 127.0.0.1:8080) to serve Streamable HTTP instead of stdio
        #[arg(long)]
        http: Option<String>,
        /// Full stdio uses queries/urls arrays and offers research, maps, images,
        /// capabilities and (with scrape) web_scrape. Default stdio uses query/url
        /// and pirgano_config. For web_auto or web_watch use --profile auto or watch instead.
        #[arg(long)]
        full: bool,
    },

    /// Store the free provider keys (OURRS, Bluesky) in the private keys dir
    Setup {
        /// OURRS API key (free at https://ourrs.eu)
        #[arg(long)]
        ourrs_key: Option<String>,
        /// Bluesky credentials as handle:app-password
        #[arg(long)]
        bluesky: Option<String>,
        /// Never prompt
        #[arg(long)]
        non_interactive: bool,
    },

    /// Connect Pirgano to an agent (Claude Code, Codex, Pi, OpenCode, Cursor, Gemini CLI...).
    /// With no agent, lists them; `skill` writes the Agent Skill; `--detected` does every
    /// agent found on PATH.
    Install {
        agent: Option<String>,
        /// Every supported agent found on PATH, except those with their own web search
        /// (Claude Code, Codex, Gemini CLI, Cursor, Amp)
        #[arg(long)]
        detected: bool,
        /// With --detected: include agents that have their own web search
        #[arg(long)]
        include_own_search: bool,
        /// Show what would be done without changing anything
        #[arg(long)]
        print: bool,
        /// `skill` only: skills directory (default ~/.agents/skills)
        #[arg(long)]
        dir: Option<PathBuf>,
    },

    /// Remove Pirgano from an agent (undoes `pirgano install <agent>`; `skill` removes the skill)
    Uninstall {
        agent: String,
        /// Show what would be done without changing anything
        #[arg(long)]
        print: bool,
    },

    /// What this install has and what can be configured: providers on/off, keys, paths.
    /// `pirgano config` alone prints the status.
    Config {
        #[command(subcommand)]
        action: Option<ConfigAction>,
        /// Status as JSON
        #[arg(long)]
        json: bool,
    },

    /// Re-rank searches recorded with PIRGANO_RECORD_DIR under the current config, offline.
    /// Prints a JSON array of {query, top: [{url, title, snippet, sources}]}.
    Replay {
        /// Record files (or directories of them)
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },

    /// Run HTTP REST + SSE + MCP Streamable HTTP + Prometheus /metrics server
    Serve {
        /// Bind address (overrides config.server.bind)
        #[arg(long)]
        bind: Option<String>,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Effective settings as TOML (keys are never printed)
    Show,
    /// Every setting with its default value
    Defaults,
    /// Annotated reference config (copy it to the config file and edit)
    Example,
    /// Where the config file, keys and cache live
    Path,
    /// Turn a provider on in the config file, e.g. `pirgano config enable web-engines`
    Enable { provider: String },
    /// Turn a provider off in the config file, e.g. `pirgano config disable bluesky`
    Disable { provider: String },
}

#[cfg(feature = "web-engines")]
#[derive(Subcommand)]
enum EnginesAction {
    /// Query one engine (or `all`) directly; works even when the add-on is disabled in config
    Test {
        /// duckduckgo | bing | mwmbl | seznam | rightdao | all | rotate (6 pooled searches)
        engine: String,
        query: String,
        /// Language for Accept-Language and region (default: detected from the query)
        #[arg(long)]
        lang: Option<String>,
        /// `rotate` only: category whose engine pool is used, with its fanout (default general)
        #[arg(long, default_value = "general")]
        category: String,
        #[arg(long)]
        json: bool,
    },
}

fn init_tracing(json: bool, stderr_only: bool) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if stderr_only {
        if json {
            builder.with_writer(std::io::stderr).json().init();
        } else {
            builder.with_writer(std::io::stderr).init();
        }
    } else if json {
        builder.json().init();
    } else {
        builder.init();
    }
}

fn open_cache(cfg: &PirganoConfig) -> Result<CacheStore> {
    let cache_dir = cfg.resolved_cache_dir();
    Ok(CacheStore::open(&cache_dir).or_else(|err| {
        tracing::warn!(%err, "Using in-memory cache. Social cooldowns cannot persist across restarts.");
        CacheStore::open_in_memory()
    })?)
}

fn build_engine(cfg: Arc<PirganoConfig>) -> Result<ResearchEngine> {
    let cache = open_cache(&cfg)?;
    let fetcher = Fetcher::new(cfg.clone(), cache.clone())?;
    let search = SearchEngine::new(cfg.clone(), cache.clone())?;
    let images = ImageSearchEngine::new(cfg.clone(), cache)?;
    Ok(ResearchEngine::new(cfg, search, images, fetcher))
}

fn main() -> Result<()> {
    // Parse first, so `--help` and `--version` exit without starting a runtime.
    let args = Args::parse();
    // Searches wait on the network, not the CPU: a few workers are enough, and spawning one per
    // core costs a few milliseconds at every start (an MCP handshake is ~10 ms in all).
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 4);
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()?
        .block_on(run(args))
}

async fn run(args: Args) -> Result<()> {
    let is_stdio_mcp = matches!(&args.command, Command::Mcp { http: None, .. });
    init_tracing(args.log_json, is_stdio_mcp || true);

    let profile = args
        .profile
        .as_deref()
        .map(|name| profile::Profile::load(name, args.config.as_deref()))
        .transpose()?;
    if let Some(p) = &profile {
        p.check(&args.command)?;
    }
    #[cfg(feature = "social-extract")]
    if let Command::Extract { args: extra } = &args.command {
        let exe = std::env::current_exe()?;
        let script = std::env::var_os("PIRGANO_SOCIAL_EXTENSION")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                exe.with_file_name("extensions")
                    .join("social/pirgano_social.py")
            });
        anyhow::ensure!(
            script.is_absolute() && script.is_file(),
            "Install extensions/social beside the binary or set PIRGANO_SOCIAL_EXTENSION to the absolute path of pirgano_social.py"
        );
        let mut cmd = std::process::Command::new("python3");
        cmd.args(["-I", "-B"])
            .arg(script)
            .args(extra)
            .env("PIRGANO_BIN", exe);
        if let Some(path) = &args.config {
            cmd.env("PIRGANO_CONFIG", path);
        }
        let status = cmd.status()?;
        anyhow::ensure!(status.success(), "Social extension failed ({status})");
        return Ok(());
    }
    if let Command::Uninstall { agent, print } = &args.command {
        return install::uninstall(agent, *print);
    }
    if let Command::Install {
        agent,
        detected,
        include_own_search,
        print,
        dir,
    } = &args.command
    {
        return match (agent.as_deref(), detected) {
            (_, true) => install::install_detected(*print, *include_own_search),
            (Some("skill"), _) if *print => {
                println!("{}", install::SKILL);
                Ok(())
            }
            (Some("skill"), _) => install::install_skill(dir.as_deref()),
            (Some(a), _) => install::install(a, *print),
            (None, false) => {
                install::list();
                Ok(())
            }
        };
    }
    if let Command::Setup {
        ourrs_key,
        bluesky,
        non_interactive,
    } = args.command
    {
        return setup::run(setup::SetupArgs {
            ourrs_key,
            bluesky,
            non_interactive,
        });
    }
    if let Command::Config {
        action: Some(ConfigAction::Enable { provider } | ConfigAction::Disable { provider }),
        ..
    } = &args.command
    {
        let on = matches!(
            &args.command,
            Command::Config {
                action: Some(ConfigAction::Enable { .. }),
                ..
            }
        );
        let path = config_cmd::set_enabled(args.config.as_deref(), provider, on)?;
        println!(
            "{provider}: {} in {}",
            if on { "on" } else { "off" },
            path.display()
        );
        return Ok(());
    }
    let cfg = if let Some(p) = profile.as_ref() {
        p.cfg.clone()
    } else {
        Arc::new(PirganoConfig::load(args.config.as_deref())?)
    };
    #[cfg(feature = "social-extract")]
    if matches!(&args.command, Command::SocialSource) {
        use std::io::Read;
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            url: String,
            track: Option<String>,
        }
        let input: Input = serde_json::from_reader(std::io::stdin().take(32768))?;
        let cache = CacheStore::open(&cfg.resolved_cache_dir())?;
        let (url, body) = pirgano_providers::extract_source(
            &input.url,
            input.track.as_deref(),
            &cfg.general.user_agent,
            cache,
        )
        .await?;
        serde_json::to_writer(
            std::io::stdout(),
            &serde_json::json!({"url":url,"body":body}),
        )?;
        return Ok(());
    }
    if let Some(p) = profile.as_ref() {
        match &args.command {
            Command::Config { .. } => return p.show(),
            Command::Mcp { http, .. } => return p.serve(http.clone()).await,
            Command::Serve { bind } => {
                return p
                    .serve(Some(
                        bind.clone().unwrap_or_else(|| cfg.server.bind.clone()),
                    ))
                    .await;
            }
            _ => {}
        }
    }

    #[cfg(feature = "scrape")]
    if let Command::Watch(opts) = args.command {
        return scrape::watch(cfg, opts).await;
    }
    #[cfg(feature = "scrape")]
    if let Command::Scrape(opts) = args.command {
        return scrape::run(cfg, opts).await;
    }
    if let Command::Fetch {
        urls,
        format,
        max_tokens,
        query,
        rerank,
        selector,
        links,
        follow_place_links,
        force_refresh,
        ignore_robots,
        json,
    } = args.command
    {
        let req = FetchRequest {
            urls,
            format: cli::parse_format(&format),
            max_tokens,
            query,
            rerank: cli::parse_rerank(&rerank),
            selector,
            extract_links: links,
            extract_images: true,
            follow_place_links,
            follow_links: 0,
            follow_external_links: false,
            js_fallback: true,
            force_refresh,
            ignore_robots,
            extract_schema: Vec::new(),
        };
        let resp = if req.query.as_deref().is_none_or(|q| q.trim().is_empty()) {
            Fetcher::new(cfg.clone(), open_cache(&cfg)?)?
                .fetch_many(&req)
                .await
        } else {
            build_engine(cfg)?.fetch(&req).await
        };
        cli::print_fetch_cli(resp, json);
        return Ok(());
    }
    if let Command::Map {
        query,
        domain,
        filter,
        limit,
        common_crawl,
        json,
    } = args.command
    {
        let req = MapRequest {
            query,
            domain,
            filter,
            limit,
            include_common_crawl: common_crawl,
        };
        let fetcher = Fetcher::new(cfg.clone(), open_cache(&cfg)?)?;
        cli::run_map_cli(&fetcher, req, json).await;
        return Ok(());
    }
    if let Command::Search {
        time_budget_ms,
        queries,
        category,
        lang,
        max_results,
        freshness,
        allow_domain,
        deny_domain,
        provider,
        exclude_provider,
        lat,
        lon,
        radius_km,
        locality,
        place_type,
        fetch_top,
        follow_place_links,
        json,
    } = args.command
    {
        anyhow::ensure!(
            queries.iter().all(|q| !q.trim().is_empty()),
            "queries must not be blank"
        );
        anyhow::ensure!(
            lat.is_some() == lon.is_some(),
            "provide both --lat and --lon"
        );
        anyhow::ensure!(
            lat.is_none_or(|v| (-90.0..=90.0).contains(&v))
                && lon.is_none_or(|v| (-180.0..=180.0).contains(&v)),
            "invalid coordinates"
        );
        let near = match (lat, lon) {
            (Some(la), Some(lo)) => Some(GeoNear {
                lat: la,
                lon: lo,
                radius_km,
            }),
            _ => None,
        };
        let req = SearchRequest {
            time_budget_ms,
            queries,
            category: cli::parse_category(&category),
            lang,
            max_results,
            freshness: cli::parse_freshness(&freshness),
            allow_domains: allow_domain,
            deny_domains: deny_domain,
            providers: provider,
            exclude_providers: exclude_provider,
            near,
            locality,
            place_type,
            batch: false,
            fetch_top,
            follow_place_links,
            follow_links: 0,
            max_per_domain: None,
            min_entity_match: None,
            require_dated: false,
            output_format: pirgano_core::OutputFormat::Json,
            verbosity: pirgano_core::OutputVerbosity::Standard,
        };
        let resp = if let Some(p) = profile {
            p.search(CacheStore::open(&cfg.resolved_cache_dir())?)?
                .search(&req)
                .await
        } else {
            build_engine(cfg)?.search_with_fetch(&req).await
        };
        cli::print_search_cli(resp, json);
        return Ok(());
    }
    // Stdio MCP answers the handshake before the engine is built (see `lazy`).
    if let Command::Mcp { http: None, full } = args.command {
        let engine = lazy::LazyEngine::spawn(cfg.clone());
        if full {
            let service = mcp::PirganoMcp::new(engine)
                .serve(rmcp::transport::stdio())
                .await?;
            service.waiting().await?;
        } else {
            let service = mcp_lite::PirganoMcpLite::new(engine, cfg.clone(), args.config.clone())
                .serve(rmcp::transport::stdio())
                .await?;
            service.waiting().await?;
        }
        return Ok(());
    }
    let engine = build_engine(cfg.clone())?;

    match args.command {
        #[cfg(feature = "social-extract")]
        Command::Extract { .. } | Command::SocialSource => unreachable!(),
        #[cfg(feature = "scrape")]
        Command::Scrape(_) | Command::Watch(_) => unreachable!(),
        Command::PlacesBatch => places_batch::run(&engine).await?,
        Command::Doctor { offline, json } => {
            doctor::run(&engine, &cfg, args.config.as_deref(), offline, json).await?
        }
        Command::Search { .. } => unreachable!(),
        Command::Fetch { .. } => unreachable!(),
        Command::Research {
            queries,
            category,
            lang,
            freshness,
            max_tokens,
            max_pages,
            rerank,
            include_answer,
            allow_domain,
            deny_domain,
            provider,
            exclude_provider,
            lat,
            lon,
            radius_km,
            json,
        } => {
            let near = match (lat, lon) {
                (Some(la), Some(lo)) => Some(GeoNear {
                    lat: la,
                    lon: lo,
                    radius_km,
                }),
                _ => None,
            };
            let req = ResearchRequest {
                queries,
                category: cli::parse_category(&category),
                lang,
                freshness: cli::parse_freshness(&freshness),
                max_tokens,
                max_pages,
                rerank: cli::parse_rerank(&rerank),
                include_answer,
                allow_domains: allow_domain,
                deny_domains: deny_domain,
                providers: provider,
                exclude_providers: exclude_provider,
                near,
                follow_links: 0,
                max_per_domain: None,
                min_entity_match: None,
                require_dated: false,
                output_format: pirgano_core::OutputFormat::Json,
                verbosity: pirgano_core::OutputVerbosity::Standard,
            };
            cli::run_research_cli(&engine, req, json).await;
        }
        Command::Map { .. } => unreachable!(),
        Command::Images {
            query,
            max_results,
            orientation,
            min_width,
            min_height,
            commercial_only,
            mime,
            source,
            json,
        } => {
            let req = ImageSearchRequest {
                query,
                max_results,
                orientation: orientation.as_deref().and_then(cli::parse_orientation),
                min_width,
                min_height,
                commercial_only,
                mime_types: mime,
                sources: source,
            };
            cli::run_images_cli(&engine, req, json).await;
        }
        Command::Capabilities { json } => {
            cli::run_capabilities_cli(&engine, json);
        }
        #[cfg(feature = "web-engines")]
        Command::Engines {
            action:
                EnginesAction::Test {
                    engine,
                    query,
                    lang,
                    category,
                    json,
                },
        } => {
            cli::run_engines_test(
                &cfg.providers.web_engines,
                &engine,
                &query,
                lang.as_deref(),
                cli::parse_category(&category),
                json,
            )
            .await?;
        }
        Command::Mcp {
            http: Some(bind), ..
        } => {
            http::serve_http(engine, &bind, cfg.server.enable_metrics).await?;
        }
        Command::Mcp { http: None, .. } => unreachable!("stdio MCP is served above"),
        Command::Setup { .. } | Command::Install { .. } | Command::Uninstall { .. } => {
            unreachable!("handled before loading the engine")
        }
        Command::Config { action, json } => match action {
            None => {
                let registered: Vec<String> = engine
                    .search_engine()
                    .capabilities()
                    .providers
                    .into_iter()
                    .map(|p| p.name)
                    .collect();
                let status = config_cmd::status(&cfg, args.config.as_deref(), &registered);
                if json {
                    println!("{}", serde_json::to_string_pretty(&status)?);
                } else {
                    config_cmd::print_status(&status);
                }
            }
            Some(ConfigAction::Show) => print!("{}", config_cmd::show(&cfg)),
            Some(ConfigAction::Defaults) => print!("{}", config_cmd::defaults()),
            Some(ConfigAction::Example) => print!("{}", config_cmd::EXAMPLE),
            Some(ConfigAction::Path) => {
                let p = pirgano_core::inventory::ConfigPaths::resolve(&cfg, args.config.as_deref());
                println!("{}", serde_json::to_string_pretty(&p)?);
            }
            Some(ConfigAction::Enable { .. } | ConfigAction::Disable { .. }) => {
                unreachable!("handled before loading the engine")
            }
        },
        Command::Replay { paths } => {
            let mut files = Vec::new();
            for p in paths {
                if p.is_dir() {
                    let mut entries: Vec<PathBuf> = std::fs::read_dir(&p)?
                        .filter_map(|e| e.ok().map(|e| e.path()))
                        .filter(|f| f.extension().is_some_and(|x| x == "json"))
                        .collect();
                    entries.sort();
                    files.extend(entries);
                } else {
                    files.push(p);
                }
            }
            let mut rows = Vec::with_capacity(files.len());
            for f in files {
                let rec = pirgano_providers::replay::FusionRecord::load(&f)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", f.display()))?;
                let hits = rec.rank(&cfg.search.fusion_for(rec.category));
                let top: Vec<serde_json::Value> = hits
                    .iter()
                    .map(|h| {
                        serde_json::json!({
                            "url": h.url,
                            "title": h.title,
                            "snippet": h.snippet.chars().take(300).collect::<String>(),
                            "sources": h.sources,
                            "score": h.score,
                            "entity_match": h.entity_match,
                            "place": h.place,
                        })
                    })
                    .collect();
                rows.push(serde_json::json!({
                    "query": rec.queries.first().cloned().unwrap_or_default(),
                    "file": f.display().to_string(),
                    "top": top,
                }));
            }
            println!("{}", serde_json::to_string_pretty(&rows)?);
        }
        Command::Serve { bind } => {
            let addr = bind.unwrap_or_else(|| cfg.server.bind.clone());
            http::serve_http(engine, &addr, cfg.server.enable_metrics).await?;
        }
    }

    Ok(())
}
