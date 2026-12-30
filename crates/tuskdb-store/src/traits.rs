//! Applications are generic over only the ports they consume. All waits use an
//! absolute deadline. A transaction inherits its deadline from [MetadataStore::begin].

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde_json::Value;
use thiserror::Error;
use tuskdb_common::clock::Timeout;
use tuskdb_common::model::{
    BlobKey, Caller, CommitId, CommitRef, ConflictKey, CredentialId, Deadline, EntryId, Name,
    PrincipalId, RelationType, Seq, SessionId, Snapshot, TenantId, UploadId,
};
use tuskdb_common::query::EntryQuery;
use tuskdb_security::policy::{Access, Denied};

use crate::feed::ChangeEvent;
use crate::model::{
    AnchorInput, AnchorScope, Catalog, CatalogVersion, Citation, CommitRecord, ComparisonKey,
    CountedValue, Described, EntryRef, FieldName, IdempotencyKey, Listing, Page, PageRequest,
    Relation, Representation, RepresentationKey, Resolved, Revision, RowChange, RowKey, SessionRow,
    StoredOutcome, Tenant, Texts, VersionedRow,
};

/// Failures exposed to services independently of backend technology.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum StoreError {
    /// The database cannot be reached or did not accept the work in time.
    #[error("metadata provider unavailable")]
    Unavailable,
    /// The operation ran out of time.
    #[error(transparent)]
    Timeout(#[from] Timeout),
    /// A row or transaction invariant failed.
    #[error("metadata constraint violation")]
    Constraint,
    /// Retry under the lock and compare principal and request hash.
    #[error("idempotency key already recorded")]
    DuplicateRequest,
    /// Missing, expired or closed session.
    #[error("session expired")]
    SessionExpired,
    /// A caller cannot access this scope.
    #[error("access denied")]
    Denied,
    /// Historical position or catalog revision is absent.
    #[error("unknown history position")]
    NotFound,
    /// A referenced blob has no eligible record.
    #[error("blob missing or being collected")]
    MissingBlob,
    /// The caller sent a malformed read, such as a zero page size or an invalid name.
    #[error("invalid query")]
    InvalidQuery,
    /// The provider has no execution path for this selection or field.
    #[error("unsupported query selection or field")]
    UnsupportedQuery,
}

/// A sendable operation, avoiding heap allocation for statically dispatched providers.
pub trait Operation<T>: Future<Output = Result<T, StoreError>> + Send {}
impl<T, F: Future<Output = Result<T, StoreError>> + Send> Operation<T> for F {}

impl From<Denied> for StoreError {
    fn from(_: Denied) -> Self {
        Self::Denied
    }
}

/// Writer port. Session operations verify the entire owner tuple, including credential.
///
/// The application owns the transaction. For example, check an uncertain write
/// under the same lock used to publish a new outcome.
///
/// ```
/// use tuskdb_common::model::{Deadline, TenantId};
/// use tuskdb_store::model::{IdempotencyKey, StoredOutcome};
/// use tuskdb_store::traits::{CommitTx, MetadataStore, StoreError};
///
/// async fn retry(store: &impl MetadataStore, tenant: TenantId, key: &IdempotencyKey,
///                deadline: Deadline) -> Result<Option<StoredOutcome>, StoreError> {
///     let mut tx = store.begin(tenant, deadline).await?;
///     tx.lock_head().await?;
///     // The application still has to compare requester and request hash before replay.
///     tx.prior_outcome(key).await
/// }
/// ```
pub trait MetadataStore: Send + Sync + 'static {
    /// Owned transaction which rolls back on drop.
    type Tx: CommitTx;
    /// Start a tenant transaction. Acquire serialization through lock_head.
    fn begin(&self, tenant: TenantId, d: Deadline) -> impl Operation<Self::Tx>;
    /// Look up an acknowledged outcome, including a no-op, before staging.
    fn prior_outcome(
        &self,
        tenant: TenantId,
        key: &IdempotencyKey,
        d: Deadline,
    ) -> impl Operation<Option<StoredOutcome>>;
    /// Find a commit of this tenant's history by its immutable ID.
    fn find_commit(
        &self,
        tenant: TenantId,
        id: CommitId,
        d: Deadline,
    ) -> impl Operation<Option<CommitRef>>;
    /// Allocate a fresh lease at head, and remove a few expired ones of the tenant. Reject
    /// zero or unrepresentable lifetimes, and a caller whose tenant is not active or whose
    /// access was withdrawn.
    fn open_session(
        &self,
        caller: &Caller,
        ttl: Duration,
        d: Deadline,
    ) -> impl Operation<SessionRow>;
    /// Validate the lease without moving its base.
    fn session(&self, caller: &Caller, id: SessionId, d: Deadline) -> impl Operation<SessionRow>;
    /// Move a live lease to head. Never revive a closed or expired lease.
    fn refresh_session(
        &self,
        caller: &Caller,
        id: SessionId,
        d: Deadline,
    ) -> impl Operation<SessionRow>;
    /// Remove a lease for its owner. One that is not there counts as closed.
    fn close_session(&self, caller: &Caller, id: SessionId, d: Deadline) -> impl Operation<()>;
    /// Record uploads, or extend their holds, all or none. MissingBlob means that a
    /// deletion of one has started.
    fn hold_blobs(
        &self,
        tenant: TenantId,
        uploads: &[BlobKey],
        until: SystemTime,
        d: Deadline,
    ) -> impl Operation<()>;
    /// Record one upload like [MetadataStore::hold_blobs] and return the ID that names its
    /// bytes in requests: `id`, or the one that the same bytes already have.
    fn hold_upload(
        &self,
        key: BlobKey,
        id: UploadId,
        until: SystemTime,
        d: Deadline,
    ) -> impl Operation<UploadId>;
    /// Find the bytes that each upload ID names in this tenant.
    fn uploads(
        &self,
        tenant: TenantId,
        ids: &[UploadId],
        d: Deadline,
    ) -> impl Operation<Vec<Option<BlobKey>>>;
    /// Claim an expired pending or a retired object for deletion, for `lease`. A claim is exclusive until its lease lapses; then any collector, in any
    /// process, may claim the object again to finish an abandoned deletion.
    fn claim_blob(&self, key: BlobKey, lease: Duration, d: Deadline) -> impl Operation<bool>;
    /// Forget a claimed record after physical deletion. Reject an unclaimed key.
    fn finish_delete(&self, key: BlobKey, d: Deadline) -> impl Operation<()>;
}

/// A single commit or a single unchanged result. An invalid sequence or incomplete
/// transaction must fail without publication. Drop the transaction on any error.
pub trait CommitTx: Send + Sized {
    /// Serialize this tenant until commit or drop, returning the last published sequence.
    fn lock_head(&mut self) -> impl Operation<Seq>;
    /// Check both outcome namespaces again under serialization.
    fn prior_outcome(&mut self, key: &IdempotencyKey) -> impl Operation<Option<StoredOutcome>>;
    /// Stage an unchanged result without history or an event.
    fn record_noop(&mut self, outcome: &StoredOutcome) -> impl Operation<()>;
    /// Hold the live lease against refresh and close until the transaction finishes.
    fn lock_session(&mut self, caller: &Caller, id: SessionId) -> impl Operation<SessionRow>;
    /// Return the latest conflicting sequence per key after base. Only the own commits
    /// in the writer's snapshot are excluded; any other commit, including an unseen
    /// commit of the same session, conflicts.
    fn changed_after(
        &mut self,
        keys: &[ConflictKey],
        base: Seq,
        seen_own: &[Seq],
    ) -> impl Operation<Vec<(ConflictKey, Seq)>>;
    /// Read present rows in request order.
    fn current(&mut self, keys: &[RowKey]) -> impl Operation<Vec<VersionedRow>>;
    /// List the entry's live citations in block and anchor order, whether or not a caller
    /// could read their sources. The cost grows with these citations alone, not with their
    /// earlier versions or with removed ones.
    fn citations(&mut self, entry: EntryId) -> impl Operation<Vec<Citation>>;
    /// Return the newest revision of each source that has one, in request order.
    fn latest_revisions(&mut self, sources: &[EntryId]) -> impl Operation<Vec<Revision>>;
    /// Find the live relation of a type between two ends, given in stored order. The cost
    /// does not depend on how many other relations either end has.
    fn relation_between(
        &mut self,
        kind: &RelationType,
        from: EntryId,
        to: EntryId,
    ) -> impl Operation<Option<Relation>>;
    /// Return which of these entries were erased. Such an entry accepts no write and its
    /// passages no citation.
    fn erased(&mut self, entries: &[EntryId]) -> impl Operation<Vec<EntryId>>;
    /// Check the shared slug and alias namespace.
    fn name_owner(&mut self, name: &Name) -> impl Operation<Option<EntryId>>;
    /// Fetch a historical change set for revert. Reject missing commits.
    fn changes_of(&mut self, seq: Seq) -> impl Operation<Vec<RowChange>>;
    /// Return the record that a commit was published with. Reject missing commits.
    fn record_of(&mut self, seq: Seq) -> impl Operation<CommitRecord>;
    /// Read a principal's account under the lock, with one of its credentials if that is
    /// asked for, to recheck authorization. A tenant that is not active has none.
    fn access(
        &mut self,
        principal: PrincipalId,
        credential: Option<CredentialId>,
    ) -> impl Operation<Option<Access>>;
    /// Read this transaction's own tenant from the operator's list. The state can change as
    /// soon as it was read, because the list is under the operator's lock.
    fn listed(&mut self) -> impl Operation<Option<Tenant>>;
    /// Read a tenant from the operator's list, in a transaction of the operator.
    fn tenant(&mut self, id: TenantId) -> impl Operation<Option<Tenant>>;
    /// Find a tenant in the operator's list by its name. One that is being deleted has none.
    fn tenant_named(&mut self, name: &Name) -> impl Operation<Option<TenantId>>;
    /// Return whether an entry, live or deleted, has this current label.
    fn label_used(&mut self, label: &Name) -> impl Operation<bool>;
    /// Read the locked catalog version.
    fn catalog_version(&mut self) -> impl Operation<CatalogVersion>;
    /// Reserve eligible addresses against collection until publication or drop.
    fn reserve_blobs(&mut self, keys: &[BlobKey]) -> impl Operation<()>;
    /// Stage a unique retry outcome and its immutable commit record.
    fn put_commit(&mut self, record: &CommitRecord) -> impl Operation<()>;
    /// Apply a collapsed batch to the private transaction. Reject duplicate final keys.
    fn write(&mut self, seq: Seq, changes: &[RowChange]) -> impl Operation<()>;
    /// Stage exactly one matching event for this commit.
    fn append_outbox(&mut self, event: &ChangeEvent) -> impl Operation<()>;
    /// Advance by exactly one sequence after staging the event.
    fn advance_head(&mut self, seq: Seq) -> impl Operation<()>;
    /// Publish all changes atomically or fail. A lost acknowledgement is retried by key.
    fn commit(self) -> impl Operation<()>;
}

/// Current control-plane reads, independent of the data snapshot.
pub trait CatalogStore: Send + Sync + 'static {
    /// Return a current primary-consistent image or fail closed.
    fn catalog(&self, tenant: TenantId, d: Deadline) -> impl Operation<Arc<Catalog>>;
}

/// A pinned data selection and the identity whose current access must be checked on each page.
#[derive(Clone, Copy, Debug)]
pub struct Read<'a> {
    /// Resolved base and frozen session overlay.
    pub snapshot: &'a Snapshot,
    /// Authenticated caller.
    pub caller: &'a Caller,
}

/// Read-only snapshot port. Missing or hidden entries are indistinguishable.
/// A stale provider must fail closed when it cannot establish current access.
pub trait SnapshotStore: Send + Sync + 'static {
    /// Latest complete commit or None for an empty tenant.
    fn applied_head(&self, tenant: TenantId, d: Deadline) -> impl Operation<Option<CommitRef>>;
    /// Ordered writes by this session strictly after the supplied base.
    fn own_commits(
        &self,
        tenant: TenantId,
        session: SessionId,
        after: Seq,
        d: Deadline,
    ) -> impl Operation<Vec<Seq>>;
    /// Follow names and redirects at the selected snapshot. A hidden entry on the way ends
    /// the search.
    fn resolve(
        &self,
        read: Read<'_>,
        entry: &EntryRef,
        d: Deadline,
    ) -> impl Operation<Option<Resolved>>;
    /// Return a visible entry with the map and body of the same version.
    fn entry(
        &self,
        read: Read<'_>,
        id: EntryId,
        d: Deadline,
    ) -> impl Operation<Option<VersionedRow>>;
    /// Enumerate visible rows in key order, checking both endpoints of each edge.
    fn export(
        &self,
        read: Read<'_>,
        page: PageRequest<RowKey>,
        d: Deadline,
    ) -> impl Operation<Page<VersionedRow, RowKey>>;
    /// List visible rows of one kind in key order, or as the listing says. A relation or a
    /// citation is visible if both of its ends are.
    fn list(
        &self,
        read: Read<'_>,
        listing: &Listing,
        page: PageRequest<RowKey>,
        d: Deadline,
    ) -> impl Operation<Page<VersionedRow, RowKey>>;
    /// Describe commits in the given order. Skip those that the snapshot does not see.
    fn describe(
        &self,
        read: Read<'_>,
        commits: &[Seq],
        d: Deadline,
    ) -> impl Operation<Vec<Described>>;
    /// List the representations of one source revision in key order. Returns None for a
    /// revision that is missing, or whose source is hidden or erased.
    fn representations(
        &self,
        read: Read<'_>,
        texts: Texts,
        page: PageRequest<RepresentationKey>,
        d: Deadline,
    ) -> impl Operation<Option<Page<Representation, RepresentationKey>>>;
    /// Find comparisons that `matcher` has not made by this snapshot: an anchor, a later
    /// revision of its source, and a representation of that revision. Hidden and erased
    /// sources are skipped. Pages are ordered by anchor, revision and representation.
    fn anchor_inputs(
        &self,
        read: Read<'_>,
        scope: &AnchorScope,
        matcher: &Name,
        page: PageRequest<ComparisonKey>,
        d: Deadline,
    ) -> impl Operation<Page<AnchorInput, ComparisonKey>>;
    /// Run ordered selection steps and return matching members in slug order. For children
    /// that are grouped, return only the members without a value to group them by.
    /// Return UnsupportedQuery for an unimplemented field or another result shape.
    fn run(
        &self,
        read: Read<'_>,
        query: &EntryQuery<'_>,
        page: PageRequest<Name>,
        d: Deadline,
    ) -> impl Operation<Page<VersionedRow, Name>>;
    /// Count the members of a selection by the values of the field that the query names, or
    /// that its children are grouped by: booleans, then numbers, then strings. A value that
    /// the caller may not see is left out. The cost grows with the selection, not the page.
    fn values(
        &self,
        read: Read<'_>,
        query: &EntryQuery<'_>,
        page: PageRequest<Value>,
        d: Deadline,
    ) -> impl Operation<Page<CountedValue, Value>>;
    /// List the fields by which one more step can narrow or leave a selection. The cost
    /// grows with the selection, not the page.
    fn fields(
        &self,
        read: Read<'_>,
        query: &EntryQuery<'_>,
        page: PageRequest<FieldName>,
        d: Deadline,
    ) -> impl Operation<Page<FieldName, FieldName>>;
    /// List the commits that wrote the entry, its names, its relations at either end, its
    /// citations or its revisions, newest first. Skip a commit that only joined it to an
    /// entry that is hidden.
    fn entry_history(
        &self,
        read: Read<'_>,
        id: EntryId,
        page: PageRequest<Seq>,
        d: Deadline,
    ) -> impl Operation<Page<CommitRef, Seq>>;
}
