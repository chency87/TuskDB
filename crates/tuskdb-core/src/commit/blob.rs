//! Large uploads. The bytes are tied to a session and mean nothing until a commit or a
//! capture names them.

use tuskdb_blob::traits::{BlobError, BlobStore, ByteStream};
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{BlobKey, Deadline, SessionId, UploadId};
use tuskdb_contracts::v1::{ErrorKind, PutBlobResponse, PutBlobStart};
use tuskdb_store::traits::StoreError;

use super::UPLOADERS;
use super::service::{Service, authorize};
use crate::Metadata;
use crate::failure::{Failure, Reply};
use crate::guard::Permit;
use crate::wire::{address, invalid, sha256};

impl<M: Metadata, B: BlobStore, C: Clock, G> Service<M, B, C, G>
where
    G: Fn() -> uuid::Uuid + Send + Sync + 'static,
{
    /// Store the bytes of an upload as they arrive. The answer has the ID by which commits
    /// and captures name them. It stands for the bytes, so only someone who sent all of them
    /// gets it, and they can pass it on.
    ///
    /// # Arguments
    ///
    /// * `permit` - The first frame: a session, and the hash and size of all bytes.
    /// * `body` - The bytes of the other frames.
    /// * `d` - The request's deadline.
    ///
    /// # Errors
    ///
    /// Returns PermissionDenied for a caller whose grants let it neither write nor add
    /// representations, InvalidUpdate if the bytes are not those the first frame named, and
    /// SessionExpired for a session that is over. An upload that fails leaves nothing
    /// readable.
    pub fn put_blob(
        &self,
        permit: Permit<PutBlobStart>,
        body: ByteStream,
        d: Deadline,
    ) -> impl Reply<PutBlobResponse> {
        async move {
            let (caller, start) = permit.into_parts();
            let access = self.store.access(caller.tenant, caller.principal.id, d);
            let access = access.await?;
            let mut uses = UPLOADERS.into_iter();
            if !uses.any(|need| authorize(&caller, access.as_ref(), &[need].into()).is_ok()) {
                return Err(ErrorKind::PermissionDenied.into());
            }
            let key = BlobKey {
                tenant: caller.tenant,
                sha256: sha256(&start.sha256)?,
            };
            let session = start
                .session
                .parse()
                .map_err(|_| ErrorKind::SessionExpired)?;
            let session = self.store.session(&caller, SessionId(session), d).await?;
            let size = start.size;
            let id = UploadId((self.ids)());
            let id = self.store.hold_upload(key, id, session.expires, d).await;
            let id = id.map_err(held)?;
            let stored = self.blobs.put_if_absent(&key, body, size, d).await;
            stored.map_err(|error| match error {
                BlobError::Digest | BlobError::Length => {
                    invalid("the bytes do not have the stated hash and size")
                }
                other => other.into(),
            })?;
            Ok(PutBlobResponse {
                sha256: address(&key.sha256),
                size,
                upload: id.0.to_string(),
            })
        }
    }

    /// Record uploads before their bytes arrive. A record without bytes expires and is
    /// collected. Bytes without a record would never be found again.
    pub(super) async fn hold(
        &self,
        uploads: &[BlobKey],
        until: std::time::SystemTime,
        d: Deadline,
    ) -> Result<(), Failure> {
        let Some(first) = uploads.first() else {
            return Ok(());
        };
        let done = self.store.hold_blobs(first.tenant, uploads, until, d).await;
        done.map_err(held)
    }
}

fn held(error: StoreError) -> Failure {
    match error {
        // The same bytes are being deleted. They can be stored again right after.
        StoreError::MissingBlob => ErrorKind::Overloaded.into(),
        other => other.into(),
    }
}
