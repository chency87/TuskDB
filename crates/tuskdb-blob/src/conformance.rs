//! Contract tests for standalone backends and composed blob stages.
//! Supply empty tenant namespaces and the clock the backend uses for deadlines.

use std::ops::Range;

use bytes::Bytes;
use futures_util::{FutureExt, StreamExt, TryStreamExt, stream};
use sha2::{Digest, Sha256};
use tuskdb_common::clock::{Clock, Timeout};
use tuskdb_common::model::{BlobKey, Deadline, TenantId};

use crate::traits::{BlobError, BlobPrefix, BlobStore, PutOutcome, bytes};

const BODY: &[u8] = b"a\0\xffz";
const LEN: u64 = BODY.len() as u64;

fn address(tenant: TenantId, body: &[u8]) -> BlobKey {
    BlobKey {
        tenant,
        sha256: Sha256::digest(body).into(),
    }
}

async fn read(
    store: &impl BlobStore,
    key: &BlobKey,
    range: Option<Range<u64>>,
    d: Deadline,
) -> Result<Vec<u8>, BlobError> {
    let mut body = store.get(key, range, d).await?;
    let mut bytes = Vec::new();
    while let Some(chunk) = body.try_next().await? {
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn interrupted_uploads(store: &impl BlobStore, key: &BlobKey, d: Deadline) {
    {
        let pending = stream::iter([Ok(Bytes::from_static(b"a"))]).chain(stream::pending());
        let upload = store.put_if_absent(key, Box::pin(pending), LEN, d);
        // Poll the writer without waiting forever. Dropping its pinned future
        // at the end of this scope models cancellation while a chunk is missing.
        let mut upload = std::pin::pin!(upload);
        assert!(upload.as_mut().now_or_never().is_none());
        assert_eq!(store.head(key, d).await, Ok(None));
    }
    assert_eq!(read(store, key, None, d).await, Err(BlobError::Missing));

    for fault in [BlobError::Unavailable, BlobError::Timeout(Timeout)] {
        // The declared length has already arrived when the final poll fails.
        let stream = stream::iter([Ok(Bytes::from_static(BODY)), Err(fault)]);
        assert_eq!(
            store.put_if_absent(key, Box::pin(stream), LEN, d).await,
            Err(fault)
        );
        assert_eq!(store.head(key, d).await, Ok(None));
    }
    for len in [LEN - 1, LEN + 1] {
        assert_eq!(
            store.put_if_absent(key, bytes(BODY), len, d).await,
            Err(BlobError::Length)
        );
        assert_eq!(store.head(key, d).await, Ok(None));
    }
}

/// Exercise atomicity, isolation, byte preservation, idempotent retry, listing and deletion.
///
/// # Panics
/// Panics on a contract violation. Supply two distinct empty tenants, a backend supporting
/// objects of at least four bytes, and a deadline long enough for the whole suite.
pub async fn blob_store(
    store: &impl BlobStore,
    [tenant, other]: [TenantId; 2],
    clock: &impl Clock,
    d: Deadline,
) {
    assert_ne!(tenant, other);
    let caps = store.capabilities();
    assert_eq!(caps.validate(), Ok(()));
    let key = address(tenant, BODY);
    let other_key = address(other, BODY);
    let expired = Deadline(clock.now());
    assert_eq!(
        store.put_if_absent(&key, bytes(BODY), LEN, expired).await,
        Err(BlobError::Timeout(Timeout))
    );
    interrupted_uploads(store, &key, d).await;

    let chunks = stream::iter(BODY.chunks(2).map(|chunk| Ok(Bytes::from_static(chunk))));
    assert_eq!(
        store.put_if_absent(&key, Box::pin(chunks), LEN, d).await,
        Ok(PutOutcome::Created)
    );
    assert_eq!(store.head(&key, d).await, Ok(Some(LEN)));
    assert_eq!(read(store, &key, None, d).await.as_deref(), Ok(BODY));
    assert_eq!(store.head(&other_key, d).await, Ok(None));
    // Replay after losing the first acknowledgement, with different chunking.
    assert_eq!(
        store.put_if_absent(&key, bytes(BODY), LEN, d).await,
        Ok(PutOutcome::Present)
    );
    if caps.range_get {
        assert_eq!(
            read(store, &key, Some(1..3), d).await.as_deref(),
            Ok(&BODY[1..3])
        );
        assert_eq!(read(store, &key, Some(LEN..LEN), d).await, Ok(Vec::new()));
        assert_eq!(
            read(store, &key, Some(0..LEN + 1), d).await,
            Err(BlobError::Range)
        );
    }
    assert_eq!(
        store.put_if_absent(&other_key, bytes(BODY), LEN, d).await,
        Ok(PutOutcome::Created)
    );
    let empty = address(tenant, &[]);
    assert_eq!(
        store.put_if_absent(&empty, bytes(""), 0, d).await,
        Ok(PutOutcome::Created)
    );
    assert_eq!(read(store, &empty, None, d).await, Ok(Vec::new()));
    let prefix = BlobPrefix {
        tenant,
        digest: key.sha256[..2].to_vec(),
    };
    assert_eq!(
        store.list(&prefix, d).try_collect::<Vec<_>>().await,
        Ok(vec![key])
    );
    assert_eq!(
        store.delete(&key, expired).await,
        Err(BlobError::Timeout(Timeout))
    );
    assert_eq!(read(store, &key, None, d).await.as_deref(), Ok(BODY));
    assert_eq!(store.delete(&key, d).await, Ok(()));
    assert_eq!(store.delete(&key, d).await, Ok(()));
    assert_eq!(store.head(&key, d).await, Ok(None));
    assert_eq!(read(store, &key, None, d).await, Err(BlobError::Missing));
    assert_eq!(read(store, &other_key, None, d).await.as_deref(), Ok(BODY));
    assert_eq!(store.delete(&other_key, d).await, Ok(()));
    assert_eq!(store.delete(&empty, d).await, Ok(()));
}

/// Assert that a digest-verifying stack rejects mismatched bytes before publication.
///
/// # Panics
/// Panics if the stack accepts the wrong digest or leaves any object under this fresh key.
pub async fn verify_digest(store: &impl BlobStore, tenant: TenantId, d: Deadline) {
    let key = address(tenant, BODY);
    assert_eq!(
        store.put_if_absent(&key, bytes("abcd"), LEN, d).await,
        Err(BlobError::Digest)
    );
    assert_eq!(store.head(&key, d).await, Ok(None));
}
