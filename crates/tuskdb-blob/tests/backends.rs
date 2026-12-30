//! The shared contract on real backends. S3 needs a server: set `TUSKDB_TEST_S3_URL` to a
//! bucket and the usual `AWS_` variables, then run the ignored test.
#![cfg(any(feature = "local", feature = "s3"))]

use std::time::{Duration, Instant, SystemTime};

use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt, stream};
use sha2::{Digest, Sha256};
use tuskdb_blob::conformance::{blob_store, verify_digest};
use tuskdb_blob::object::ObjectBlobs;
use tuskdb_blob::stages::{Layer, VerifyDigest};
use tuskdb_blob::traits::{BlobError, BlobPrefix, BlobStore, PutOutcome};
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{BlobKey, Deadline, TenantId};
use uuid::Uuid;

#[derive(Clone, Copy)]
struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn wall_time(&self) -> SystemTime {
        SystemTime::now()
    }
    async fn sleep_until(&self, deadline: Deadline) {
        tokio::time::sleep_until(deadline.0.into()).await;
    }
}

fn deadline() -> Deadline {
    Deadline(Instant::now() + Duration::from_secs(60))
}

/// The contract, then bodies that are sent in parts.
async fn check(store: impl BlobStore, tenants: [TenantId; 3]) {
    let d = deadline();
    let [first, second, large] = tenants;
    blob_store(&store, [first, second], &SystemClock, d).await;
    // The backend trusts the name it is given, so this stands for damage in storage.
    let damaged = BlobKey {
        tenant: first,
        sha256: Sha256::digest("text").into(),
    };
    let body = tuskdb_blob::traits::bytes("test");
    let put = store.put_if_absent(&damaged, body, 4, d).await;
    assert_eq!(put, Ok(PutOutcome::Created));
    let store = VerifyDigest.layer(store);
    verify_digest(&store, first, d).await;
    for (range, expected) in [
        (None, Err(BlobError::Digest)),
        (Some(1..3), Ok(vec![Bytes::from("es")])),
    ] {
        let read = store.get(&damaged, range, d).await.expect("object");
        assert_eq!(read.try_collect::<Vec<_>>().await, expected);
    }
    store.delete(&damaged, d).await.expect("delete");

    let chunk = Bytes::from((0..=u8::MAX).cycle().take(1 << 20).collect::<Vec<_>>());
    let count = 17;
    let len = count * chunk.len() as u64;
    let mut digest = Sha256::new();
    (0..count).for_each(|_| digest.update(&chunk));
    let key = BlobKey {
        tenant: large,
        sha256: digest.finalize().into(),
    };
    let body = |count: u64| {
        let chunk = chunk.clone();
        stream::iter(0..count).map(move |_| Ok(chunk.clone()))
    };
    // A body that stops short or fails at its end leaves nothing behind.
    let short = store
        .put_if_absent(&key, Box::pin(body(count - 1)), len, d)
        .await;
    assert!(short.is_err());
    let failed = body(count).chain(stream::iter([Err(BlobError::Unavailable)]));
    let failed = store.put_if_absent(&key, Box::pin(failed), len, d).await;
    assert_eq!(failed, Err(BlobError::Unavailable));
    assert_eq!(store.head(&key, d).await, Ok(None));
    for outcome in [PutOutcome::Created, PutOutcome::Present] {
        let put = store
            .put_if_absent(&key, Box::pin(body(count)), len, d)
            .await;
        assert_eq!(put, Ok(outcome));
    }
    let read = store.get(&key, None, d).await.expect("object");
    let read = read.try_fold(Sha256::new(), async |mut digest, chunk| {
        digest.update(&chunk);
        Ok(digest)
    });
    assert_eq!(read.await.expect("bytes").finalize()[..], key.sha256);
    let all = BlobPrefix {
        tenant: large,
        digest: vec![],
    };
    let listed: Vec<_> = store.list(&all, d).try_collect().await.expect("listing");
    assert_eq!(listed, [key]);
    store.delete(&key, d).await.expect("delete");
}

#[cfg(feature = "local")]
#[tokio::test]
async fn local_directory_conforms_and_keeps_blobs_after_reopening() {
    let root = tempfile::tempdir().expect("directory");
    let location = format!("file://{}/new/blobs", root.path().display());
    let open = || ObjectBlobs::open(&location, [], SystemClock).expect("local directory");
    let tenants = [1, 2, 3].map(|id| TenantId(Uuid::from_u128(id)));
    check(open(), tenants).await;

    let key = BlobKey {
        tenant: tenants[0],
        sha256: Sha256::digest("text").into(),
    };
    let body = tuskdb_blob::traits::bytes("text");
    let put = open().put_if_absent(&key, body, 4, deadline()).await;
    assert_eq!(put, Ok(PutOutcome::Created));
    assert_eq!(open().head(&key, deadline()).await, Ok(Some(4)));
}

#[cfg(feature = "s3")]
#[tokio::test]
#[ignore = "needs an S3-compatible server"]
async fn s3_bucket_conforms() {
    let location = std::env::var("TUSKDB_TEST_S3_URL").expect("TUSKDB_TEST_S3_URL names a bucket");
    let options = std::env::vars().map(|(name, value)| (name.to_lowercase(), value));
    let options = options.filter(|(name, _)| name.starts_with("aws_"));
    let store = ObjectBlobs::open(&location, options, SystemClock).expect("bucket");
    // Fresh tenants, so that runs can share a bucket.
    let started = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let started = started.expect("clock after epoch").as_nanos();
    check(
        store,
        [1, 2, 3].map(|n| TenantId(Uuid::from_u128(started * 4 + n))),
    )
    .await;
}

#[cfg(feature = "s3")]
#[test]
fn a_misspelled_setting_is_refused_by_name() {
    let open = |name: &str| {
        let options = [(name.to_owned(), "http://127.0.0.1:1".to_owned())];
        ObjectBlobs::open("s3://blobs/tuskdb", options, SystemClock).map(|_| ())
    };
    for known in ["aws_endpoint", "AWS_ENDPOINT", "endpoint"] {
        assert!(open(known).is_ok(), "{known}");
    }
    let refused = open("aws_endpiont").expect_err("unknown setting");
    assert!(refused.to_string().contains("aws_endpiont"), "{refused}");
}

#[test]
fn unusable_locations_are_refused() {
    for location in [
        "blobs",
        "ftp://host/blobs",
        "file://host/blobs",
        "memory:///blobs",
    ] {
        assert!(
            ObjectBlobs::open(location, [], SystemClock).is_err(),
            "{location}"
        );
    }
}
