//! Statically composed stages share the backend interface.

use std::ops::Range;

use futures_util::{Stream, StreamExt, TryStreamExt, stream};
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

/// Verify plaintext SHA-256 while forwarding chunks without buffering the object, on every
/// upload and on every read of a whole object. A byte range cannot be verified.
pub struct VerifyDigest;

/// The digest verification stage installed by [VerifyDigest].
pub struct Verified<S>(S);

impl<S: BlobStore> Layer<S> for VerifyDigest {
    type Wrapped = Verified<S>;

    fn layer(&self, inner: S) -> Self::Wrapped {
        Verified(inner)
    }
}

/// Forward a body and fail at its end, with [BlobError::Digest], if its hash is another one.
fn checked(body: ByteStream, expected: [u8; 32]) -> ByteStream {
    let state = (body, Sha256::new());
    Box::pin(stream::try_unfold(
        state,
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
    ))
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
        // The final poll can still report an error. Backends must wait for EOF
        // even after receiving the declared number of bytes.
        let body = checked(body, key.sha256);
        self.0.put_if_absent(key, body, len, d).await
    }

    async fn get(
        &self,
        key: &BlobKey,
        range: Option<Range<u64>>,
        d: Deadline,
    ) -> Result<ByteStream, BlobError> {
        let whole = range.is_none();
        let body = self.0.get(key, range, d).await?;
        if !whole {
            return Ok(body);
        }
        // An operator has to find the object. Its name is in no answer.
        let BlobKey { tenant, sha256 } = *key;
        let body = checked(body, sha256).inspect_err(move |error| {
            if *error == BlobError::Digest {
                let (tenant, blob) = (tenant.0, hex::encode(sha256));
                tracing::error!(%tenant, %blob, "a stored blob is damaged");
            }
        });
        Ok(Box::pin(body))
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
