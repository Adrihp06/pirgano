//! Light MCP server (the default for `krill mcp`): three tools with short descriptions, small
//! input schemas and compact answers, so an agent pays a few hundred tokens to have Krill
//! connected instead of several thousand. `krill mcp --full` serves every tool with every option.

use crate::config_cmd;
use krill_core::{FetchRequest, KrillConfig, SearchRequest};
use crate::lazy::LazyEngine;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone)]
pub struct KrillMcpLite {
    engine: LazyEngine,
    cfg: Arc<KrillConfig>,
    config_path: Option<PathBuf>,
    tool_router: ToolRouter<Self>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// What to search for.
    pub query: String,
    /// general (default), places, news, tech, academic or travel.
    #[serde(default)]
    pub category: Option<String>,
    /// Number of results (default 8, max 20).
    #[serde(default)]
    pub max_results: Option<usize>,
    /// For places: latitude and longitude of the place, to match the right one.
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct SearchOut {
    pub results: Vec<Hit>,
}

#[derive(Debug, Serialize)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    /// Place facts when known (website, opening hours, phone, address).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<PlaceFacts>,
}

#[derive(Debug, Serialize)]
pub struct PlaceFacts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opening_hours: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FetchArgs {
    /// Page to read.
    pub url: String,
    /// Optional: keep the parts of a long page most relevant to this.
    #[serde(default)]
    pub query: Option<String>,
    /// Token budget for the text (default 4000).
    #[serde(default)]
    pub max_tokens: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct FetchOut {
    pub url: String,
    pub title: Option<String>,
    /// Clean Markdown of the page, or the error when it could not be read.
    pub content: String,
}

/// Plain JSON text: no output schema in the tool list, which keeps the context cost down.
fn to_text<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
}

fn snippet(s: &str) -> String {
    let s = s.trim();
    match s.char_indices().nth(300) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

#[tool_router]
impl KrillMcpLite {
    pub fn new(
        engine: LazyEngine,
        cfg: Arc<KrillConfig>,
        config_path: Option<PathBuf>,
    ) -> Self {
        Self {
            engine,
            cfg,
            config_path,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        name = "web_search",
        description = "Search the web (open index, Wikipedia, Wikidata, OpenStreetMap, news, Q&A, papers). For a specific place use category \"places\" and its lat/lon."
    )]
    async fn web_search(&self, Parameters(a): Parameters<SearchArgs>) -> String {
        let mut req = serde_json::json!({
            "queries": [a.query],
            "category": a.category.unwrap_or_else(|| "general".into()),
            "max_results": a.max_results.unwrap_or(8).clamp(1, 20),
        });
        if let (Some(lat), Some(lon)) = (a.lat, a.lon) {
            req["near"] = serde_json::json!({"lat": lat, "lon": lon, "radius_km": 5.0});
        }
        let engine = match self.engine.get().await {
            Ok(e) => e,
            Err(e) => return to_text(&serde_json::json!({ "error": e })),
        };
        let results = match serde_json::from_value::<SearchRequest>(req) {
            Ok(req) => engine
                .search_engine()
                .search(&req)
                .await
                .results
                .into_iter()
                .map(|h| Hit {
                    title: h.title,
                    url: h.url,
                    snippet: snippet(&h.snippet),
                    place: h.place.and_then(|p| {
                        let f = PlaceFacts {
                            website: p.website,
                            opening_hours: p.opening_hours,
                            phone: p.phone,
                            address: p.address,
                        };
                        (f.website.is_some()
                            || f.opening_hours.is_some()
                            || f.phone.is_some()
                            || f.address.is_some())
                        .then_some(f)
                    }),
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        to_text(&SearchOut { results })
    }

    #[tool(
        name = "web_fetch",
        description = "Read a web page (HTML, PDF, Wikipedia...) as clean Markdown."
    )]
    async fn web_fetch(&self, Parameters(a): Parameters<FetchArgs>) -> String {
        let mut req = serde_json::json!({
            "urls": [a.url.clone()],
            "max_tokens": a.max_tokens.unwrap_or(4_000).clamp(200, 20_000),
        });
        if let Some(q) = a.query {
            req["query"] = serde_json::json!(q);
        }
        let engine = match self.engine.get().await {
            Ok(e) => e,
            Err(e) => return to_text(&serde_json::json!({ "error": e })),
        };
        let out = match serde_json::from_value::<FetchRequest>(req) {
            Ok(req) => engine.fetch(&req).await.pages.into_iter().next(),
            Err(_) => None,
        };
        to_text(&match out {
            Some(p) if !p.content.trim().is_empty() => FetchOut {
                url: p.final_url,
                title: p.title,
                content: p.content,
            },
            Some(p) => FetchOut {
                url: p.final_url,
                title: p.title,
                content: format!(
                    "could not read the page ({:?}, HTTP {:?})",
                    p.status, p.http_status
                ),
            },
            None => FetchOut {
                url: a.url,
                title: None,
                content: "could not read the page".into(),
            },
        })
    }

    #[tool(
        name = "krill_config",
        description = "What this Krill install can search: providers on and off, missing keys and how to enable them."
    )]
    async fn krill_config(&self) -> String {
        let registered: Vec<String> = match self.engine.get().await {
            Ok(e) => e
                .search_engine()
                .capabilities()
                .providers
                .into_iter()
                .map(|p| p.name)
                .collect(),
            Err(e) => return to_text(&serde_json::json!({ "error": e })),
        };
        to_text(&config_cmd::status(
            &self.cfg,
            self.config_path.as_deref(),
            &registered,
        ))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for KrillMcpLite {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.server_info = Implementation::new("krill", env!("CARGO_PKG_VERSION"));
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.instructions = Some(
            "Krill: local web search and page reading. Use web_search, then web_fetch on the results worth reading. For places pass category \"places\" with lat/lon and write the name in the local language.".into(),
        );
        info
    }
}
