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
mod html;
pub mod map;
mod markdown;
#[cfg_attr(not(feature = "pdf"), path = "pdf_off.rs")]
pub mod pdf;
pub mod place_page;
pub mod place_text;
mod process;
pub mod robots;
pub mod ssrf;

pub use cache::CacheStore;
pub use fetcher::{FetchOptions, Fetcher};
pub use ssrf::SsrfGuard;

/// Executables call this first in `main`, so that they read PDFs and HTML in separate
/// processes: the same executable, which in that case does not return from here.
pub fn init_process() {
    let mut args = std::env::args_os().skip(1);
    match args.next() {
        Some(kind) if kind == html::CHILD_ARG => html::child(),
        #[cfg(feature = "pdf")]
        Some(kind) if kind == pdf::CHILD_ARG => pdf::run_child(args),
        _ => process::remember_executable(),
    }
}
