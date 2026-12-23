//! Work that must not run on the threads that serve requests.

use tuskdb_contracts::v1::ErrorKind;

use crate::failure::Failure;

/// Requests to storage, or texts to search, that one call has in flight at once.
pub(crate) const PARALLEL: usize = 8;

/// Run hashing and parsing on the blocking pool.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ErrorKind::Internal)?
}
