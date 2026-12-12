//! The engine behind `pirgano mcp`, built in the background.
//!
//! Building the engine (HTTP clients with their TLS roots, the provider list, the SQLite cache)
//! takes tens of milliseconds. An agent waits for the MCP handshake before it can use any tool,
//! so the stdio server answers `initialize` and `tools/list` straight away and builds the engine
//! on a blocking thread in parallel. The first tool call waits for it only if it is not ready yet.

use pirgano_core::PirganoConfig;
use pirgano_retrieval::ResearchEngine;
use std::sync::Arc;
use tokio::sync::OnceCell;

#[derive(Clone)]
pub struct LazyEngine {
    cfg: Arc<PirganoConfig>,
    cell: Arc<OnceCell<ResearchEngine>>,
}

impl LazyEngine {
    /// Starts building the engine in the background and returns at once.
    pub fn spawn(cfg: Arc<PirganoConfig>) -> Self {
        let lazy = Self {
            cfg,
            cell: Arc::new(OnceCell::new()),
        };
        let warm = lazy.clone();
        tokio::spawn(async move {
            if let Err(e) = warm.get().await {
                tracing::warn!("engine build failed: {e}");
            }
        });
        lazy
    }

    /// Wraps an engine that is already built (the HTTP server builds it before binding).
    pub fn ready(cfg: Arc<PirganoConfig>, engine: ResearchEngine) -> Self {
        Self {
            cfg,
            cell: Arc::new(OnceCell::new_with(Some(engine))),
        }
    }

    /// The engine, waiting for the background build when it is still running. A failed build is
    /// retried on the next call.
    pub async fn get(&self) -> Result<&ResearchEngine, String> {
        self.cell
            .get_or_try_init(|| async {
                let cfg = self.cfg.clone();
                tokio::task::spawn_blocking(move || crate::build_engine(cfg))
                    .await
                    .map_err(|e| format!("engine build panicked: {e}"))?
                    .map_err(|e| format!("engine build failed: {e}"))
            })
            .await
    }
}
