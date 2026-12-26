use crate::mcp::PirganoMcp;
use crate::mcp_guard::Guarded;
use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::stream::{self, Stream, StreamExt};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use pirgano_core::{
    CapabilitiesResponse, FetchRequest, FetchResponse, ImageSearchRequest, ImageSearchResponse,
    InvestigationRequest, InvestigationResponse, MapRequest, MapResponse, ResearchRequest,
    ResearchResponse, SearchRequest, SearchResponse,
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
use tower_http::catch_panic::CatchPanicLayer;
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
        move || Ok(Guarded(PirganoMcp::new(mcp_engine.clone()))),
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
        .route(
            "/v1/documents",
            post(api_documents).layer(axum::extract::DefaultBodyLimit::max(128 * 1024)),
        )
        .route("/v1/research", post(api_research))
        .route("/v1/research/stream", post(api_research_stream))
        .route("/v1/investigate", post(api_investigate))
        .route("/v1/map", post(api_map))
        .route("/v1/images", post(api_images))
        .nest_service("/mcp", mcp_service)
        .layer(CatchPanicLayer::new())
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
        "endpoints: /v1/capabilities, /v1/search, /v1/fetch, /v1/research, /v1/research/stream (SSE), /v1/investigate, /v1/map, /v1/images, /mcp, /metrics, /health"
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

async fn api_documents(
    State(st): State<AppState>,
    Json(req): Json<pirgano_core::DocumentRequest>,
) -> Result<Json<pirgano_core::DocumentResponse>, (axum::http::StatusCode, Json<serde_json::Value>)>
{
    st.engine.documents(&req).await.map(Json).map_err(|err| {
        (
            axum::http::StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": err.to_string()})),
        )
    })
}

async fn api_research(
    State(st): State<AppState>,
    Json(req): Json<ResearchRequest>,
) -> Json<ResearchResponse> {
    Json(st.engine.research(&req).await)
}

fn investigate_error(
    status: axum::http::StatusCode,
    kind: &str,
    error: impl std::fmt::Display,
) -> (axum::http::StatusCode, Json<serde_json::Value>) {
    (
        status,
        Json(serde_json::json!({"error": error.to_string(), "kind": kind})),
    )
}

async fn api_investigate(
    State(st): State<AppState>,
    payload: Result<Json<InvestigationRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<InvestigationResponse>, (axum::http::StatusCode, Json<serde_json::Value>)> {
    let Json(req) = payload.map_err(|err| {
        investigate_error(axum::http::StatusCode::BAD_REQUEST, "invalid_request", err)
    })?;
    req.reject_server_overrides().map_err(|err| {
        investigate_error(axum::http::StatusCode::BAD_REQUEST, "invalid_request", err)
    })?;
    req.validate().map_err(|err| {
        investigate_error(axum::http::StatusCode::BAD_REQUEST, "invalid_request", err)
    })?;
    let acquire_only = req.acquire_only;
    let run = st
        .engine
        .research_guided(req)
        .await
        .map_err(|err| match err {
            pirgano_core::PirganoError::Busy(message) => investigate_error(
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                "saturated",
                message,
            ),
            other => investigate_error(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                other,
            ),
        })?;
    Ok(Json(InvestigationResponse {
        report: if acquire_only { None } else { run.report },
        evidence: if acquire_only {
            Some(run.evidence)
        } else {
            None
        },
    }))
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
    // Closing the SSE connection drops the receiver and cancels in-flight
    // work. The last event is emitted only after all queued stats are read.
    let (tx, rx) = tokio::sync::mpsc::channel(32);
    let task = tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = tx.closed() => None,
            result = st.engine.research_with_progress(&req, Some(&tx)) => Some(result),
        }
    });
    let batches = ReceiverStream::new(rx).map(|stat| {
        Ok(Event::default()
            .event("provider_batch")
            .json_data(stat)
            .unwrap_or_else(|_| Event::default().event("error").data("invalid batch")))
    });
    let result = stream::once(async move {
        let event = task.await.ok().flatten().and_then(|response| {
            Event::default()
                .event("research_result")
                .json_data(response)
                .ok()
        });
        Ok(event.unwrap_or_else(|| Event::default().event("error").data("research failed")))
    });
    Sse::new(batches.chain(result)).keep_alive(KeepAlive::default())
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
