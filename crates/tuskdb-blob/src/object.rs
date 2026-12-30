//! Blobs in an object store. The scheme of the configured location selects the backend,
//! from those that the crate's features compile in. All of them behave the same here.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures_util::{Stream, StreamExt, stream};
use object_store::path::Path;
use object_store::{Error, MultipartUpload, ObjectStore, ObjectStoreExt, PutMode, PutPayload};
use thiserror::Error as ThisError;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{BlobKey, Deadline, TenantId};
use url::Url;

use crate::traits::{BlobCaps, BlobError, BlobPrefix, BlobStore, ByteStream, PutOutcome};

/// Bodies up to this size are sent whole, larger ones in parts of it. S3 accepts at most
/// 10,000 parts, so the largest object is 80 GB.
const PART: usize = 8 << 20;

/// How long a failed upload may take to remove its parts. The request's own deadline has
/// often passed by then.
const ABORT: Duration = Duration::from_secs(5);

/// The configured location cannot be used.
#[derive(Debug, ThisError)]
#[error("cannot use blob location: {0}")]
pub struct InvalidLocation(String);

/// Blobs of all tenants under one location.
pub struct ObjectBlobs<C> {
    store: Arc<dyn ObjectStore>,
    root: Path,
    clock: C,
}

impl<C: Clock> ObjectBlobs<C> {
    /// Open a location such as `file:///var/lib/tuskdb/blobs` or `s3://bucket/prefix`.
    ///
    /// # Arguments
    ///
    /// * `location` - Where the blobs are. A local directory is created if it is missing.
    /// * `options` - Settings of the backend by name, such as `aws_endpoint` and
    ///   `aws_access_key_id`, in any case. A local directory has none and ignores them.
    /// * `clock` - Clock of the deadlines.
    ///
    /// # Errors
    ///
    /// Returns InvalidLocation for a malformed URL, a directory that cannot be created, a
    /// setting that is unknown or bad, or a scheme that was not compiled in.
    pub fn open(
        location: &str,
        options: impl IntoIterator<Item = (String, String)>,
        clock: C,
    ) -> Result<Self, InvalidLocation> {
        let invalid = |error: &dyn std::fmt::Display| InvalidLocation(error.to_string());
        let url = Url::parse(location).map_err(|error| invalid(&error))?;
        #[cfg(feature = "local")]
        if url.scheme() == "file" {
            let directory = url
                .to_file_path()
                .map_err(|()| invalid(&"not a local path"))?;
            std::fs::create_dir_all(&directory).map_err(|error| invalid(&error))?;
            let store = object_store::local::LocalFileSystem::new_with_prefix(directory)
                .map_err(|error| invalid(&error))?;
            return Ok(Self {
                // An acknowledged upload must survive a power failure.
                store: Arc::new(store.with_fsync(true)),
                root: Path::default(),
                clock,
            });
        }
        // The library also knows schemes that keep nothing, such as `memory`.
        if url.scheme() != "s3" {
            return Err(invalid(&"no backend for this scheme"));
        }
        let options: Vec<_> = options.into_iter().collect();
        // The library skips a name that it does not know.
        #[cfg(feature = "s3")]
        for (name, _) in &options {
            let name = name.to_ascii_lowercase();
            name.parse::<object_store::aws::AmazonS3ConfigKey>()
                .map_err(|error| invalid(&error))?;
        }
        let (store, root) =
            object_store::parse_url_opts(&url, options).map_err(|error| invalid(&error))?;
        Ok(Self {
            store: store.into(),
            root,
            clock,
        })
    }

    fn tenant(&self, tenant: TenantId) -> Path {
        let root = self.root.clone();
        root.join("t").join(tenant.0.to_string()).join("b")
    }

    fn path(&self, key: &BlobKey) -> Path {
        let digest = hex::encode(key.sha256);
        let tenant = self.tenant(key.tenant);
        tenant.join(&digest[..2]).join(&digest[2..4]).join(digest)
    }

    /// Wait for one request to the backend.
    async fn within<T: Send>(
        &self,
        d: Deadline,
        request: impl Future<Output = object_store::Result<T>> + Send,
    ) -> Result<T, BlobError> {
        self.clock.within(d, request).await?.map_err(failure)
    }

    async fn size(&self, path: &Path, d: Deadline) -> Result<Option<u64>, BlobError> {
        match self.within(d, self.store.head(path)).await {
            Ok(found) => Ok(Some(found.size)),
            Err(BlobError::Missing) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn put_whole(
        &self,
        path: &Path,
        body: Bytes,
        d: Deadline,
    ) -> Result<PutOutcome, BlobError> {
        let put = self
            .store
            .put_opts(path, body.into(), PutMode::Create.into());
        match self.clock.within(d, put).await? {
            Ok(_) => Ok(PutOutcome::Created),
            Err(Error::AlreadyExists { .. } | Error::Precondition { .. }) => {
                Ok(PutOutcome::Present)
            }
            Err(error) => Err(failure(error)),
        }
    }

    /// Send a body in parts. Nothing can be read before the last request.
    async fn put_parts(
        &self,
        mut upload: Box<dyn MultipartUpload>,
        body: &mut Body,
        d: Deadline,
    ) -> Result<(), BlobError> {
        let sent = async {
            while let Some(part) = body.part(&self.clock, d).await? {
                self.within(d, upload.put_part(PutPayload::from(part)))
                    .await?;
            }
            self.within(d, upload.complete()).await
        };
        if let Err(error) = sent.await {
            // Unfinished parts are never visible. If this fails too, or the caller stops
            // waiting, a bucket's own rule for incomplete uploads removes them.
            let end = Deadline(self.clock.now() + ABORT);
            let _ = self.within(end, upload.abort()).await;
            return Err(error);
        }
        Ok(())
    }
}

/// An upload that is read in parts and must have its declared length.
struct Body {
    chunks: ByteStream,
    buffer: BytesMut,
    missing: u64,
    ended: bool,
}

impl Body {
    /// Return the next full part, the rest at the end of the body, and then None.
    async fn part(&mut self, clock: &impl Clock, d: Deadline) -> Result<Option<Bytes>, BlobError> {
        while !self.ended && self.buffer.len() <= PART {
            let Some(chunk) = clock.within(d, self.chunks.next()).await? else {
                self.ended = true;
                break;
            };
            let chunk = chunk?;
            let left = self.missing.checked_sub(chunk.len() as u64);
            self.missing = left.ok_or(BlobError::Length)?;
            self.buffer.extend_from_slice(&chunk);
        }
        if self.ended && self.missing > 0 {
            return Err(BlobError::Length);
        }
        let length = self.buffer.len().min(PART);
        Ok((length > 0).then(|| self.buffer.split_to(length).freeze()))
    }
}

/// Report the cause, which callers see only as a [BlobError].
fn failure(error: Error) -> BlobError {
    if let Error::NotFound { .. } = error {
        return BlobError::Missing;
    }
    tracing::error!(%error, "blob storage request failed");
    BlobError::Unavailable
}

impl<C: Clock> BlobStore for ObjectBlobs<C> {
    fn capabilities(&self) -> BlobCaps {
        BlobCaps {
            exact_bytes: true,
            atomic_put: true,
            read_after_write: true,
            range_get: true,
            max_object_bytes: None,
        }
    }

    async fn put_if_absent(
        &self,
        key: &BlobKey,
        body: ByteStream,
        len: u64,
        d: Deadline,
    ) -> Result<PutOutcome, BlobError> {
        self.clock.check(d)?;
        let path = self.path(key);
        let mut body = Body {
            chunks: body,
            buffer: BytesMut::new(),
            missing: len,
            ended: false,
        };
        if len <= PART as u64 {
            let whole = body.part(&self.clock, d).await?.unwrap_or_default();
            // The input can still fail after its last byte.
            if body.part(&self.clock, d).await?.is_some() {
                return Err(BlobError::Length);
            }
            return self.put_whole(&path, whole, d).await;
        }
        if self.size(&path, d).await?.is_some() {
            while body.part(&self.clock, d).await?.is_some() {}
            return Ok(PutOutcome::Present);
        }
        // Two uploads can finish together. Both hold the bytes that the key names.
        let upload = self.within(d, self.store.put_multipart(&path)).await?;
        self.put_parts(upload, &mut body, d).await?;
        Ok(PutOutcome::Created)
    }

    async fn get(
        &self,
        key: &BlobKey,
        range: Option<Range<u64>>,
        d: Deadline,
    ) -> Result<ByteStream, BlobError> {
        let path = self.path(key);
        let mut options = object_store::GetOptions::default();
        if let Some(range) = range {
            // Backends shorten a range that passes the end instead of refusing it.
            let size = self.size(&path, d).await?.ok_or(BlobError::Missing)?;
            if range.start > range.end || range.end > size {
                return Err(BlobError::Range);
            }
            if range.is_empty() {
                return Ok(Box::pin(stream::empty()));
            }
            options.range = Some(range.into());
        }
        let found = self.within(d, self.store.get_opts(&path, options)).await?;
        Ok(timed(self.clock.clone(), found.into_stream(), d))
    }

    async fn head(&self, key: &BlobKey, d: Deadline) -> Result<Option<u64>, BlobError> {
        self.size(&self.path(key), d).await
    }

    async fn delete(&self, key: &BlobKey, d: Deadline) -> Result<(), BlobError> {
        match self.within(d, self.store.delete(&self.path(key))).await {
            Err(BlobError::Missing) => Ok(()),
            result => result,
        }
    }

    fn list(
        &self,
        prefix: &BlobPrefix,
        d: Deadline,
    ) -> impl Stream<Item = Result<BlobKey, BlobError>> + Send {
        let tenant = prefix.tenant;
        // The first two bytes are directories. Any further ones narrow the names.
        let directories = prefix
            .digest
            .iter()
            .take(2)
            .map(|byte| format!("{byte:02x}"));
        let path = directories.fold(self.tenant(tenant), |path, part| path.join(part));
        let found = timed(self.clock.clone(), self.store.list(Some(&path)), d);
        found.filter_map(move |found| {
            let key = found.map(|found| {
                let mut sha256 = [0; 32];
                // A name that is no digest is an unfinished local upload.
                hex::decode_to_slice(found.location.filename()?, &mut sha256).ok()?;
                let key = BlobKey { tenant, sha256 };
                sha256.starts_with(&prefix.digest).then_some(key)
            });
            std::future::ready(key.transpose())
        })
    }
}

/// Apply the request's deadline to every item of a stream.
fn timed<'a, T: Send + 'a>(
    clock: impl Clock,
    items: impl Stream<Item = object_store::Result<T>> + Send + 'a,
    d: Deadline,
) -> std::pin::Pin<Box<dyn Stream<Item = Result<T, BlobError>> + Send + 'a>> {
    let items = Box::pin(items);
    Box::pin(stream::try_unfold(items, move |mut items| {
        let clock = clock.clone();
        async move {
            let next = clock.within(d, items.next()).await?;
            let next = next.transpose().map_err(failure)?;
            Ok(next.map(|item| (item, items)))
        }
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Instant, SystemTime};

    use futures_util::future::BoxFuture;
    use object_store::{PutResult, UploadPart};

    use super::*;

    #[derive(Clone, Copy)]
    struct TestClock;

    impl Clock for TestClock {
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

    /// An upload that only notes whether it was aborted.
    #[derive(Debug)]
    struct Upload(Arc<AtomicBool>);

    impl MultipartUpload for Upload {
        fn put_part(&mut self, _: PutPayload) -> UploadPart {
            Box::pin(std::future::ready(Ok(())))
        }
        fn complete<'a, 'b>(&'a mut self) -> BoxFuture<'b, object_store::Result<PutResult>>
        where
            'a: 'b,
            Self: 'b,
        {
            unreachable!("the body never ends")
        }
        fn abort<'a, 'b>(&'a mut self) -> BoxFuture<'b, object_store::Result<()>>
        where
            'a: 'b,
            Self: 'b,
        {
            self.0.store(true, Ordering::Relaxed);
            Box::pin(std::future::ready(Ok(())))
        }
    }

    #[tokio::test]
    async fn an_upload_that_runs_out_of_time_removes_its_parts() {
        let blobs = ObjectBlobs {
            store: Arc::new(object_store::memory::InMemory::new()),
            root: Path::default(),
            clock: TestClock,
        };
        let mut body = Body {
            chunks: Box::pin(stream::pending()),
            buffer: BytesMut::new(),
            missing: 1,
            ended: false,
        };
        let aborted = Arc::new(AtomicBool::new(false));
        let upload = Box::new(Upload(aborted.clone()));
        let d = Deadline(Instant::now() + Duration::from_millis(20));
        let sent = blobs.put_parts(upload, &mut body, d).await;
        assert!(matches!(sent, Err(BlobError::Timeout(_))), "{sent:?}");
        assert!(aborted.load(Ordering::Relaxed));
    }
}
