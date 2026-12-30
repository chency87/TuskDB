//! The outbox that subscribe reads, and the cursors of its consumers.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tuskdb_common::clock::Timeout;
use tuskdb_common::model::{CommitId, CommitRef, Deadline, Name, PrincipalId, Seq, TenantId};

use crate::traits::Operation;

/// One complete serialized change envelope, including commits with no visible changes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ChangeEvent {
    /// Partition key.
    pub tenant: TenantId,
    /// Immutable position in tenant history.
    pub at: CommitRef,
    /// Ordered payload encoded by the application.
    #[serde(with = "tuskdb_common::base64")]
    pub payload: Arc<[u8]>,
}

/// A distinct consumer name scoped by tenant and principal.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ConsumerName(pub Name);

/// Errors that determine whether to retry or rebuild.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FeedError {
    /// Divergent or expired history. Resume from a fresh snapshot.
    #[error("feed truncated, oldest retained sequence is {oldest:?}")]
    Truncated {
        /// Earliest event still retained.
        oldest: Seq,
    },
    /// The request may have taken effect. Retry with identical commit IDs.
    #[error(transparent)]
    Timeout(#[from] Timeout),
    /// Temporary storage or transport failure.
    #[error("feed unavailable")]
    Unavailable,
    /// A stored event or cursor cannot be read. Trying again does not help.
    #[error("stored feed is broken")]
    Broken,
}

/// Source of truth for subscribe.
pub trait OutboxReader: Send + Sync + 'static {
    /// Return at most max events starting at from, inclusive. Report expired positions.
    fn read(
        &self,
        tenant: TenantId,
        from: Seq,
        max: usize,
        d: Deadline,
    ) -> impl Future<Output = Result<Vec<ChangeEvent>, FeedError>> + Send;
    /// Look up the history ID even after the event expires.
    fn commit_id(
        &self,
        tenant: TenantId,
        seq: Seq,
        d: Deadline,
    ) -> impl Future<Output = Result<Option<CommitId>, FeedError>> + Send;
    /// First retained sequence or head plus one when empty.
    fn oldest_retained(
        &self,
        tenant: TenantId,
        d: Deadline,
    ) -> impl Future<Output = Result<Seq, FeedError>> + Send;
    /// Expire events strictly before a position without removing commit history.
    fn prune(
        &self,
        tenant: TenantId,
        before: Seq,
        d: Deadline,
    ) -> impl Future<Output = Result<(), FeedError>> + Send;
}

/// One independent monotonic offset per subscription.
pub trait CursorStore: Send + Sync + 'static {
    /// Read a stored cursor or None before the first acknowledgment.
    fn get(
        &self,
        tenant: TenantId,
        principal: PrincipalId,
        consumer: &ConsumerName,
        d: Deadline,
    ) -> impl Operation<Option<CommitRef>>;
    /// Check the immutable ID against history and advance atomically. A valid older
    /// retry returns the current position. Invalid IDs never change the cursor.
    fn acknowledge(
        &self,
        tenant: TenantId,
        principal: PrincipalId,
        consumer: &ConsumerName,
        at: CommitRef,
        d: Deadline,
    ) -> impl Future<Output = Result<CommitRef, FeedError>> + Send;
}
