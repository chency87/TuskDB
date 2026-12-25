//! What every commit does, whichever service decides its content.

use prost::Message;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tuskdb_common::model::{
    Caller, CommitId, CommitRef, Deadline, Name, PrincipalId, Seq, TenantId,
};
use tuskdb_contracts::v1::{self, ErrorKind, Event};
use tuskdb_security::policy::Access;
use tuskdb_store::feed::ChangeEvent;
use tuskdb_store::model::{CommitRecord, IdempotencyKey, RowChange, StoredOutcome};
use tuskdb_store::traits::{CommitTx, MetadataStore};
use uuid::Uuid;

use crate::failure::Failure;
use crate::wire::invalid;

/// How often a commit starts over because the catalog changed while it prepared.
pub(crate) const ATTEMPTS: usize = 3;

/// Digest of a request whose idempotency key was taken out. Fields are sorted, so equal
/// requests agree although a map has no fixed order on the wire.
pub(crate) fn digest(operation: &str, request: &impl Serialize) -> Result<[u8; 32], Failure> {
    let mut fields = serde_json::to_value(request)
        .map_err(|error| Failure::from(ErrorKind::InvalidUpdate).hint(error.to_string()))?;
    fields.sort_all_objects();
    let mut hash = Sha256::new_with_prefix(operation);
    hash.update([0]);
    hash.update(fields.to_string());
    Ok(hash.finalize().into())
}

/// Read the idempotency key of a request.
pub(crate) fn key(requester: PrincipalId, text: String) -> Result<IdempotencyKey, Failure> {
    let name = Name::new(text).map_err(|error| invalid(format!("an idempotency_key {error}")))?;
    Ok(IdempotencyKey { requester, name })
}

/// Return the outcome stored under a key, if there is one. It answers only the request that
/// it was stored for.
pub(crate) fn same(
    stored: Option<StoredOutcome>,
    hash: &[u8; 32],
) -> Result<Option<StoredOutcome>, Failure> {
    match stored {
        Some(outcome) if outcome.request_hash != *hash => {
            Err(ErrorKind::IdempotencyMismatch.into())
        }
        stored => Ok(stored),
    }
}

/// A transaction that holds its tenant's lock.
pub(crate) struct Entered<T> {
    pub tx: T,
    pub head: Seq,
    /// The caller's access, which allows the request.
    pub access: Option<Access>,
    /// Outcome of an earlier copy of the request.
    pub prior: Option<StoredOutcome>,
}

/// Take the lock of the caller's tenant, check the caller's access as it is now, and only
/// then look for an earlier copy of the request. A caller who lost the permission learns
/// nothing of its result.
pub(crate) async fn enter<M: MetadataStore>(
    store: &M,
    caller: &Caller,
    (key, hash): (&IdempotencyKey, &[u8; 32]),
    authorize: impl FnOnce(&Caller, Option<&Access>) -> Result<(), Failure> + Send,
    d: Deadline,
) -> Result<Entered<M::Tx>, Failure> {
    let mut tx = store.begin(caller.tenant, d).await?;
    let head = tx.lock_head().await?;
    let access = tx.access(caller.principal.id, Some(caller.credential));
    let access = access.await?;
    authorize(caller, access.as_ref())?;
    let prior = same(tx.prior_outcome(key).await?, hash)?;
    Ok(Entered {
        tx,
        head,
        access,
        prior,
    })
}

/// The position after the head, for a commit with a new ID.
pub(crate) fn next(head: Seq, id: Uuid) -> Result<CommitRef, Failure> {
    Ok(CommitRef {
        seq: Seq(head.0.checked_add(1).ok_or(ErrorKind::Internal)?),
        id: CommitId(id),
    })
}

/// Write a commit with its rows and its one event, up to but not including publication.
pub(crate) async fn stage(
    tx: &mut impl CommitTx,
    tenant: TenantId,
    record: &CommitRecord,
    changes: &[RowChange],
    events: Vec<Event>,
) -> Result<(), Failure> {
    let at = record.outcome.commit.ok_or(ErrorKind::Internal)?;
    let event = v1::SubscribeResponse {
        tenant_id: tenant.0.to_string(),
        seq: at.seq.0,
        commit_id: at.id.0.to_string(),
        events,
    };
    tx.put_commit(record).await?;
    tx.write(at.seq, changes).await?;
    let event = ChangeEvent {
        tenant,
        at,
        payload: event.encode_to_vec().into(),
    };
    tx.append_outbox(&event).await?;
    tx.advance_head(at.seq).await?;
    Ok(())
}
