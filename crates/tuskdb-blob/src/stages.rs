//! Statically composed stages share the backend interface.

use std::ops::Range;

use futures_util::{Stream, StreamExt, stream};
use sha2::{Digest, Sha256};
use tuskdb_common::model::{BlobKey, Deadline};

use crate::traits::{BlobCaps, BlobError, BlobPrefix, BlobStore, ByteStream, PutOutcome};

/// Wrap a backend without exposing its implementation to callers.
pub trait Layer<S: BlobStore> {
    /// The backend with this stage applied.
    type Wrapped: BlobStore;
    /// Build the stage around the supplied inner backend.
    fn layer(&self, inner: S) -> Self::Wrapped;
}

/// Verify plaintext SHA-256 while forwarding chunks without buffering the object.
pub struct VerifyDigest;

/// The digest verification stage installed by [VerifyDigest].
pub struct Verified<S>(S);

impl<S: BlobStore> Layer<S> for VerifyDigest {
    type Wrapped = Verified<S>;

    fn layer(&self, inner: S) -> Self::Wrapped {
        Verified(inner)
    }
}

impl<S: BlobStore> BlobStore for Verified<S> {
    fn capabilities(&self) -> BlobCaps {
        self.0.capabilities()
    }

    async fn put_if_absent(
        &self,
        key: &BlobKey,
        body: ByteStream,
        len: u64,
        d: Deadline,
    ) -> Result<PutOutcome, BlobError> {
        let expected = key.sha256;
        // The final poll can still report an error. Backends must wait for EOF
        // even after receiving the declared number of bytes.
        let checked = stream::try_unfold(
            (body, Sha256::new()),
            move |(mut body, mut hash)| async move {
                if let Some(chunk) = body.next().await {
                    let chunk = chunk?;
                    hash.update(&chunk);
                    Ok(Some((chunk, (body, hash))))
                } else if hash.finalize()[..] == expected {
                    Ok(None)
                } else {
                    Err(BlobError::Digest)
                }
            },
        );
        self.0.put_if_absent(key, Box::pin(checked), len, d).await
    }

    async fn get(
        &self,
        key: &BlobKey,
        range: Option<Range<u64>>,
        d: Deadline,
    ) -> Result<ByteStream, BlobError> {
        self.0.get(key, range, d).await
    }

    async fn head(&self, key: &BlobKey, d: Deadline) -> Result<Option<u64>, BlobError> {
        self.0.head(key, d).await
    }

    async fn delete(&self, key: &BlobKey, d: Deadline) -> Result<(), BlobError> {
        self.0.delete(key, d).await
    }

    fn list(
        &self,
        prefix: &BlobPrefix,
        d: Deadline,
    ) -> impl Stream<Item = Result<BlobKey, BlobError>> + Send {
        self.0.list(prefix, d)
    }
}
