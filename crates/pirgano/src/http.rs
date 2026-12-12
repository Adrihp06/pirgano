use crate::mcp::PirganoMcp;
use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::stream::Stream;
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use pirgano_core::{
    CapabilitiesResponse, FetchRequest, FetchResponse, ImageSearchRequest, ImageSearchResponse,
    MapRequest, MapResponse, ResearchRequest, ResearchResponse, SearchRequest, SearchResponse,
};
use pirgano_retrieval::ResearchEngine;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::tower::{
    StreamableHttpServerConfig, StreamableHttpService,
};
use std::convert::Infallible;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_stream::wrappers::ReceiverStream;
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use tracing::info;

#[derive(Clone)]
struct AppState {
    engine: ResearchEngine,
    metrics: Option<PrometheusHandle>,
}

pub fn build_router(engine: ResearchEngine, enable_metrics: bool) -> Router {
    let metrics = if enable_metrics {
        PrometheusBuilder::new().install_recorder().ok()
    } else {
        None
    };

    let mcp_engine = crate::lazy::LazyEngine::ready(engine.config(), engine.clone());
    let mcp_service = StreamableHttpService::new(
        move || Ok(PirganoMcp::new(mcp_engine.clone())),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    );

    let state = AppState { engine, metrics };

    let router = Router::new();
    #[cfg(feature = "scrape")]
    let router = router.route("/v1/scrape", post(api_scrape));
    router
        .route("/health", get(health))
        .route("/v1/capabilities", get(api_capabilities))
        .route("/metrics", get(prometheus_metrics))
        .route("/v1/search", post(api_search))
        .route("/v1/fetch", post(api_fetch))
        .route("/v1/research", post(api_research))
        .route("/v1/research/stream", post(api_research_stream))
        .route("/v1/map", post(api_map))
        .route("/v1/images", post(api_images))
        .nest_service("/mcp", mcp_service)
        .layer(CompressionLayer::new())
        .layer(CorsLayer::permissive())
        .with_state(state)
}

pub async fn serve_http(
    engine: ResearchEngine,
    bind: &str,
    enable_metrics: bool,
) -> anyhow::Result<()> {
    let app = build_router(engine, enable_metrics);
    let listener = TcpListener::bind(bind).await?;
    info!("pirgano HTTP + MCP Streamable HTTP server listening on http://{bind}");
    info!(
        "endpoints: /v1/capabilities, /v1/search, /v1/fetch, /v1/research, /v1/research/stream (SSE), /v1/map, /v1/images, /mcp, /metrics, /health"
    );
    axum::serve(listener, app).await?;
    Ok(())
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "ok",
        "service": "pirgano",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn prometheus_metrics(State(st): State<AppState>) -> String {
    st.metrics
        .as_ref()
        .map(|h| h.render())
        .unwrap_or_else(|| "# metrics disabled\n".to_string())
}

async fn api_search(
    State(st): State<AppState>,
    Json(req): Json<SearchRequest>,
) -> Json<SearchResponse> {
    Json(st.engine.search_with_fetch(&req).await)
}

async fn api_fetch(
    State(st): State<AppState>,
    Json(req): Json<FetchRequest>,
) -> Json<FetchResponse> {
    Json(st.engine.fetch(&req).await)
}

async fn api_research(
    State(st): State<AppState>,
    Json(req): Json<ResearchRequest>,
) -> Json<ResearchResponse> {
    Json(st.engine.research(&req).await)
}

async fn api_map(State(st): State<AppState>, Json(req): Json<MapRequest>) -> Json<MapResponse> {
    Json(st.engine.fetcher().map_domain(&req).await)
}

async fn api_images(
    State(st): State<AppState>,
    Json(req): Json<ImageSearchRequest>,
) -> Json<ImageSearchResponse> {
    Json(st.engine.search_images(&req).await)
}

async fn api_capabilities(State(st): State<AppState>) -> Json<CapabilitiesResponse> {
    Json(st.engine.search_engine().capabilities())
}

/// Progressive Server-Sent Events (SSE) endpoint: streams provider batches as they arrive,
/// followed by the final reranked `research` payload.
async fn api_research_stream(
    State(st): State<AppState>,
    Json(req): Json<ResearchRequest>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(32);
    let engine = st.engine.clone();

    tokio::spawn(async move {
        let search_req = SearchRequest {
            time_budget_ms: None,
            queries: req.queries.clone(),
            category: req.category,
            lang: req.lang.clone(),
            max_results: req.max_pages * 2,
            freshness: req.freshness,
            allow_domains: req.allow_domains.clone(),
            deny_domains: req.deny_domains.clone(),
            providers: req.providers.clone(),
            exclude_providers: req.exclude_providers.clone(),
            near: req.near,
            locality: None,
            place_type: None,
            batch: false,
            fetch_top: 0,
            follow_place_links: false,
            follow_links: 0,
            max_per_domain: req.max_per_domain,
            min_entity_match: req.min_entity_match,
            require_dated: req.require_dated,
            output_format: pirgano_core::OutputFormat::Json,
            verbosity: pirgano_core::OutputVerbosity::Standard,
        };

        let (mut batch_rx, _, _) = engine.search_engine().search_streaming(&search_req);
        while let Some(batch) = batch_rx.recv().await {
            if let Ok(json) = serde_json::to_string(&batch.stat) {
                let _ = tx
                    .send(Ok(Event::default().event("provider_batch").data(json)))
                    .await;
            }
        }

        let final_resp = engine.research(&req).await;
        if let Ok(json) = serde_json::to_string(&final_resp) {
            let _ = tx
                .send(Ok(Event::default().event("research_result").data(json)))
                .await;
        }
    });

    Sse::new(ReceiverStream::new(rx)).keep_alive(KeepAlive::default())
}

#[cfg(feature = "scrape")]
async fn api_scrape(
    State(st): State<AppState>,
    Json(req): Json<pirgano_scrape::Request>,
) -> Result<Json<pirgano_scrape::Output>, (axum::http::StatusCode, String)> {
    pirgano_scrape::run(st.engine.fetcher(), req)
        .await
        .map(Json)
        .map_err(|e| (axum::http::StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))
}
