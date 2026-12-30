//! Atomic immutable object storage. A backend never needs metadata credentials.

use std::ops::Range;
use std::pin::Pin;

use bytes::Bytes;
use futures_util::{Stream, stream};
use thiserror::Error;
use tuskdb_common::clock::Timeout;
use tuskdb_common::model::{BlobKey, Deadline, TenantId};

/// An owned stream can cross tasks without borrowing a transaction or holding a store lock.
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, BlobError>> + Send>>;

/// Wrap a single owned chunk for upload.
pub fn bytes(body: impl Into<Bytes>) -> ByteStream {
    Box::pin(stream::iter([Ok(body.into())]))
}

/// Address prefix within exactly one tenant. An empty digest prefix selects the whole tenant.
#[derive(Clone, Debug)]
pub struct BlobPrefix {
    /// Tenant storage boundary.
    pub tenant: TenantId,
    /// Leading bytes of the binary digest.
    pub digest: Vec<u8>,
}

/// Guarantees advertised by one backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlobCaps {
    /// Successful uploads preserve every byte.
    pub exact_bytes: bool,
    /// Partial writes are never readable.
    pub atomic_put: bool,
    /// An acknowledged key is immediately readable.
    pub read_after_write: bool,
    /// Direct half-open range reads are available.
    pub range_get: bool,
    /// Maximum object size, if bounded.
    pub max_object_bytes: Option<u64>,
}

impl BlobCaps {
    /// Reject a backend missing any mandatory guarantee before accepting traffic.
    pub fn validate(self) -> Result<(), BlobError> {
        if self.atomic_put && self.exact_bytes && self.read_after_write {
            Ok(())
        } else {
            Err(BlobError::Incompatible)
        }
    }
}

/// Outcome of an atomic create.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PutOutcome {
    /// The complete object was published.
    Created,
    /// Another write already published this key.
    Present,
}

/// Backend-independent storage failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum BlobError {
    /// A backend lacks a required guarantee.
    #[error("incompatible blob backend")]
    Incompatible,
    /// The key has no object.
    #[error("blob not found")]
    Missing,
    /// A requested interval is invalid or unsupported.
    #[error("invalid or unsupported byte range")]
    Range,
    /// Declared length disagrees with streamed bytes.
    #[error("incorrect object length")]
    Length,
    /// The bytes of an upload, or of a stored object, do not match its key.
    #[error("blob digest mismatch")]
    Digest,
    /// The backend cannot store this object.
    #[error("object too large")]
    TooLarge,
    /// A backend or input stream failed.
    #[error("blob storage unavailable")]
    Unavailable,
    /// The caller's time budget elapsed.
    #[error(transparent)]
    Timeout(#[from] Timeout),
}

/// Every stream must respect the original deadline, including waits between chunks.
pub trait BlobStore: Send + Sync + 'static {
    /// Report guarantees and direct operations for startup validation.
    fn capabilities(&self) -> BlobCaps;

    /// Consume through EOF before publishing exactly len bytes. Reject any stream
    /// error or length mismatch. A retry must never replace an existing object.
    fn put_if_absent(
        &self,
        key: &BlobKey,
        body: ByteStream,
        len: u64,
        d: Deadline,
    ) -> impl Future<Output = Result<PutOutcome, BlobError>> + Send;

    /// Open a complete object or a half-open byte interval. Fail on missing keys
    /// and out-of-bounds or unsupported ranges.
    fn get(
        &self,
        key: &BlobKey,
        range: Option<Range<u64>>,
        d: Deadline,
    ) -> impl Future<Output = Result<ByteStream, BlobError>> + Send;

    /// Return the committed byte length, or None for an absent key.
    fn head(
        &self,
        key: &BlobKey,
        d: Deadline,
    ) -> impl Future<Output = Result<Option<u64>, BlobError>> + Send;

    /// Remove a key. Repeating a successful delete is harmless.
    fn delete(
        &self,
        key: &BlobKey,
        d: Deadline,
    ) -> impl Future<Output = Result<(), BlobError>> + Send;

    /// Stream only matching keys. Surface listing failures through the stream.
    fn list(
        &self,
        prefix: &BlobPrefix,
        d: Deadline,
    ) -> impl Stream<Item = Result<BlobKey, BlobError>> + Send;
}
