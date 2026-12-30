# TuskDB: internal interfaces and interactions

Dec 22, 2026 · @Boss · Version 5.0, draft

**Scope.** This document describes the full design. Version 1 is scaffold steps 1 to 13, on SQLite by default, without the items the design overview lists as later (Version 1 and later), among them rejected submissions, put-block, remove-block, split, per-blob keys and the S3 gateway.

The other documents fix what TuskDB is (design overview), how it is split (system architecture), what each part contains (components and modules), what it stores (data design) and what clients call (interface specification). This one fixes how the parts work together at run time: who calls whom, over what, with which trait, inside which transaction, and what each failure becomes. It is the last document needed before the code scaffold, and section 9 gives the order in which to build it.

## 1. Purpose and scope

| Question | Where it is answered |
| --- | --- |
| How the components talk | Section 2 |
| Which crate depends on which, edge by edge | Section 3 |
| The Rust traits between modules and stores, with methods and errors | Section 4 |
| Which module owns each transaction and lock | Section 5 |
| The call chain of each system workflow, W1 to W8 of the test design | Section 6 |
| Async model, deadlines, cancellation and backpressure | Section 7 |
| How internal errors become the interface specification’s error kinds | Section 8 |
| How each kind of change becomes an addition, and how the contracts grow | Section 11 |

Three rules hold throughout, each already stated elsewhere and made concrete here:

1. **One writer per table.** The commit engine writes knowledge, sources and the operations tables it owns; the control plane writes the control tables; both record it in the tenant’s one history; the feed publisher writes only feed cursors, which no commit reads. Every other unit reads the database or calls one of them.
2. **No cycle.** The commit engine calls no other unit, and no unit it serves is called back by it; the query service and the feed publisher call only stores.
3. **Contracts between units.** Use the public operations in document 05 or one of the two service-only RPCs in section 2. Only the re-anchoring worker calls `ListAnchorInputs` and `CommitAnchorStatus`.

## 2. How the components talk

TuskDB is one process. This document calls each component a unit: a set of modules that others reach only through its contract. The picture shows every call between units; store access follows in the table under it.

![The commit engine calls no other unit; every arrow that touches it points in](images/06-deployment-units.png)

*units · calls between components, stores left out*

Arrows point from caller to callee. Extractors in the upper layer are clients: they call the commit engine and the query service like any writer.

**Decisions.**

| Decision | Instead of | Why |
| --- | --- | --- |
| Units call each other in process, through the public operations of a service, each of which takes a permit | Reaching into another unit’s modules | Each unit keeps one entrance, and Rust visibility checks its boundary |
| The control plane commits its own changes, with the same shared steps as the commit engine: lock the head, check the retry key, the caller’s rights and the catalog version, then write the rows, the commit and its one event | A private call that has the commit engine write for it | Both are modules of one program over one store, so a call between them would only repeat the checks. The head lock keeps every catalog change ordered with the commits it governs |
| The query service reads the metadata database directly. Only search, vector and graph projections are built from the feed | Rebuilding the tables from the feed in a separate read store | Versioned rows already give an exact snapshot at any commit; a second copy built from the feed would be a second database to keep correct |
| Units read the catalog (schemas, relation types, labels, settings) from the control tables through `CatalogStore`, always the current version, and read a caller’s grants as they are now. A commit checks under the head lock that the version has not moved | A push channel from the control plane | The feed already delivers every change in order; one mechanism fewer |
| Re-anchoring is a feed consumer: it reads source.revised, representation.ready and anchor.created events from its cursor and uses the private query `ListAnchorInputs` and sends statuses to the commit engine through one private operation, CommitAnchorStatus in tuskdb.internal.v1, accepted only from process:re-anchor | Job rows created in the commit transaction and leased to workers | The feed orders changes and a snapshot scan recovers work after truncation, so no job table, lease or queue is needed. TuskDB schedules no other work: it processes no raw file |

**Current access.** Every read checks credentials, grants, labels, erasure, redaction and session state as they are now, in the same transaction as the data. Use the historical predicate only for the requested data. Recheck before each streamed page or feed batch. If the check cannot complete, fail closed.

**Unit to store access.**

| Unit | Metadata database | Object storage | Other |
| --- | --- | --- | --- |
| Commit engine | Read and write | put, get, head, delete | Key store, only where per-blob keys are on |
| Query service | Read | get | Projections, read; key store, only where per-blob keys are on |
| Feed publisher | Reads the outbox; writes feed cursors | — | — |
| Re-anchoring worker | None: it reads through the query service and writes through the commit engine | None | — |
| Projection builders | None: they read through the query service | get | Their own projection store; key store, only where per-blob keys are on |
| Control plane | Read; writes control tables with their commits | — | — |
| Adapters | None | None | — |

## 3. Crate dependency graph

Section 7 of the components document says which modules may depend on which. These are the crates and their allowed edges, checked by [check-workspace.py](../tools/check-workspace.py).

| Crate | May depend on |
| --- | --- |
| tuskdb-contracts, tuskdb-common | No other crate of the workspace |
| tuskdb-security | tuskdb-common |
| tuskdb-store, tuskdb-blob | tuskdb-common, tuskdb-security |
| tuskdb (client library, step 8) | tuskdb-contracts |
| tuskdb-files | tuskdb-common, tuskdb-contracts. It takes the limits, field names and slug rule of an entry query from tuskdb-common, so a path and a structured query obey one set of rules |
| tuskdb-core | tuskdb-common, tuskdb-security, tuskdb-store, tuskdb-blob, tuskdb-contracts. It uses only traits of the store and blob crates and selects no driver |
| tuskdb-server (step 8) | All of the above. The only product crate that selects drivers and backends |
| tuskdb-fuse (step 13) | tuskdb-contracts, tuskdb, tuskdb-files, and tuskdb-common through it |
| tuskdb-sim | tuskdb-common, tuskdb-security, tuskdb-core, tuskdb-store, tuskdb-blob, tuskdb-files, tuskdb-contracts. Selects drivers and backends for tests |

Application code is generic over its traits and the server picks the concrete types, so dispatch is static and a driver is chosen at compile time by a Cargo feature. Names such as commit-domain, commit-app and query-api in this document are modules of tuskdb-core, one per layer and component.

## 4. Internal traits

These are the seams the scaffold is built around. Every method that can wait takes a `Deadline`, or runs inside a transaction that was begun with one, and returns its own error type; no trait exposes a connection, a pool or a SQL string. These Rust excerpts use `async fn` as shorthand. Where the caller needs a `Send` future, declare the return bound explicitly as `impl Future<Output = …> + Send`. Application code is generic over the traits.

**Implemented ports.** The code holds the [store](../crates/tuskdb-store/src/traits.rs), [feed](../crates/tuskdb-store/src/feed.rs), [authentication](../crates/tuskdb-security/src/auth.rs) and [blob](../crates/tuskdb-blob/src/traits.rs) ports. The excerpts below describe the full pipeline.

**Value types (common-model).** Shared by every trait below.

```rust
pub struct TenantId(Uuid);      pub struct EntryId(Uuid);      pub struct SessionId(Uuid);
pub struct CommitRef { seq: Seq, id: CommitId }
pub struct Seq(u64);            // gap-free per tenant
pub struct BlobKey { tenant: TenantId, sha256: [u8; 32] }
pub struct BlockRange { id: BlockId, start: u64, end: u64 } // UTF-8 bytes, end exclusive
pub struct MappedBlock { range: BlockRange, text_hash: [u8; 32] } // computed by common-blocks
pub struct Deadline(Instant);   // remaining() is passed to every store call
pub struct Principal { id: PrincipalId, kind: PrincipalKind, scopes: Scopes }
pub struct Caller { tenant: TenantId, credential: CredentialId, principal: Principal }
/// What a read sees: rows visible at `base`, plus rows written by `own` commits.
pub struct Snapshot { tenant: TenantId, base: Seq, own: Vec<Seq> }
/// What the write-conflict check compares (data design, section 6.1).
pub enum ConflictKey { Entry(EntryId), Relation(RelationId), RelationEnds(RelationType, EntryId, EntryId), Name(Name), Block(EntryId, BlockId) }
```

The authenticator derives `Caller` from the credential. Session ownership includes the tenant, principal and credential ID. No request supplies the caller’s identity in any other way. The store’s `EntryRef` distinguishes an ID from a name, as the wire type does.

A row is visible in a snapshot when it was opened at or before `base` or by one of `own`, and not closed at or before `base` or by one of `own`. That rule is the whole of “a session reads its base plus its own commits”, and it is one predicate in SQL.

**commit-traits.** The commit engine’s only path to the database; the block is an excerpt, and the methods for blob records and blob collection follow the same shape. A transaction is a value the pipeline owns; dropping it rolls back.

```rust
pub trait MetadataStore: Send + Sync + 'static {
    type Tx: CommitTx;
    async fn begin(&self, tenant: TenantId, d: Deadline) -> Result<Self::Tx, StoreError>;
    async fn prior_outcome(&self, tenant: TenantId, key: &IdempotencyKey, d: Deadline)  // the key names its requester
        -> Result<Option<StoredOutcome>, StoreError>;
    async fn find_commit(&self, tenant: TenantId, id: CommitId, d: Deadline) -> Result<Option<CommitRef>, StoreError>;  // a base or precondition named by ID
    async fn hold_blobs(&self, tenant: TenantId, uploads: &[BlobKey], until: SystemTime, d: Deadline) -> Result<(), StoreError>;  // one write for a whole request
    async fn hold_upload(&self, key: BlobKey, id: UploadId, until: SystemTime, d: Deadline) -> Result<UploadId, StoreError>;  // the ID the bytes already have, else `id`
    async fn uploads(&self, tenant: TenantId, ids: &[UploadId], d: Deadline) -> Result<Vec<Option<BlobKey>>, StoreError>;
    async fn open_session(&self, caller: &Caller, ttl: Duration, d: Deadline) -> Result<SessionRow, StoreError>;
    async fn refresh_session(&self, caller: &Caller, s: SessionId, d: Deadline) -> Result<SessionRow, StoreError>;
    async fn close_session(&self, caller: &Caller, s: SessionId, d: Deadline) -> Result<(), StoreError>;
    async fn save_rejection(&self, tenant: TenantId, r: &RejectionRecord, d: Deadline)
        -> Result<RejectionId, StoreError>;                          // later: own short transaction, after the rollback
}

pub trait CommitTx: Send {
    async fn lock_head(&mut self) -> Result<Seq, StoreError>;          // held until commit or drop
    async fn prior_outcome(&mut self, key: &IdempotencyKey) -> Result<Option<StoredOutcome>, StoreError>;
    async fn record_noop(&mut self, outcome: &StoredOutcome) -> Result<(), StoreError>;
    async fn lock_session(&mut self, caller: &Caller, s: SessionId) -> Result<SessionRow, StoreError>;
    async fn changed_after(&mut self, keys: &[ConflictKey], base: Seq, seen_own: &[Seq])
        -> Result<Vec<(ConflictKey, Seq)>, StoreError>;   // the write-conflict check; seen_own: own commits in the writer's snapshot
    async fn current(&mut self, keys: &[RowKey]) -> Result<Vec<VersionedRow>, StoreError>;
    async fn citations(&mut self, entry: EntryId) -> Result<Vec<Citation>, StoreError>;  // live edges, for the hash comparison of step 8
    async fn latest_revisions(&mut self, sources: &[EntryId]) -> Result<Vec<Revision>, StoreError>;      // for capture
    async fn relation_between(&mut self, kind: &RelationType, from: EntryId, to: EntryId)
        -> Result<Option<Relation>, StoreError>;          // add-relation answers relation_exists with it
    async fn erased(&mut self, entries: &[EntryId]) -> Result<Vec<EntryId>, StoreError>;  // refuses a write or a citation
    async fn name_owner(&mut self, name: &Name) -> Result<Option<EntryId>, StoreError>;
    async fn changes_of(&mut self, seq: Seq) -> Result<Vec<RowChange>, StoreError>;    // for revert
    async fn record_of(&mut self, seq: Seq) -> Result<CommitRecord, StoreError>;       // answers a retried catalog change
    async fn access(&mut self, principal: PrincipalId, credential: Option<CredentialId>)
        -> Result<Option<Access>, StoreError>;  // current grants and that credential, rechecked under the lock
    async fn catalog_version(&mut self) -> Result<CatalogVersion, StoreError>;
    async fn write(&mut self, seq: Seq, changes: &[RowChange]) -> Result<(), StoreError>;
    async fn put_commit(&mut self, c: &CommitRecord) -> Result<(), StoreError>;  // base_seq, seen own commits, catalog version, message, time
    async fn append_outbox(&mut self, e: &ChangeEvent) -> Result<(), StoreError>;
    async fn advance_head(&mut self, seq: Seq) -> Result<(), StoreError>;
    async fn commit(self) -> Result<(), StoreError>;                    // durable when Ok
}
```

`StoredOutcome` contains the requester, canonical request hash, optional commit reference, the base the request was checked against and ordered result IDs and flags. Both lookups check `hist.commits` and `hist.write_noops`. The transaction lookup runs after taking the head lock. Record committed results through `put_commit`.

A tenant’s commits run one at a time, one `CommitTx` per commit. Group commit, several commits sharing one head lock and one flush, is deferred: the expected load is far below a tenant’s ceiling. If measurements ever show a tenant near it, group commit can be added inside the PostgreSQL driver, below this trait, without changing the pipeline.

**blob-trait, keys-trait, auth-trait.** Backend traits. The shared stages of the components document (hashing, encryption with the blob’s key where per-blob keys are on, tenant prefix) wrap a `BlobStore` and are themselves a `BlobStore`, so applications see one trait.

```rust
pub trait BlobStore: Send + Sync + 'static {
    fn capabilities(&self) -> BlobCaps;                       // exact bytes, atomic put, read-after-write; range reads, size limit
    async fn put_if_absent(&self, key: &BlobKey, body: ByteStream, len: u64, d: Deadline) -> Result<PutOutcome, BlobError>;
    async fn get(&self, key: &BlobKey, range: Option<Range<u64>>, d: Deadline) -> Result<ByteStream, BlobError>;
    async fn head(&self, key: &BlobKey, d: Deadline) -> Result<Option<u64>, BlobError>;
    async fn delete(&self, key: &BlobKey, d: Deadline) -> Result<(), BlobError>;
    fn list(&self, prefix: &BlobPrefix, d: Deadline) -> impl Stream<Item = Result<BlobKey, BlobError>> + Send;
}
// later, only where a deployment turns per-blob keys on; no code yet
pub trait KeyManager: Send + Sync + 'static {
    async fn data_key(&self, key: &BlobKey, d: Deadline) -> Result<DataKey, KeyError>;  // created on first use
    async fn destroy(&self, key: &BlobKey, d: Deadline) -> Result<(), KeyError>;
}
/// The one lookup an API key needs; the metadata store implements it.
pub trait AccessReader: Send + Sync + 'static {
    async fn access(&self, tenant: TenantId, principal: PrincipalId, credential: CredentialId, d: Deadline)
        -> Result<Option<Access>, AuthError>;
}
pub trait Authenticator: Send + Sync + 'static {
    async fn verify(&self, credential: &Credential, d: Deadline) -> Result<Caller, AuthError>;
}
```

**query-traits and projection-trait.** The read side. A projection backend will implement both of its traits against projection-trait alone. The projection traits come with search in step 12 and have no code yet.

```rust
/// A snapshot and the caller whose current access filters it, inside the query.
pub struct Read<'a> { snapshot: &'a Snapshot, caller: &'a Caller }
pub trait SnapshotStore: Send + Sync + 'static {
    async fn applied_head(&self, tenant: TenantId, d: Deadline) -> Result<Option<CommitRef>, StoreError>;
    async fn representations(&self, read: Read<'_>, texts: Texts, page: PageRequest<RepresentationKey>, d: Deadline)
        -> Result<Option<RepresentationPage>, StoreError>;  // all texts of a revision, or one by ID
    async fn anchor_inputs(&self, read: Read<'_>, scope: &AnchorScope, matcher: &Name, page: Option<PageToken>, d: Deadline)
        -> Result<AnchorPage, StoreError>;
    async fn export(&self, read: Read<'_>, page: Option<PageToken>, d: Deadline) -> Result<SnapshotPage, StoreError>;
    async fn own_commits(&self, tenant: TenantId, s: SessionId, after: Seq, d: Deadline) -> Result<Vec<Seq>, StoreError>;
    async fn resolve(&self, read: Read<'_>, entry: &EntryRef, d: Deadline) -> Result<Option<Resolved>, StoreError>;
    async fn entry(&self, read: Read<'_>, id: EntryId, d: Deadline) -> Result<Option<VersionedRow>, StoreError>;
    async fn list(&self, read: Read<'_>, listing: &Listing, page: PageRequest<RowKey>, d: Deadline)
        -> Result<Page<VersionedRow, RowKey>, StoreError>;  // relations, citations, revisions, origins or rows by key
    async fn describe(&self, read: Read<'_>, commits: &[Seq], d: Deadline) -> Result<Vec<Described>, StoreError>;
    async fn run(&self, read: Read<'_>, q: &EntryQuery<'_>, page: PageRequest<Name>, d: Deadline) -> Result<Page<VersionedRow, Name>, StoreError>;
    async fn values(&self, read: Read<'_>, q: &EntryQuery<'_>, page: PageRequest<Value>, d: Deadline)
        -> Result<Page<CountedValue, Value>, StoreError>;  // the values of one field, or the groups of a directory
    async fn fields(&self, read: Read<'_>, q: &EntryQuery<'_>, page: PageRequest<FieldName>, d: Deadline)
        -> Result<Page<FieldName, FieldName>, StoreError>;  // what the next step can use
    async fn entry_history(&self, read: Read<'_>, id: EntryId, page: Option<PageToken>, d: Deadline) -> Result<Page, StoreError>;
    async fn rejections(&self, tenant: TenantId, filter: &RejectionFilter, d: Deadline) -> Result<Vec<RejectionView>, StoreError>;  // later
}

// step 12, no code yet
pub trait Projection: Send + Sync + 'static {
    async fn checkpoint(&self, tenant: TenantId, d: Deadline) -> Result<Option<CommitRef>, ProjectionError>;
    async fn apply(&self, batch: &ProjectionBatch, d: Deadline) -> Result<(), ProjectionError>;
    async fn rebuild(&self, snapshot: SnapshotStream, d: Deadline) -> Result<(), ProjectionError>;
}
pub trait ProjectionReader: Send + Sync + 'static {
    async fn checkpoint(&self, tenant: TenantId, d: Deadline) -> Result<Option<CommitRef>, ProjectionError>;
    async fn query(&self, q: &ProjectionQuery, filter: &PermissionFilter, d: Deadline) -> Result<Hits, ProjectionError>;
}
```

The runner resolves event data through the query service at the event commit and fetches authorized bytes before calling the backend. `ProjectionBatch` carries tenant, commit reference and resolved index changes. The backend needs no blob client. Even an empty batch advances progress. `Hits` includes the checkpoint of the actual query, which may differ from an earlier progress check.

Apply only the next sequence. Persist index changes and the checkpoint atomically before acknowledging. An identical checkpoint is a safe retry. For older deliveries verify the ID against retained history before skipping. On a gap resume from the checkpoint with its commit ID. On divergent history or truncation, stop serving the affected index and rebuild from one pinned snapshot. Publish the replacement and checkpoint together, then resume at the next sequence. Validate checkpoints against history before serving after restore.

**feed-traits.**

```rust
pub trait OutboxReader: Send + Sync + 'static {   // the only source subscribe reads
    async fn read(&self, tenant: TenantId, from: Seq, max: usize, d: Deadline) -> Result<Vec<ChangeEvent>, FeedError>;
    async fn commit_id(&self, tenant: TenantId, seq: Seq, d: Deadline) -> Result<Option<CommitId>, FeedError>;
    async fn oldest_retained(&self, tenant: TenantId, d: Deadline) -> Result<Seq, FeedError>;
}
pub trait CursorStore: Send + Sync + 'static {
    async fn get(&self, tenant: TenantId, principal: PrincipalId, consumer: &ConsumerName, d: Deadline) -> Result<Option<CommitRef>, StoreError>;
    async fn acknowledge(&self, tenant: TenantId, principal: PrincipalId, consumer: &ConsumerName,
                         at: CommitRef, d: Deadline) -> Result<CommitRef, FeedError>;
}
```

`OutboxReader::commit_id` consults commit history even when the corresponding outbox row has expired. `CursorStore::acknowledge` checks the supplied ID against authoritative history and advances the scoped cursor in the same transaction. A valid older retry returns the stored position. A mismatch returns `feed_truncated` without moving it.

**Re-anchoring.** Only `process:re-anchor` may call the following two operations in `tuskdb.internal.v1`.

1. `ListAnchorInputs(at, scope, page)` on query-api enumerates missing comparisons for a source revision, representation or new anchor. A full scan is available after feed truncation. Pin the scan to one commit. Join anchors to later revisions of the same source and representations of those revisions’ input blobs. Return the source, anchor and selectors, later revision, representation ID and matcher version. Read text through query-api. Skip erased sources.
2. `CommitAnchorStatus(results, idempotency_key)` on commit-api accepts batches for one representation up to `commit.max_updates`. Each result includes the comparison key, status and up to five scored candidates for a fuzzy match. Under the head lock recheck source identity, revision order, representation binding and erasure. Skip erased inputs and already recorded keys. Reject conflicting results for one key. An empty remainder writes no commit. Emit `anchor.status_changed` per inserted result and `upstream_changed` for the open edges of live entries with a non-exact result. Leave the citation state unchanged.

The runner acknowledges the triggering event only after every page and batch succeeds. Retries can rescan missing comparisons. Use a stable key per identical batch, including its matcher version. A full scan after truncation resumes from the scan snapshot’s successor.

## 5. Transactions, locks and ownership

The following table lists transaction boundaries and the owning modules. The same rules apply in the single binary.

| Transaction | Opened by | Takes the head lock | Holds | Never inside it |
| --- | --- | --- | --- | --- |
| Commit | commit.pipeline, after its pre-transaction stages | Yes, from `lock_head` to `commit` | Write-conflict check, preconditions, handlers, commit row, outbox row, head advance | Blob I/O, block slicing and hashing, quote matching and calls to other units. Always recheck current authorization under the lock. Repeat schema validation if the catalog moved |
| Capture | commit.capture, after the blob is stored | Yes | The same commit steps for every file of the call (up to 1,000) | Hashing or uploading bytes |
| Anchor statuses | commit.anchors, on CommitAnchorStatus | Yes | At most one commit by process:re-anchor per call, with statuses and candidates for one new representation and their anchor.status\_changed and upstream\_changed events; a representation with more anchors than commit.max\_updates is sent as several calls | Storage I/O and matching: the worker did both before the call |
| Blob record | The module serving put\_blob | Yes, briefly | One blob record in state pending, or its held-until time extended | Uploading bytes |
| Catalog change | The control plane | Yes | Control-table rows, the commit row, catalog.changed, and for a definition the new catalog version | External validation and RPCs. Check authorization and the catalog version under the lock |
| Source erasure or entry redaction | commit.admin | Yes | Recheck admin rights and apply the changes, history and events in one commit | Physical deletion, key destruction and external calls |
| Session open, refresh and close | commit.sessions | Yes, briefly | One session row; an open also deletes up to ten expired ones | — |
| Cursor ack | feed.cursors through `CursorStore` | Yes, briefly | Verify history ID and advance one cursor atomically | — |
| Snapshot read | query.snapshot through `SnapshotStore` | No | One statement or one page, in one read transaction | Writes |
| Rejection record (later) | commit.rejections, after a commit was rolled back for a write conflict or a precondition | No | One rejection row; the records of the blobs it names, kept until it expires | History, the head row, the outbox |
| History removal | commit.maintenance, after a truncation commit | No | At most `commit.max_updates` rows before the cut (data design, section 9.3) | Rows visible at or after the cut |
| Blob collection | commit.maintenance | Yes, briefly | One blob record, moved to deleting by a conditional update from pending, retired or a deletion whose claim lease has lapsed | Storage I/O: the bytes are deleted after this transaction commits |

Every transaction in the table borrows one pooled connection for its duration and returns it at once (system architecture, Metadata database pool). Blob records, session rows, cursor acks and blob claims are short write transactions. They take the tenant’s head lock too, so a session or a blob record cannot change under a commit that has checked it. They can wait for a running commit, and measurement 5 of the development plan records how long.

**Order of an upload.** `put_blob` and `capture` belong to the commit engine, which orders the two stores. For `put_blob`, first check that the caller’s current grants let it write or add representations. Then record the hold and the upload ID, then put the bytes, and answer with the ID once they are verified. The holds of one request are one metadata write, whether it brings one body or a thousand. From the hold on, no collector can claim the bytes. An upload that stops halfway leaves a record, whose hold passes and which is then collected. Bytes stored before their record could never be found again, because collection works from records. The blob store itself only keeps or deletes bytes when told.

**Order of a commit.** The pipeline runs these steps in this order; the first five hold no lock and no transaction.

1. The guard has authenticated the caller, admitted the tenant and checked the credential’s permissions, the commit’s limits and its update types (components, section 2). Check tenant scope. Look up the key under the requesting principal before staging. Compare the canonical request hash, including the operation and block map. A match returns the authorized outcome, even after session expiry. A mismatch returns `idempotency_mismatch`. A miss continues to step 2.
2. For a session, validate its owner and lifetime and capture its base. Otherwise resolve the explicit base to a commit in this tenant’s history. Authorize the requested operations against the caller’s current access. Defer checks on staged identities to their resolved rows.
3. Load the current catalog. Properties are validated with common.schema in step 8, on their final values, because a patch applies to the version that is live under the lock.
4. Store inline bodies as blobs. For representation updates check UTF-8 text, layout and configuration fields before taking the lock. For a `put` with a nonempty map, read the immutable body, validate its UTF-8 byte ranges and IDs with `common.blocks`, then hash the normalized slices. An omitted map becomes empty. For later block edits, splice the current bytes, adjust the map, store the new blob and remember the version used. Resolve quotes and re-check citation proposals against representation blobs with `common.anchoring`.
5. Collect the keys of every blob the updates name (bodies, representation texts and layouts), for the check in step 7.
6. `begin`, `lock_head`, check again that the caller still holds the requested permissions, then repeat step 1’s lookup inside the transaction before any conflict check. A racing retry now sees the winner, but only if its caller may still have the answer. For new work with a session, lock its row and verify ownership, expiry and the base used for staging. Reject a concurrent refresh with `precondition_failed`. Recheck current grants, labels, erasure and proposal bindings. If the catalog moved, revalidate schemas and authorization against the locked version or restart staging outside the lock. Resolve key IDs and symmetric endpoint order before step 7.
7. First every entry the commit names has to be visible, and then writable where it changes. Any other answer before that would show that a hidden entry exists. Then `changed_after` for the conflict keys of every update (the write-conflict check), with the base and the own commits of the request’s snapshot token (none for a bare session or explicit base), including a check for a body or map replacement since the base on a citation target, then the writer’s preconditions, then the blob records of step 5: check eligibility and reserve each pending or referenced record against collection. Mark only blobs used by the final changes as referenced in step 10. This uses the blob states the data design already defines, so collection can never delete a blob a commit is about to reference (I1).
8. Run the handlers in `commit.updates`. Stage each body and map as a pair. Resolve references in request order and collapse repeated changes to one row into a single final version. Validate final properties against the active schema. Resolve citations and block embeddings against the resulting map, including same-commit puts. For an unchanged entry, use its stored map and hashes. For each surviving edge of a body or map replacement, compare its cited hash to the mapped hash. An absent ID means dropped, a mismatch means stale and a match means current. Emit only the final transition per edge. An `uncite` finds its edge even when the ID is absent. For later block edits, check the version used in step 4. If a different block changed, restart from step 4 against the new version, up to three times before returning overloaded.
9. Assemble the commit’s ChangeEvent from the events the handlers returned (entry.\*, citation.stale, citation.dropped, citation.current, representation.ready and the rest). Nothing is scheduled: the re-anchoring worker joins revisions and representations by input blob on source.revised, representation.ready or anchor.created.
10. `put_commit` with requester, result IDs, base and catalog version, then `write` the final changes, `append_outbox`, `advance_head` and `commit`. For an unchanged capture or a commit of identical representations only, skip the history and outbox writes, call `record_noop` and commit only that result.

A failure before database commit rolls the transaction back. Staged blobs remain subject to collection. A timeout or connection loss during commit leaves the outcome unknown. Retry the same request and key to learn the result. When the failure is a write conflict or a precondition, the 409 says what conflicted and the writer keeps its draft. Later, with rejected submissions, commit.rejections also saves the updates in a separate short transaction and the 409 names them. A rejected submission is never a commit: it has no seq, never moves the head and never enters the feed, so invariants I2 and I3 are untouched.

**State held in memory.** The commit engine caches catalogs by version. Verify any cached retry against the current history and caller before returning it. The query service can reuse prepared statements by query shape and dialect. Rendered files and any later query result cache require tenant, snapshot, normalized steps, remaining filter and hop budgets, layout, selection options, ordering and effective access. Include the pinned short names in rendered listings. Recheck current visibility, including erasure and redaction, before serving cached data or resuming a cursor. Use immutable commit IDs plus any session overlay. A sequence number alone can be reused after restore. The feed publisher holds open streams.

**Entry selection.** The shared codec translates a path, its layout and its pinned short names into the same `EntryQuery` that structured clients send. Validate the [step and page bounds](05%20TuskDB%20interface%20specification.md#entry-queries) before compilation. `query.entries` binds each filter run and relation hop at the captured `Snapshot`. Each hop projects distinct readable targets from the preceding run. Use `SnapshotStore::run` once per page. A component with a literal equals sign tests a field. A bare relation follows it. Resolve positional groups before normalizing the conjunction. For a field directory, compile the optional traversal and counted conditions from the same authorized rows in one statement. Count distinct IDs before paging. Bind file continuations to both file options. A member lookup narrows the last set by live slug, then `SnapshotStore::entry` retrieves that ID with the same snapshot and current policy. Across calls, pass the opaque snapshot returned by `query`, even for a single match. Bind it to the immutable base and overlay commit IDs and caller. An invalidated continuation returns `invalid_cursor`.

**File replacement.** Preserve the ID, read version, caller, path, layout, short names and rendering context through the handle or opaque file binding, including editor replacement. Decode against that rendering and pass the original ID and `entry-at` to commit-api. Never rebind a save to a new owner or a merge survivor. An unrelated relation change can alter the next listing independently. Use [file saves](05%20TuskDB%20interface%20specification.md#file-saves) for create, rename and delete intent.

## 6. Workflow sequences

Each workflow of the test design, traced through units and traits. W1 is drawn because it crosses the most units; the others follow the same pattern and are listed step by step.

![W1: a capture and an inserted representation make two commits, c41 and c42](images/06-w1-sequence.png)

*W1 capture and representation · calls across units, in order*

Solid arrows are calls; dashed arrows are deliveries from the change feed. Steps 2 and 5 store blobs before any transaction; steps 3 and 6 are the only writes to the database. The extractor is a client in the upper layer: it reads the raw bytes through the query service, extracts the text outside TuskDB, and inserts it with put\_blob and a put-representation commit.

| Workflow | Call chain, in order |
| --- | --- |
| **W1** Capture and representation | (1) client-rs → commit-api capture. (2) commit.capture hashes the bytes and calls BlobStore::put\_if\_absent. (3) The capture transaction writes revision r1 of src\_9f and appends c41; nothing else is scheduled. (4) The feed publisher serves c41; an extractor in the upper layer, subscribed to source.revised, reads the raw bytes of r1 through query-api. (5) It extracts the text outside TuskDB and uploads the text and layout with put\_blob. (6) It commits put-representation; the pipeline checks the form of the blobs and the key (a1b2, pdf-text, 3, 7e1c), writes the representation and the extracted properties, and appends c42 with representation.ready. (7) The feed publisher serves c42 to every subscriber, among them the projection builders, which index the new text, and the re-anchoring worker, which finds no anchors on src\_9f yet. |
| **W2** Write and cite | client-rs → commit-api open\_session (base c42). client-rs → query-api read and lookup\_quote at Snapshot{base: 42, own: \[\]}; query.quotes authorizes the named source revision and matches its representation with common.anchoring. The proposal pins the source, revision, representation ID and selectors. client-rs → commit-api put\_blob, then commit. The commit engine rechecks the binding and current access under the head lock. The pipeline runs its ten steps, validates the supplied range `b7 [0, 42)` against the blob, and the cite handler writes the anchor and derivation edge (c43). The next read sees c43. A search sends min\_commit = 43 to wait for the index. |
| **W3** Concurrent writers | Two sessions with base 43 change ent\_nw. The first commits c44. The second reaches step 7: `changed_after` returns (Entry(ent\_nw), 44), the transaction is dropped, and commit-api returns write\_conflict naming ent\_nw and c44 (later, also a rejected submission that keeps the updates). client-rs calls `refresh_session` (new base 44), the writer re-reads and commits again. A retry with the same idempotency key stops at step 1 with the first outcome; racing calls repeat the key check under the head lock in step 6 before testing for conflicts. |
| **W4** Source update and impact | Capture of r2 and the insertion of its representation run as W1 (c47, c48). The re-anchoring worker reads representation.ready for c48 from its feed cursor, loads the anchors on src\_9f and the text of the new representation through query-api, matches with common.anchoring, and calls CommitAnchorStatus. That transaction writes the statuses and candidates, reads the derivation edges of the anchors that are no longer exact, and appends c49 with anchor.status\_changed and upstream\_changed naming northwind-battery-roadmap b7. A gardener agent subscribed to the feed decides what to do and writes through W2. |
| **W5** Identity | Entirely inside the commit engine. The merge, alias and move handlers use name\_owner and current; the merge handler closes the merged entry’s relations, aliases and slug and opens them again on the surviving entry, and commit.identity checks redirect cycles inside the transaction. Revert checks eligibility under document 05, then reads the target commit’s row changes from history with CommitTx::changes\_of, refuses with write\_conflict if a later commit not listed in over changed one of those rows, and writes their inverse as a new commit; the response lists later commits that touched the same entries. |
| **W6** Read paths agree | Every adapter calls query-api. The file codec renders markers from the returned map and recovers the same ranges on save. A direct API read returns the map alongside the body. Direct and path-based `query` requests reach `query.entries` as identical steps. A member open preserves the read binding for the next save. SQL and history also use `SnapshotStore` at one `Snapshot`. Search calls `ProjectionReader::query` with the steps of the request and the reader’s permission filter and reports the checkpoint for each index. With `min_commit`, query.api waits for `applied_head` or each index checkpoint to reach it, on the shared watch of section 7, until the deadline. `/history/<slug>/` goes to query.history, which lists the entry’s commits from its versioned rows with `entry_history`, and later its unexpired rejected submissions with `rejections`. |
| **W7** Change feed consumers | client-rs → feed-api subscribe(name). feed.api scopes the name by authenticated tenant and principal, reads the cursor with CursorStore::get, checks that its commit ID (or the client’s after\_commit) is still the commit at that seq, then reads commits with OutboxReader::read and streams them, holding back when the client’s HTTP/2 window is full. ack verifies the supplied commit ID at its sequence and advances through `CursorStore::acknowledge` with the same tenant and principal in one transaction. A requested next sequence below OutboxReader::oldest\_retained ends the stream with feed\_truncated; the consumer loads snapshot(at) from the query service, which serves it like any read at a commit, and subscribes from at + 1. |
| **W8** Erasure and collection | An administrator calls erase source on commit-api. The erasure commit, by process:erasure, reads the derivation edges of src\_9f, marks the source erased, clears its anchors’ content and representation references, deletes representations and span vectors only on last use, appends source.erased with every entry and block that cited it, and retires each raw blob that no live source still holds, with its representation blobs: no read returns them from that commit on, and collection deletes them. Where a deployment has turned per-blob keys on, the commit writes a key-destruction row for each such raw blob instead, and after it commits commit.maintenance destroys those keys through KeyManager::destroy, retrying until done, which makes the raw bytes and the text and layout blobs derived from them unreadable at once. A later redaction order names entry versions, the live one included if named: for each, the body blob is retired, the properties and block map are emptied, and entry.redacted is appended. Collection, in commit.maintenance, follows the data design’s blob states (pending, referenced, retired, deleting): pending blobs go once their holders expire, retired ones in the next pass. |

## 7. Runtime and concurrency model

TuskDB serves many agents and people at once, so this section settles how work is scheduled inside and between units, and why it uses neither an actor framework nor a message broker as its backbone.

**Two ways units interact, and nothing else.**

| Interaction | Used for | Mechanism | Delivery |
| --- | --- | --- | --- |
| Request and response | Every call that needs an answer now: writes, reads, sessions | From clients, HTTP/2 with one multiplexed channel per process; between units, a function call | Request delivery can repeat. Use the operation’s retry rules in document 05 |
| The change feed | Every reaction to a commit: projections, re-anchoring impact, gardener agents, analytics | Pull from the outbox, cursor per consumer | At least once, in commit order per tenant |

**Why not an actor framework as the backbone.** An actor framework (Akka, Orleans, or Ractor and Actix in Rust) gives each piece of state an owner that processes one message at a time. Its strength is state that lives in memory. TuskDB keeps none: every unit is stateless and the database is the single owner of every row, which already serializes a tenant’s commits on its head lock. A tenant actor would add a second owner that must agree with the database across crashes and rebalancing, and it would not raise the ceiling, because the database still commits one tenant’s transactions in order. Distributed actors also bring placement, failover and at-most-once mailboxes that the outbox and its per-consumer cursors already solve with stronger guarantees.

**Why not a broker for commands.** A broker such as NATS or a Kafka command topic would decouple callers from callees, but every request here needs its answer before the caller continues, and a write sent through a broker becomes a write that may happen twice or after its caller gave up. The one place where publish and subscribe is right, reacting to commits, already has it: the change feed is a durable, ordered log that any number of consumers read at their own pace.

**Where the actor idea is used, inside a unit.** Some state is per key and short-lived, and there a task that owns it and reads a bounded channel is the simplest correct design. These are ordinary Tokio tasks, not a framework:

- **Subscription stream, one task per open subscribe.** It reads the outbox from the cursor and stops reading when the client’s window is full, so a slow consumer costs one idle task and nothing else.
- **Read-your-writes waiter in search.** Searches with `min_commit` wait on one shared progress watch per index and tenant, instead of each polling. Other reads never wait: a commit is readable once it is answered.

**Async model.** Each unit runs one multi-threaded Tokio runtime. CPU-heavy work never runs on it: hashing a large upload and searching a text for quotes use `spawn_blocking`, and no unit parses raw source files. A search answers at the request’s deadline and checks it before each quote, so its thread is free soon after. Every queue is bounded, so overload becomes a refusal at admission instead of memory growth.

**Deadlines and cancellation.** The deadline arrives with the request, becomes a `Deadline` in runtime-service, and is passed to every trait method. A caller that gives up drops the request future. In both cases the metadata store interrupts the statement that is running, rolls its transaction back and returns the connection to the pool, or closes it on PostgreSQL, where it repeats the interrupt until the statement ends (system architecture, Metadata database pool). A `COMMIT` that has started is never interrupted. A writer still waiting for the head lock keeps its connection until the lock comes or `metadata.writer_wait` ends. A commit whose response is lost after `commit` returned is still durable, and the client learns its outcome by retrying with the same idempotency key.

**Backpressure, end to end.** A rate limit per tenant at every API; bounded request queues; HTTP/2 flow control on feed streams; feed consumers that read at their own pace. No component pushes work into another faster than the receiver asks for it.

## 8. Error mapping

File adapters can reject unsupported writes before dispatch. Within services, a provider turns its library’s errors into its trait’s error type, and the API crate turns domain and trait errors into the error kinds of the interface specification. Application and domain code never see a database error code or an HTTP status.

| Raised as | By | Becomes (interface error kind) |
| --- | --- | --- |
| `CommitError::WriteConflict { key, changed_at }` | Pipeline step 7; the revert handler | write\_conflict |
| `CommitError::Precondition { which }` | Pipeline step 6 or 7 | precondition\_failed |
| `CommitError::NameTaken { name, owner }` | move, add-alias, put handlers | name\_taken |
| `CommitError::StrongReference { relation }` | delete handler | strong\_reference |
| `CommitError::Schema { violations }` | Pipeline steps 3, 6 or 8 | schema\_violation |
| `QuoteError::NotFound` | query.quotes or pipeline step 4 | quote\_not\_found |
| `CommitError::InvalidBlockMap` | Pipeline step 4 | invalid\_update (422) |
| `CommitError::BlockNotFound { block }` | Block target lookup in step 8 | block\_not\_found (422) |
| `CommitError::MissingBlob { key }` | Pipeline step 4 or 7 | blob\_missing (422) |
| `CommitError::IdempotencyMismatch` | Pipeline step 1 or 6 | idempotency\_mismatch |
| CommitError::TooLarge { updates, bytes } | The guard for the number of updates and inline bodies; pipeline step 4 for the bytes of the bodies it names and of the source text its citations read | too\_large |
| `policy::Denied` | security.policy, or the guard when the credential does not list the permission | permission\_denied |
| `AuthError::{Expired, Revoked, Invalid}` | The guard | unauthenticated, without saying which |
| `Refusal`, with the time to wait | The guard | rate\_limited |
| `BlobError::{Digest, Length}` | The blob store, on an upload | invalid\_update |
| `BlobError::Digest` | The blob store, on a read of a whole blob whose stored bytes are damaged | internal; the log names the tenant and the blob |
| `BlobError::Missing` | The blob store, for a blob that a request or a row names | blob\_missing |
| `BlobError`, any other, a full disk or wrong credentials included | The blob store | overloaded, or deadline\_exceeded for a timeout; the cause is in the log |
| `StoreError::Unavailable` | The metadata store | overloaded, with a short retry-after |
| `StoreError::Timeout`, `Deadline` passed | The metadata store, runtime-service | not\_yet\_applied on searches that waited for `min_commit`; deadline\_exceeded otherwise |
| `StoreError::DuplicateRequest` | The metadata store, for a key that already has an outcome | internal: the pipeline looks the key up under the same lock, so it cannot happen |
| `StoreError::Constraint`, any other | The metadata store | internal (500); a constraint the domain did not foresee is a bug |
| `AuthError::Broken`, `FeedError::Broken` | The metadata store, for a stored row that cannot be read | internal (500), never overloaded: trying again does not help |
| A panic in a blocking task | The metadata store, the core | internal (500), for the same reason |
| CommitError::RepresentationExists { key } | put-representation handler | representation\_exists |
| `QuoteError::Ambiguous` | query.quotes or pipeline step 4 | `ambiguous_quote` with authorized proposals |
| `QueryError::{InvalidQuery, InvalidCursor}` | Query binding or paging | `invalid_query`, `invalid_cursor` |
| `StoreError::InvalidQuery` | The metadata store, on a zero page size or a malformed name in a selection | `invalid_query` |
| `SessionError::Expired` | Session lookup or locked recheck | `session_expired` |
| `LookupError::{NotFound, Erased}` | Authorized lookup or commit recheck | `not_found`, `erased` |
| `CommitError::{InvalidUpdate, RelationExists, NotLive}` | Update validation | `invalid_update`, `relation_exists`, `not_live` |
| `FileError::ReadOnly` | File codec or adapter | `read_only` |
| `FileError::InvalidBinding` | Missing or mismatched read context on replacement | `invalid_update` |
| `QueryError::TooLarge` | Step, layout and page size limits | `too_large` |
| `FeedError::Truncated { oldest }` | feed.app | feed\_truncated |

The guard reads the JSON body after the gate has authenticated and admitted the caller, and before it checks the permissions, which depend on the request. A body that is malformed or has an unknown field becomes invalid\_query for a read and invalid\_update for any other request.

The guard raises unsupported\_update for an update case that the contract does not name, and the commit pipeline, as it decodes the request, for one that is not built yet.

**Nothing is hidden.** An `internal` answer tells the caller nothing more, so it is always logged with the place in the code that noticed it. One conversion does this for the whole core, and one function for the metadata store, so no call site can leave it out. A log entry never has row values, because they are tenant content. A value that must exist is never replaced by an empty one, and a row of an unexpected type is an error, never skipped.

## 9. Scaffold order

Each step ends with something that runs and a test that proves it, and each builds only on what is already proven. Steps 4 to 8 are the shortest way to a TuskDB that someone can use: an operator creates a tenant, a connector captures a file, an extractor inserts its text, and an agent writes a cited page over MCP and reads it back. What improves on that comes after it.

| Step | Build | Proves |
| --- | --- | --- |
| 1 | contracts/proto from the interface specification; contracts-rs; common-model with the value types of section 4 | The wire format compiles in Rust and generates the HTTP/JSON mapping |
| 2 | The trait crates of section 4, except the projection traits, with each trait’s conformance suite; the metadata store on its SQLite, DuckDB and PostgreSQL drivers | Every driver and backend passes its suite before it is used |
| 3 | The guard and `security.policy`; commit-domain and commit-app: the ten pipeline steps, block map validation, handlers for put, set-properties, add-relation, remove-relation, cite and uncite; sessions; idempotency | The commit half of W2, with a seeded representation, and W3 against the metadata store on SQLite, invariants I3 and I5 by property tests |
| 4 | Blobs in a local directory and in S3 | The blob suite on both, and the commit tests over real files |
| 5 | The control plane: the operator account, `manage_tenant` and `change_catalog` for principals, keys, grants, labels, kinds and relation types | A first tenant from an empty database; catalog changes ordered with commits |
| 6 | `put_blob`, `capture` and the put-representation handler; a test extractor that inserts pre-extracted text | W1 end to end, and W2 without a seeded representation |
| 7 | The query service: `read`, `resolve`, `query` with entry steps, `lookup_quote`, `provenance` and `history` | W6 entry steps, fields, counted values, grouped children, membership and read-your-writes |
| 8 | `tuskdb-server`: HTTP and MCP, with `describe`, `read_blob` and the file tree (`ls`, `read_file`, `write_file`). The file codec with paragraph markers and footnote citations, so that a cited page can be saved as a file without losing its citations | **The first slice.** W2 and W3 through the binary, W6 file paths, conditional saves and marked paragraphs; a file larger than `query.max_bytes` comes back whole |
| 9 | The change feed; the re-anchoring worker, ListAnchorInputs and CommitAnchorStatus; a seeded simulation of the commit path with failed and reordered steps | W4 and W7; I2 and I3 across seeds, and a failing seed replays |
| 10 | Identity handlers, set-label, delete, revert; `graph` and `explain` | W5; `graph` returns the edges that the same hops of `query` follow |
| 11 | Erasure, redaction, history truncation, tenant deletion and blob collection | W8 |
| 12 | The projection traits and their suite; text search, embedding spaces and put-embeddings, similarity search | I8 by rebuild comparison |
| 13 | The file mount: mount sessions, editor replacement and search folders | The rest of W6 |
| 14 | The SQL endpoint, the S3 gateway, the optional keys backends | Their access-protocol rows of the interface specification; W8 with keys on |

In version 1 the crate names in the table are modules of the coarser crates in the components document’s Version 1 layout (tuskdb-core, tuskdb-store, tuskdb-blob, tuskdb-server); they stay modules.

## 10. Decisions and open issues

**Decisions.**

- **Blob collection needs no scan.** A pending blob is collected once every holder (a session; later also a rejected submission) has expired; a referenced blob only after it was retired. Pipeline step 7 locks eligible records and step 10 marks the final references, so a blob a commit references cannot be collected.
- **Feed recovery.** An operator can restore the database to an earlier point. subscribe checks the commit ID of the consumer’s last seq and answers feed\_truncated when that commit is no longer in history; the consumer rebuilds from a snapshot, as after any truncation. A reused sequence number cannot stand in for a commit ID in caches, cursors or ETags. Current visibility checks still apply.

**Open issues.** None touches the commit path. The open questions of the other documents stand: one commit over several files on a mount, the graph engine and the published SQL surface (system architecture), valid time and partitioning (data design), and the targets and tolerances of the test design. Group commit is deferred until measurements show a tenant near its commit ceiling.

## 11. Extension model in code

The components document names what may be extended (backends) and the patterns that decouple each part. Sections 2 to 8 fix how the parts interact. This section fixes how the code makes every kind of change an addition, not an edit, and how the contracts grow without breaking clients.

**Five tiers of change.** Each change belongs to exactly one tier, and a tier never needs the one below it.

| What changes | Who changes it | Mechanism | What is touched |
| --- | --- | --- | --- |
| Kinds, relation types, access labels, embedding spaces, settings, grants | A tenant administrator | A catalog commit through the control plane | No code |
| Extractors, feed consumers, adapters, agents | Anyone, in any language | A client of tuskdb.v1: `commit` with put-representation, `subscribe`, the rest of the core API | No TuskDB code |
| Blob storage, keys, identity, projection engines | The operator chooses; anyone writes one | A backend trait, its shared stages and a Cargo feature | One new crate and one line in a composition root |
| The metadata database | The operator chooses; anyone writes a driver | A driver of the one metadata store, its conformance suite and a Cargo feature | One new driver module and its feature |
| Update types, events, preconditions | A TuskDB release | An enum inside the core | One new case in the contract and in the enum, and its rules |

**Pattern 1: one enum for everything the core dispatches on.** The API converts wire messages into domain values before dispatch: each update type is a case of the `Update` enum. The pipeline matches on it to name the conflict keys, the permission each entry needs, and the row changes and events. A match without a catch-all makes the compiler list every place that a new type has to be handled. Preconditions work the same way.

**Pattern 2: stages that wrap a backend and are themselves one.** Cross-cutting behavior (hashing; later encryption, chunking and metrics) is written once as a stage implementing the same trait as the backend, as section 6.3 of the components document describes. TuskDB defines its own `Layer` with tower’s shape for its traits, and uses tower itself for the request middleware in runtime-service (authentication, admission, deadline, tracing).

```rust
pub trait Layer<S> { type Wrapped; fn layer(&self, inner: S) -> Self::Wrapped; }

let blobs = VerifyDigest.layer(backend);                      // opened from blob.location
```

**Pattern 3: capabilities declared, checked at start-up.** Backends with optional capabilities expose them through `capabilities()`, as `BlobStore` does. Required capabilities missing means the unit refuses to start; optional ones can switch stages on or off.

**Pattern 4: one conformance suite per trait.** Each trait crate exports a generic suite, fault cases included, and every implementation’s tests call it. The tests of the services run on real backends that passed these suites.

```rust
// in blob-trait
pub async fn conformance<S: BlobStore>(make: impl Fn() -> S) { /* put/get, dedupe, range, lost ack, ... */ }
// in the tests of the object store adapter, once per backend
#[tokio::test] async fn conforms() { conformance(|| ObjectBlobs::open("file:///…", [], clock)).await }
```

**Pattern 5: one composition root per unit, the only code that names concrete types.** Backends compiled in by Cargo features are chosen at start-up by the deployment configuration and held in an enum that implements the trait. For blobs the adapter does this itself, from the scheme of `blob.location`.

```rust
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cfg = DeploymentConfig::load()?;
    let blobs = VerifyDigest.layer(ObjectBlobs::open(&cfg.blob.location, cfg.blob.options, clock)?);
    // every root opens the one metadata store; the configured database selects the driver
    let store = SqlStore::connect(&cfg.database).await?;
    let commits = commit::Service::new(store, blobs, clock, ids, limits);
    // … the query and control services, the gate and the adapters
}
```

**Contract evolution.** Clients written against tuskdb.v1 must keep working as TuskDB grows, so the contract follows four rules, also stated in the interface specification:

1. Every list that can grow (update types, event types, error kinds) is a protobuf `oneof` or an enum with an unspecified zero value. Cases are only added; a removed case is reserved, never reused.
2. Clients ignore event cases and fields they do not know; a consumer that needs only some events says so in its subscribe filter.
3. The server refuses an update case it does not know with unsupported\_update, so a new client against an old server fails clearly instead of silently.
4. `describe` returns the tuskdb.v1 minor version and what this deployment and tenant support: update types, event types, error kinds, access protocols and matcher versions with their candidate floor and maximum candidates, and the tenant’s kinds and relation types. Adapters and SDKs check it instead of guessing.

A change that cannot follow these rules starts tuskdb.v2, served beside tuskdb.v1 until clients have moved.
