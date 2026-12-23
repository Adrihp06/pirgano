//! Stands in for `pdf.rs` in builds without PDF support, where nothing needs a separate process.

use tokio::sync::OwnedSemaphorePermit;
pub use tokio::task::JoinError as Failure;

pub async fn blocking<T: Send + 'static>(
    permit: Option<OwnedSemaphorePermit>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
}

pub fn stop_all() {}
