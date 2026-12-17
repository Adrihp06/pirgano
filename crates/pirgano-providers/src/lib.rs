pub mod circuit;
pub mod engine;
mod general_rank;
pub mod geocode;
pub mod images;
mod latency;
mod place_rank;
pub mod providers;
mod query_focus;
pub mod query_utils;
pub mod replay;
pub mod router;

pub use engine::SearchEngine;
pub use images::ImageSearchEngine;
pub use providers::{ProviderQuery, RawHit, SearchProvider};
pub use query_focus::{excerpt, technical_aliases};

/// Shared by the full and compact MCP responses.
pub const UNCONFIRMED_LOCALITY: &str =
    "Top result lacks locality evidence. Verify the address before using hours or contact details.";

#[cfg(feature = "social-extract")]
pub use providers::social::{extract_source, stream_media, stream_public_file, stream_thumbnail};
