pub mod chunker;
mod document;
mod document_locality;
pub mod lexical;
mod place_data;
pub mod rerank;
pub mod research;
mod research_guided;
pub mod semantic;
pub mod synthesize;

pub use research::ResearchEngine;
pub use synthesize::{OpenAiSynthesizer, Synthesizer};

/// Guided research from a saved evidence bundle in a process that has not
/// built search providers, a fetcher or a cache. The caller must supply an
/// evidence bundle in the request; fresh acquisition still uses
/// [`ResearchEngine::research_guided`].
pub async fn research_guided_offline(
    cfg: std::sync::Arc<pirgano_core::PirganoConfig>,
    req: pirgano_core::InvestigationRequest,
) -> pirgano_core::Result<pirgano_core::ResearchRun> {
    research_guided::run(None, cfg, req, None).await
}

/// Offline guided research with atomic early evidence persistence.
pub async fn research_guided_offline_saving(
    cfg: std::sync::Arc<pirgano_core::PirganoConfig>,
    req: pirgano_core::InvestigationRequest,
    save_path: Option<&std::path::Path>,
) -> pirgano_core::Result<pirgano_core::ResearchRun> {
    research_guided::run(None, cfg, req, save_path).await
}
