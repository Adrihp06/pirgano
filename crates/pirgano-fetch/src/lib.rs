// A page that breaks its parser must be one failed read. `abort` makes `catch_unwind` useless.
#[cfg(panic = "abort")]
compile_error!("Pírgano reads untrusted content and needs `panic = \"unwind\"`");

#[cfg(test)]
#[path = "../tests/counted/mod.rs"]
mod counted;

pub mod cache;
pub mod document;
mod document_address;
mod document_context;
mod document_passages;
mod document_signals;
pub mod extract;
pub mod fetcher;
pub mod map;
mod markdown;
mod parse;
#[cfg_attr(not(feature = "pdf"), path = "pdf_off.rs")]
pub mod pdf;
pub mod place_page;
pub mod place_text;
pub mod robots;
pub mod ssrf;

pub use cache::CacheStore;
pub use fetcher::{FetchOptions, Fetcher};
pub use ssrf::SsrfGuard;

/// Executables call this first in `main`, so that they read PDFs in a separate process.
pub fn init_process() {
    #[cfg(feature = "pdf")]
    pdf::run_child_if_requested();
}
