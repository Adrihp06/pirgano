pub mod browser;
pub mod http_client;
pub mod policy;
mod public_document;
pub mod render;
// Share the transport-independent robots evaluator with the main fetcher.
// This broker reads permission rules, not the sitemap hints in the same parser.
#[allow(dead_code)]
#[path = "../../../../crates/pirgano-core/src/robots.rs"]
mod robots;
pub mod server;
