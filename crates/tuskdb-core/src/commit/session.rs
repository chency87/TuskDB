//! Sessions: a lease on a base for reads and conflict checks. The store keeps the lease.

use std::time::Duration;

use tuskdb_blob::traits::BlobStore;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{Deadline, Seq, TenantId};
use tuskdb_contracts::v1::{
    CloseSessionRequest, CloseSessionResponse, CommitRef, ErrorKind, OpenSessionRequest,
    OpenSessionResponse, RefreshSessionRequest, RefreshSessionResponse,
};

use super::service::Service;
use crate::Metadata;
use crate::failure::{Failure, Reply};
use crate::guard::Permit;
use crate::wire::{invalid, session, timestamp};

impl<M: Metadata, B: BlobStore, C: Clock, G> Service<M, B, C, G>
where
    G: Fn() -> uuid::Uuid + Send + Sync + 'static,
{
    /// Open a session at the latest commit.
    ///
    /// # Errors
    ///
    /// Returns InvalidUpdate for a lifetime that is absent, not positive or ends after the
    /// year 9999, and PermissionDenied for a caller whose tenant or access was closed.
    pub fn open_session(
        &self,
        permit: Permit<OpenSessionRequest>,
        d: Deadline,
    ) -> impl Reply<OpenSessionResponse> {
        async move {
            let (caller, request) = permit.into_parts();
            let ttl = request.ttl.and_then(|ttl| Duration::try_from(ttl).ok());
            let ttl = ttl.filter(|ttl| !ttl.is_zero()).ok_or_else(|| {
                Failure::from(ErrorKind::InvalidUpdate).hint("ttl must be a positive duration")
            })?;
            let end = self.clock.wall_time().checked_add(ttl);
            if end.is_none_or(|end| timestamp(end).is_err()) {
                return Err(invalid("the session would end after the year 9999"));
            }
            let row = self.store.open_session(&caller, ttl, d).await?;
            Ok(OpenSessionResponse {
                session: row.id.0.to_string(),
                base: self.base_of(caller.tenant, row.base, d).await?,
                expires_at: Some(timestamp(row.expires)?),
            })
        }
    }

    /// Move a session to the latest commit.
    ///
    /// # Errors
    ///
    /// Returns SessionExpired for a closed or expired session.
    pub fn refresh_session(
        &self,
        permit: Permit<RefreshSessionRequest>,
        d: Deadline,
    ) -> impl Reply<RefreshSessionResponse> {
        async move {
            let (caller, request) = permit.into_parts();
            let id = session(&request.session)?;
            let row = self.store.refresh_session(&caller, id, d).await?;
            let base = self.base_of(caller.tenant, row.base, d).await?;
            Ok(RefreshSessionResponse { base })
        }
    }

    /// Close a session. Closing it again changes nothing.
    ///
    /// # Errors
    ///
    /// Returns PermissionDenied for another caller's session.
    pub fn close_session(
        &self,
        permit: Permit<CloseSessionRequest>,
        d: Deadline,
    ) -> impl Reply<CloseSessionResponse> {
        async move {
            let (caller, request) = permit.into_parts();
            let id = session(&request.session)?;
            self.store.close_session(&caller, id, d).await?;
            Ok(CloseSessionResponse {})
        }
    }

    /// Name a base by its commit. A tenant without commits has none.
    async fn base_of(
        &self,
        tenant: TenantId,
        seq: Seq,
        d: Deadline,
    ) -> Result<Option<CommitRef>, Failure> {
        let id = self.store.commit_id(tenant, seq, d).await?;
        Ok(id.map(|id| CommitRef {
            seq: seq.0,
            id: id.0.to_string(),
        }))
    }
}
