use thiserror::Error;

pub type Result<T> = std::result::Result<T, PirganoError>;

#[derive(Debug, Error)]
pub enum PirganoError {
    #[error("invalid url: {0}")]
    InvalidUrl(String),

    #[error("ssrf protection blocked target: {0}")]
    SsrfBlocked(String),

    #[error("outside the requested domain filters")]
    DomainBlocked,

    #[error("disallowed by robots.txt: {0}")]
    RobotsDisallowed(String),

    #[error("http error: {0}")]
    Http(String),

    #[error("timeout: {0}")]
    Timeout(String),

    #[error("response exceeds maximum size ({max_bytes} bytes)")]
    TooLarge { max_bytes: usize },

    #[error("unsupported content type: {0}")]
    UnsupportedContentType(String),

    #[error("provider '{provider}' failed: {message}")]
    Provider { provider: String, message: String },

    /// At least one index responded without matches, others were unavailable.
    #[error("Incomplete search. No matching links from available indexes. {0}")]
    IncompleteSearch(String),

    #[error("cache error: {0}")]
    Cache(String),

    #[error("extraction error: {0}")]
    Extraction(String),

    #[error("retrieval error: {0}")]
    Retrieval(String),

    #[error("config error: {0}")]
    Config(String),

    /// Process-wide concurrency limit reached; callers may retry later.
    #[error("saturated: {0}")]
    Busy(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
