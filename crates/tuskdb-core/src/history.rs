//! What every commit does, whichever service decides its content.

use prost::Message;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tuskdb_common::model::TenantId;
use tuskdb_contracts::v1::{self, ErrorKind, Event};
use tuskdb_store::feed::ChangeEvent;
use tuskdb_store::model::{CommitRecord, RowChange};
use tuskdb_store::traits::CommitTx;

use crate::failure::Failure;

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
