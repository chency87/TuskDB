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
    /// The key has no object.
    #[error("blob not found")]
    Missing,
    /// A requested interval is invalid.
    #[error("invalid byte range")]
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

/// An upload is stored whole or not at all, keeps every byte, and can be read as soon as it is
/// acknowledged. Every stream must respect the original deadline, including waits between
/// chunks.
pub trait BlobStore: Send + Sync + 'static {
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
    /// and out-of-bounds ranges.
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

    /// Stream the keys of a tenant. Surface listing failures through the stream.
    fn list(
        &self,
        tenant: TenantId,
        d: Deadline,
    ) -> impl Stream<Item = Result<BlobKey, BlobError>> + Send;
}
