//! What every backend needs, written once as a backend around another one.

use std::ops::Range;

use futures_util::{Stream, StreamExt, TryStreamExt, stream};
use sha2::{Digest, Sha256};
use tuskdb_common::model::{BlobKey, Deadline, TenantId};

use crate::traits::{BlobError, BlobStore, ByteStream, PutOutcome};

/// Verify plaintext SHA-256 while forwarding chunks without buffering the object, on every
/// upload and on every read of a whole object. A byte range cannot be verified.
pub struct Verified<S>(pub S);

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
        tenant: TenantId,
        d: Deadline,
    ) -> impl Stream<Item = Result<BlobKey, BlobError>> + Send {
        self.0.list(tenant, d)
    }
}
