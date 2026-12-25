//! Work that takes long: reading blobs, and what must not run on the threads that serve
//! requests.

use bytes::{Bytes, BytesMut};
use futures_util::TryStreamExt;
use tuskdb_blob::traits::BlobStore;
use tuskdb_common::model::{BlobKey, Deadline};
use tuskdb_contracts::v1::ErrorKind;

use crate::failure::Failure;
use crate::wire::address;

/// Requests to storage, or texts to search, that one call has in flight at once.
pub(crate) const PARALLEL: usize = 8;

/// Size of a blob that a request or a row names.
pub(crate) async fn size(
    blobs: &impl BlobStore,
    key: &BlobKey,
    d: Deadline,
) -> Result<u64, Failure> {
    let size = blobs.head(key, d).await?;
    size.ok_or_else(|| Failure::from(ErrorKind::BlobMissing).hint(address(&key.sha256)))
}

/// Read a whole blob into memory. The caller has checked its size.
pub(crate) async fn whole(
    blobs: &impl BlobStore,
    key: &BlobKey,
    d: Deadline,
) -> Result<Bytes, Failure> {
    let chunks = blobs.get(key, None, d).await?;
    let body: BytesMut = chunks.try_collect().await?;
    Ok(body.freeze())
}

/// Run hashing and parsing on the blocking pool.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ErrorKind::Internal)?
}
