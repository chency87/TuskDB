# TuskDB: internal interfaces and interactions

Dec 22, 2026 · @Boss · Version 5.0, draft

**Scope.** This document describes the full design. Version 1 is scaffold steps 1 to 11 on SQLite, without the items the design overview lists as later (Version 1 and later), among them rejected submissions, put-block, remove-block, split, per-blob keys and the S3 gateway; step 12 is the PostgreSQL provider and the distributed deployment.

The other documents fix what TuskDB is (design overview), how it is split (system architecture), what each part contains (components and modules), what it stores (data design) and what clients call (interface specification). This one fixes how the parts work together at run time: who calls whom, over what, with which trait, inside which transaction, and what each failure becomes. It is the last document needed before the code scaffold, and section 9 gives the order in which to build it.

## 1. Purpose and scope

| Question | Where it is answered |
| --- | --- |
| Which deployment units exist and how they talk | Section 2 |
| Which crate depends on which, edge by edge | Section 3 |
| The Rust traits between modules and stores, with methods and errors | Section 4 |
| Which module owns each transaction and lock | Section 5 |
| The call chain of each system workflow, W1 to W8 of the test design | Section 6 |
| Async model, deadlines, cancellation and backpressure | Section 7 |
| How internal errors become the interface specification’s error kinds | Section 8 |
| How each kind of change becomes an addition, and how the contracts grow | Section 11 |

Three rules hold throughout, each already stated elsewhere and made concrete here:

1. **One writer per table.** The commit engine writes everything in a tenant’s history, the control tables and the operations tables it owns; the feed publisher writes only feed cursors and the relay position, which no commit reads. Every other unit reads the database or calls the commit engine.
2. **No cycle.** The commit engine calls no other unit, and no unit it serves is called back by it; the query service and the feed publisher call only stores.
3. **Contracts between units.** Use the public operations in document 05 or one of the three service-only RPCs in section 2. Only the control plane calls `CommitCatalog`. Only the re-anchoring worker calls `ListAnchorInputs` and `CommitAnchorStatus`.

## 2. Deployment units and how they talk

The architecture already makes every component its own deployment unit. What it left open is the wire between them and where the read side gets its data. The picture shows every unit-to-unit call; store access follows in the table under it.

![The commit engine calls no other unit; every arrow that touches it points in](images/06-deployment-units.png)

*deployment units · calls between units, stores left out*

Arrows point from caller to callee. Extractors in the upper layer are clients: they call the commit engine and the query service like any writer.

**Decisions.**

| Decision | Instead of | Why |
| --- | --- | --- |
| Units call each other over gRPC on HTTP/2 with the tuskdb.v1 contracts. client-rs routes each operation group to the unit that serves it, from endpoints in the deployment configuration | A gateway unit in front of all services | One hop fewer, and no unit that every request depends on; the adapters already authenticate |
| The private catalog write `CommitCatalog` in tuskdb.internal.v1, accepted only from the control plane’s own service credential. The control plane validates a change against an expected catalog version. The engine rechecks the caller’s rights and expected version under the head lock; the commit engine writes the control tables, the commit and its catalog.changed event in one transaction | The control plane writing control tables itself | Keeps a single writer of the control tables and of history, makes the feed event atomic with the change, and orders every catalog change with the commits it governs |
| The query service reads database replicas directly, kept current by the database’s own physical replication. Those replicas, and the feed publisher’s, replicate from the synchronous standby, never from the primary. Only search, vector and graph projections are built from the feed | Rebuilding the tables from the feed in a separate read store | Versioned rows already give an exact snapshot at any commit; a second copy built from the feed would be a second database to keep correct. A replica that follows the standby can never show a commit that a failover would lose |
| Units read the catalog (schemas, grants, settings) from the control tables through `CatalogReader` at a catalog version, and learn of a new version from catalog.changed events | A push channel from the control plane | The feed already delivers every change in order; one mechanism fewer |
| Re-anchoring is a feed consumer: it reads source.revised, representation.ready and anchor.created events from its cursor and uses the private query `ListAnchorInputs` and sends statuses to the commit engine through one private operation, CommitAnchorStatus in tuskdb.internal.v1, accepted only from process:re-anchor | Job rows created in the commit transaction and leased to workers | The feed orders changes and a snapshot scan recovers work after truncation, so no job table, lease or queue is needed. TuskDB schedules no other work: it processes no raw file |

**In the single binary** the same units are modules of one process. Calls between them go through the same generated service traits without a network hop, the metadata database is an embedded provider, SQLite by default, and “primary” and “replica” below both mean the tenant’s database file: its one write connection and its read connections. Everything else in this document holds unchanged, which is why the scaffold builds the single binary first.

**Current access on delayed replicas.** At request start the metadata provider obtains a current primary read position for the tenant. The serving replica must reach that position before checking credentials, grants, labels, erasure, redaction and session state. For PostgreSQL the provider can use a primary WAL position and wait for replay, including changes that do not advance the tenant head. SQLite reads the current tenant file. Use the historical predicate only for the requested data. Recheck before each streamed page or feed batch. If the check cannot complete, fail closed. Catalog events warm caches and cannot authorize a request by themselves.

**Unit to store access.**

| Unit | Metadata database | Object storage | Other |
| --- | --- | --- | --- |
| Commit engine | Primary, read and write | put, get, head, delete | Key store (create, use and destroy data keys), only where per-blob keys are on |
| Query service | Replicas, read. Primary progress only for current access | get | Projections, read; key store (use data keys), only where per-blob keys are on |
| Feed publisher | A replica of the standby, to read the outbox; the primary, to write feed cursors and the relay position | — | Log system, when configured |
| Re-anchoring worker | None: it reads anchors and representation text through the query service and writes through the commit engine | None | — |
| Projection builders | None: they read versioned block maps and committed embeddings through the query service (later: replicas, to read ops.blob\_inline) | get | Their own projection store; key store (use data keys), only where per-blob keys are on |
| Control plane | Replicas, read control tables after checking primary progress | — | — |
| Adapters | None | None | — |

## 3. Crate dependency graph

Section 7 of the components document says which kinds of crate may depend on which. This section lists the edges that are actually there. The picture shows one unit’s slice, the commit engine, because it is built first; the table gives every crate of the distributed layout; the SQLite providers mirror the PostgreSQL ones, and in version 1 these names are modules of the coarser crates in the components document’s Version 1 layout.

![The commit engine crates depend downward; only its root sees the providers](images/06-commit-engine-crates.png)

*commit engine crates · direct dependencies*

Application code is generic over its traits and the root picks the concrete types, so dispatch is static and a provider is chosen at compile time by a Cargo feature, as the architecture decided.

| Crate | Direct dependencies |
| --- | --- |
| **Commit engine** |  |
| commit-api | commit-app, contracts-rs, runtime-service |
| commit-app | commit-domain, commit-traits, blob-trait, keys-trait, common-model |
| commit-domain | common-model, common-preconditions, common-anchoring, common-policy, common-schema, common-addressing, common-blocks |
| commit-traits | common-model |
| commit-store-pg | commit-traits, pg-support, common-model |
| commit-root | commit-api, one commit store provider (commit-store-sqlite or commit-store-pg, by feature), one blob backend, a keys backend (optional feature), runtime-service |
| **Query service** |  |
| query-api | query-app, contracts-rs, runtime-service |
| query-app | query-traits, projection-trait, blob-trait, common-model, common-query, common-policy, common-anchoring, common-blocks |
| query-store-pg | query-traits, pg-support, common-model |
| query-root | query-api, one query store provider (query-store-sqlite or query-store-pg), one blob backend, the projection backends, renderers, runtime-service |
| **Feed publisher** |  |
| feed-api | feed-app, contracts-rs, runtime-service |
| feed-app | feed-traits, feed-trait, common-model, common-policy |
| feed-store-pg | feed-traits, pg-support |
| feed-root | feed-api, one feed store provider (feed-store-sqlite or feed-store-pg), feed-kafka (feature), runtime-service |
| **Re-anchoring worker** |  |
| reanchor-app | reanchor-domain, common-model, client-rs, contracts-rs (private RPC client) |
| reanchor-domain | common-model, common-anchoring |
| reanchor-root | reanchor-app, client-rs, runtime-service |
| **Projection builders** |  |
| projection-app | projection-trait, blob-trait, common-model, common-blocks, client-rs |
| projection-root | projection-app, client-rs, one projection backend, one blob backend, runtime-service |
| **Control plane** |  |
| control-api | control-app, contracts-rs, runtime-service |
| control-app | control-domain, control-traits, contracts-rs (tuskdb.internal.v1 client) |
| control-domain | common-model, common-schema, common-policy |
| control-traits | common-model |
| control-store-pg | control-traits, pg-support |
| **Shared** |  |
| runtime-service | auth-trait, common-model, contracts-rs |
| client-rs | contracts-rs |
| file-codec | contracts-rs for request and binding types. It constructs wire steps. The query service validates and binds them through common-query |
| adapters | their codec, client-rs, contracts-rs |
| simulation | every \*-app crate, providers-memory |
| tuskdb-root | every \*-api crate, reanchor-app and projection-app, the SQLite providers, one blob backend, the built-in projection backends, renderers, optionally keys-local or keys-kms (off by default), runtime-service |
| control-root | control-api, one control store provider, runtime-service |
| commit-store-sqlite, query-store-sqlite, feed-store-sqlite, control-store-sqlite | their service’s trait crate, sqlite-support, common-model |

## 4. Internal traits

These are the seams the scaffold is built around. Every method that can wait takes a `Deadline`, or runs inside a transaction that was begun with one, and returns its own error type; no trait exposes a connection, a pool or a SQL string. These Rust excerpts use `async fn` as shorthand. Where the caller needs a `Send` future, declare the return bound explicitly as `impl Future<Output = …> + Send`. Application code is generic over the traits.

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
/// What a read sees: rows visible at `base`, plus rows written by `own` commits.
pub struct Snapshot { tenant: TenantId, base: Seq, own: SmallVec<[Seq; 8]> }
/// What the write-conflict check compares (data design, section 6.1).
pub enum ConflictKey { Entry(EntryId), Relation(RelationId), RelationEnds(RelationType, EntryId, EntryId), Name(Name), Block(EntryId, BlockId) }
```

A row is visible in a snapshot when it was opened at or before `base` or by one of `own`, and not closed at or before `base` or by one of `own`. That rule is the whole of “a session reads its base plus its own commits”, and it is one predicate in SQL.

**commit-traits.** The commit engine’s only path to the database; the block is an excerpt, and the methods for blob records, blob collection and the backup operation follow the same shape. A transaction is a value the pipeline owns; dropping it rolls back.

```rust
pub trait MetadataStore: Send + Sync + 'static {
    type Tx: CommitTx;
    async fn begin(&self, tenant: TenantId, d: Deadline) -> Result<Self::Tx, StoreError>;
    async fn prior_outcome(&self, tenant: TenantId, key: &IdempotencyKey, d: Deadline)
        -> Result<Option<StoredOutcome>, StoreError>;
    async fn open_session(&self, tenant: TenantId, caller: &Principal, ttl: Duration, d: Deadline) -> Result<SessionRow, StoreError>;
    async fn refresh_session(&self, tenant: TenantId, caller: &Principal, s: SessionId, d: Deadline) -> Result<SessionRow, StoreError>;
    async fn close_session(&self, tenant: TenantId, caller: &Principal, s: SessionId, d: Deadline) -> Result<(), StoreError>;
    async fn save_rejection(&self, tenant: TenantId, r: &RejectionRecord, d: Deadline)
        -> Result<RejectionId, StoreError>;                          // own short transaction, after the rollback
}

pub trait CommitTx: Send {
    async fn lock_head(&mut self) -> Result<Seq, StoreError>;          // held until commit or drop
    async fn prior_outcome(&mut self, key: &IdempotencyKey) -> Result<Option<StoredOutcome>, StoreError>;
    async fn record_noop(&mut self, outcome: &StoredOutcome) -> Result<(), StoreError>;
    async fn lock_session(&mut self, caller: &Principal, s: SessionId) -> Result<SessionRow, StoreError>;
    async fn changed_after(&mut self, keys: &[ConflictKey], base: Seq, by_other_than: Option<SessionId>)
        -> Result<Vec<(ConflictKey, Seq)>, StoreError>;                    // the write-conflict check
    async fn current(&mut self, keys: &[RowKey]) -> Result<Vec<VersionedRow>, StoreError>;
    async fn name_owner(&mut self, name: &Name) -> Result<Option<EntryId>, StoreError>;
    async fn changes_of(&mut self, seq: Seq) -> Result<Vec<RowChange>, StoreError>;    // for revert
    async fn catalog_version(&mut self) -> Result<CatalogVersion, StoreError>;
    async fn write(&mut self, seq: Seq, changes: &[RowChange]) -> Result<(), StoreError>;
    async fn put_commit(&mut self, c: &CommitRecord) -> Result<(), StoreError>;  // base_seq, catalog version
    async fn append_outbox(&mut self, e: &ChangeEvent) -> Result<(), StoreError>;
    async fn advance_head(&mut self, seq: Seq) -> Result<(), StoreError>;
    async fn commit(self) -> Result<(), StoreError>;                    // durable when Ok
}

pub trait CatalogReader: Send + Sync + 'static {
    async fn at(&self, tenant: TenantId, v: CatalogVersion, d: Deadline) -> Result<Arc<Catalog>, StoreError>;
}
```

`StoredOutcome` contains the requester, canonical request hash, optional commit reference and ordered result IDs and flags. Both lookups check `hist.commits` and `hist.write_noops`. The transaction lookup runs after taking the head lock. Record committed results through `put_commit`.

A tenant’s commits run one at a time, one `CommitTx` per commit. Group commit, several commits sharing one head lock and one flush, is deferred: the expected load is far below a tenant’s ceiling. If measurements ever show a tenant near it, group commit can be added inside a provider (commit-store-pg), below this trait, without changing the pipeline.

**blob-trait, keys-trait, auth-trait.** Backend traits. The shared stages of the components document (hashing, encryption with the blob’s key where per-blob keys are on, tenant prefix) wrap a `BlobStore` and are themselves a `BlobStore`, so applications see one trait.

```rust
pub trait BlobStore: Send + Sync + 'static {
    fn capabilities(&self) -> BlobCaps;                       // range reads, size limit, read-after-write
    async fn put_if_absent(&self, key: &BlobKey, body: ByteStream, len: u64, d: Deadline) -> Result<PutOutcome, BlobError>;
    async fn get(&self, key: &BlobKey, range: Option<Range<u64>>, d: Deadline) -> Result<ByteStream, BlobError>;
    async fn head(&self, key: &BlobKey, d: Deadline) -> Result<Option<u64>, BlobError>;
    async fn delete(&self, key: &BlobKey, d: Deadline) -> Result<(), BlobError>;
    fn list(&self, prefix: &BlobPrefix, d: Deadline) -> impl Stream<Item = Result<BlobKey, BlobError>> + Send;
}
// only where a deployment turns per-blob keys on
pub trait KeyManager: Send + Sync + 'static {
    async fn data_key(&self, key: &BlobKey, d: Deadline) -> Result<DataKey, KeyError>;  // created on first use
    async fn destroy(&self, key: &BlobKey, d: Deadline) -> Result<(), KeyError>;
}
pub trait Authenticator: Send + Sync + 'static {
    async fn verify(&self, credential: &Credential, d: Deadline) -> Result<Principal, AuthError>;
}
```

**query-traits and projection-trait.** The read side. A projection backend implements both of its traits against projection-trait alone.

```rust
pub trait SnapshotStore: Send + Sync + 'static {
    async fn applied_head(&self, tenant: TenantId, d: Deadline) -> Result<Option<CommitRef>, StoreError>;
    async fn anchor_inputs(&self, snap: &Snapshot, scope: &AnchorScope, page: Option<PageToken>, d: Deadline)
        -> Result<AnchorPage, StoreError>;
    async fn export(&self, snap: &Snapshot, page: Option<PageToken>, d: Deadline) -> Result<SnapshotPage, StoreError>;
    async fn own_commits(&self, tenant: TenantId, s: SessionId, after: Seq, d: Deadline) -> Result<Vec<Seq>, StoreError>;
    async fn resolve(&self, snap: &Snapshot, name: &Name, d: Deadline) -> Result<Option<Resolved>, StoreError>;
    async fn entry(&self, snap: &Snapshot, id: EntryId, parts: Parts, d: Deadline) -> Result<Option<EntryView>, StoreError>;
    async fn run(&self, snap: &Snapshot, q: &CompiledQuery, page: Option<PageToken>, d: Deadline) -> Result<Page, StoreError>;
    async fn entry_history(&self, snap: &Snapshot, id: EntryId, page: Option<PageToken>, d: Deadline) -> Result<Page, StoreError>;
    async fn rejections(&self, tenant: TenantId, filter: &RejectionFilter, d: Deadline) -> Result<Vec<RejectionView>, StoreError>;
}
pub trait Renderer: Send + Sync + 'static {
    fn format(&self) -> RenderFormat;
    async fn render(&self, entry: &EntryView, body: ByteStream, d: Deadline) -> Result<ByteStream, RenderError>;
}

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

**feed-trait and feed-traits.**

```rust
pub trait OutboxReader: Send + Sync + 'static {   // the only source subscribe reads
    async fn read(&self, tenant: TenantId, from: Seq, max: usize, d: Deadline) -> Result<Vec<ChangeEvent>, FeedError>;
    async fn commit_id(&self, tenant: TenantId, seq: Seq, d: Deadline) -> Result<Option<CommitId>, FeedError>;
    async fn oldest_retained(&self, tenant: TenantId, d: Deadline) -> Result<Seq, FeedError>;
}
pub trait FeedSink: Send + Sync + 'static {       // the optional log-system copy, as in the system architecture
    async fn publish(&self, events: &[ChangeEvent], d: Deadline) -> Result<(), FeedError>;   // idempotent by (tenant, commit_id)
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
2. `CommitAnchorStatus(results, idempotency_key)` on commit-api accepts batches for one representation up to `commit.max_updates`. Each result includes the comparison key, status and up to five scored candidates for a fuzzy match. Under the head lock recheck source identity, revision order, representation binding and erasure. Skip erased inputs and already recorded keys. Reject conflicting results for one key. An empty remainder writes no commit. Emit `anchor.status_changed` per inserted result and `upstream_changed` for the currently open edges with a non-exact result. Leave the citation state unchanged.

The runner acknowledges the triggering event only after every page and batch succeeds. Retries can rescan missing comparisons. Use a stable key per identical batch, including its matcher version. A full scan after truncation resumes from the scan snapshot’s successor.

## 5. Transactions, locks and ownership

The following table lists transaction boundaries and the owning modules. The same rules apply in the single binary.

| Transaction | Opened by | Runs on | Takes the head lock | Holds | Never inside it |
| --- | --- | --- | --- | --- | --- |
| Commit | commit.pipeline, after its pre-transaction stages | Primary | Yes, from `lock_head` to `commit` | Write-conflict check, preconditions, handlers, commit row, outbox row, head advance | Blob I/O, block slicing and hashing, quote matching, calls to other units; authorization and schema validation only when the catalog version moved (step 6) |
| Capture | commit.capture, after the blob is stored | Primary | Yes | The same commit steps for every file of the call (up to 1,000) | Hashing or uploading bytes |
| Anchor statuses | commit.anchors, on CommitAnchorStatus | Primary | Yes | At most one commit by process:re-anchor per call, with statuses and candidates for one new representation and their anchor.status\_changed and upstream\_changed events; a representation with more anchors than commit.max\_updates is sent as several calls | Storage I/O and matching: the worker did both before the call |
| Blob record | The module serving put\_blob | Primary | No | One blob record in state pending, or its held-until time extended | Uploading bytes |
| Relay position | feed.relay | Primary | No | One position row | — |
| Backup | The provider’s backup operation, on the admin call | The tenant’s file in SQLite; a replica in PostgreSQL | No | A consistent copy at one commit | Writes |
| Catalog change | commit.pipeline, on `CommitCatalog` | Primary | Yes | Control-table rows, the commit row, catalog.changed, the new catalog version | External validation and RPCs. Recheck the expected version and authorization locally |
| Source erasure or entry redaction | commit.admin | Primary | Yes | Recheck admin rights and apply the changes, history and events in one commit | Physical deletion, key destruction and external calls |
| Session open, refresh, close and expiry | commit.sessions | Primary | No (reads `head_seq` only) | One session row | — |
| Cursor ack | feed.cursors through `CursorStore` | Primary | No | Verify history ID and advance one cursor atomically | — |
| Snapshot read | query.snapshot through `SnapshotStore` | A replica, read-only, repeatable read | No | One statement or one page | Writes |
| Rejection record | commit.rejections, after a commit was rolled back for a write conflict or a precondition | Primary | No | One rejection row; the records of the blobs it names, kept until it expires | History, the head row, the outbox |
| Blob collection | commit.maintenance | Primary | No | One blob record, moved to deleting by a conditional update from pending or retired | Storage I/O: the bytes are deleted after this transaction commits |

**Order of a commit.** The pipeline runs these steps in this order; the first five hold no lock and no transaction.

1. Authenticate and check tenant scope. Look up the key before staging. Compare requester and canonical request hash, including the operation and block map. A match returns the authorized outcome, even after session expiry. A mismatch returns `idempotency_mismatch`. A miss continues to step 2.
2. For a session, validate its owner and lifetime and capture its base. Otherwise resolve the explicit base to a commit in this tenant’s history. Authorize the requested operations against the tenant catalog. Defer checks on staged identities to their resolved rows.
3. Validate properties with common.schema.
4. Store inline bodies as blobs. For representation updates check UTF-8 text, layout and configuration fields before taking the lock. For a `put` with a nonempty map, read the immutable body, validate its UTF-8 byte ranges and IDs with `common.blocks`, then hash the normalized slices. An omitted map becomes empty. For later block edits, splice the current bytes, adjust the map, store the new blob and remember the version used. Resolve quotes and re-check citation proposals against representation blobs with `common.anchoring`.
5. Collect the keys of every blob the updates name (bodies, representation texts and layouts), for the check in step 7.
6. `begin`, `lock_head` and repeat step 1’s lookup inside the transaction before any conflict check. A racing retry now sees the winner. For new work with a session, lock its row and verify ownership, expiry and the base used for staging. Reject a concurrent refresh with `precondition_failed`. Recheck current grants, labels, erasure and proposal bindings. If the catalog moved, revalidate schemas and authorization against the locked version or restart staging outside the lock. Resolve key IDs and symmetric endpoint order before step 7.
7. `changed_after` for the conflict keys of every update (the write-conflict check), including a check for a body or map replacement since the base on a citation target, then the writer’s preconditions, then the blob records of step 5: check eligibility and reserve each pending or referenced record against collection. Mark only blobs used by the final changes as referenced in step 10. This uses the blob states the data design already defines, so collection can never delete a blob a commit is about to reference (I1).
8. Run the handlers in `commit.updates`. Stage each body and map as a pair. Resolve references in request order and collapse repeated changes to one row into a single final version. Validate final properties against the active schema. Resolve citations and block embeddings against the resulting map, including same-commit puts. For an unchanged entry, use its stored map and hashes. For each surviving edge of a body or map replacement, compare its cited hash to the mapped hash. An absent ID means dropped, a mismatch means stale and a match means current. Emit only the final transition per edge. An `uncite` finds its edge even when the ID is absent. For later block edits, check the version used in step 4. If a different block changed, restart from step 4 against the new version, up to three times before returning overloaded.
9. Assemble the commit’s ChangeEvent from the events the handlers returned (entry.\*, citation.stale, citation.dropped, citation.current, representation.ready and the rest). Nothing is scheduled: the re-anchoring worker joins revisions and representations by input blob on source.revised, representation.ready or anchor.created.
10. `put_commit` with requester, result IDs, base and catalog version, then `write` the final changes, `append_outbox`, `advance_head` and `commit`. For an unchanged capture or a commit of identical representations only, skip the history and outbox writes, call `record_noop` and commit only that result.

A failure before database commit rolls the transaction back. Staged blobs remain subject to collection. A timeout or connection loss during commit leaves the outcome unknown. Retry the same request and key to learn the result. When the failure is a write conflict or a precondition, the 409 says what conflicted and the writer keeps its draft. Later, with rejected submissions, commit.rejections also saves the updates in a separate short transaction and the 409 names them. A rejected submission is never a commit: it has no seq, never moves the head and never enters the feed, so invariants I2 and I3 are untouched.

**State held in memory.** The commit engine caches catalogs by version. Verify any cached retry against the current history and caller before returning it. The query service can reuse prepared statements by query shape and dialect. Rendered files and any later query result cache require tenant, snapshot, normalized steps, remaining filter and hop budgets, layout, selection options, ordering and effective access. Include the pinned short names in rendered listings. Recheck current visibility, including erasure and redaction, before serving cached data or resuming a cursor. Use immutable commit IDs plus any session overlay. A sequence number alone can be reused after restore. The feed publisher holds open streams.

**Entry selection.** The shared codec translates a path, its layout and its pinned short names into the same `EntryQuery` that structured clients send. Validate the [step and page bounds](05%20TuskDB%20interface%20specification.md#entry-queries) before compilation. `query.entries` binds each filter run and relation hop at the captured `Snapshot`. Each hop projects distinct readable targets from the preceding run. Use `SnapshotStore::run` once per page. A component with a literal equals sign tests a field. A bare relation follows it. Resolve positional groups before normalizing the conjunction. For a field directory, compile the optional traversal and counted conditions from the same authorized rows in one statement. Count distinct IDs before paging. Bind file continuations to both file options. A member lookup narrows the last set by live slug, then `SnapshotStore::entry` retrieves that ID with the same snapshot and current policy. An invalidated continuation returns `invalid_cursor`.

**File replacement.** Preserve the ID, read version, caller, path, layout, short names and rendering context through the handle or opaque file binding, including editor replacement. Decode against that rendering and pass the original ID and `entry-at` to commit-api. Never rebind a save to a new owner or a merge survivor. An unrelated relation change can alter the next listing independently. Use [file saves](05%20TuskDB%20interface%20specification.md#file-saves) for create, rename and delete intent.

## 6. Workflow sequences

Each workflow of the test design, traced through units and traits. W1 is drawn because it crosses the most units; the others follow the same pattern and are listed step by step.

![W1: a capture and an inserted representation make two commits, c41 and c42](images/06-w1-sequence.png)

*W1 capture and representation · calls across units, in order*

Solid arrows are calls; dashed arrows are deliveries from the change feed. Steps 2 and 5 store blobs before any transaction; steps 3 and 6 are the only writes to the database. The extractor is a client in the upper layer: it reads the raw bytes through the query service, extracts the text outside TuskDB, and inserts it with put\_blob and a put-representation commit.

| Workflow | Call chain, in order |
| --- | --- |
| **W1** Capture and representation | (1) client-rs → commit-api capture. (2) commit.capture hashes the bytes and calls BlobStore::put\_if\_absent. (3) The capture transaction writes revision r1 of src\_9f and appends c41; nothing else is scheduled. (4) The feed publisher serves c41; an extractor in the upper layer, subscribed to source.revised, reads the raw bytes of r1 through query-api. (5) It extracts the text outside TuskDB and uploads the text and layout with put\_blob. (6) It commits put-representation; the pipeline checks the form of the blobs and the key (a1b2, pdf-text, 3, 7e1c), writes the representation and the extracted properties, and appends c42 with representation.ready. (7) The feed publisher serves c42 to every subscriber, among them the projection builders, which index the new text, and the re-anchoring worker, which finds no anchors on src\_9f yet. |
| **W2** Write and cite | client-rs → commit-api open\_session (base c42). client-rs → query-api read and lookup\_quote at Snapshot{base: 42, own: \[\]}; query.quotes authorizes the named source revision and matches its representation with common.anchoring. The proposal pins the source, revision, representation ID and selectors. client-rs → commit-api put\_blob, then commit. The commit engine rechecks the binding and current access under the head lock. The pipeline runs its ten steps, validates the supplied range `b7 [0, 42)` against the blob, and the cite handler writes the anchor and derivation edge (c43). client-rs records 43 for the session and sends min\_commit = 43 on the next read, so the query service waits until SnapshotStore::applied\_head reaches 43 on its replica. |
| **W3** Concurrent writers | Two sessions with base 43 change ent\_nw. The first commits c44. The second reaches step 7: `changed_after` returns (Entry(ent\_nw), 44), the transaction is dropped, and commit-api returns write\_conflict naming ent\_nw and c44 (later, also a rejected submission that keeps the updates). client-rs calls `refresh_session` (new base 44), the writer re-reads and commits again. A retry with the same idempotency key stops at step 1 with the first outcome; racing calls repeat the key check under the head lock in step 6 before testing for conflicts. |
| **W4** Source update and impact | Capture of r2 and the insertion of its representation run as W1 (c47, c48). The re-anchoring worker reads representation.ready for c48 from its feed cursor, loads the anchors on src\_9f and the text of the new representation through query-api, matches with common.anchoring, and calls CommitAnchorStatus. That transaction writes the statuses and candidates, reads the derivation edges of the anchors that are no longer exact, and appends c49 with anchor.status\_changed and upstream\_changed naming northwind-battery-roadmap b7. A gardener agent subscribed to the feed decides what to do and writes through W2. |
| **W5** Identity | Entirely inside the commit engine. The merge, alias and move handlers use name\_owner and current; the merge handler closes the merged entry’s relations, aliases and slug and opens them again on the surviving entry, and commit.identity checks redirect cycles inside the transaction. Revert checks eligibility under document 05, then reads the target commit’s row changes from history with CommitTx::changes\_of, refuses with write\_conflict if a later commit not listed in over changed one of those rows, and writes their inverse as a new commit; the response lists later commits that touched the same entries. |
| **W6** Read paths agree | Every adapter calls query-api. The file codec renders markers from the returned map and recovers the same ranges on save. A direct API read returns the map alongside the body. Direct and path-based `query` requests reach `query.entries` as identical steps. A member open preserves the read binding for the next save. SQL and history also use `SnapshotStore` at one `Snapshot`. Search calls `ProjectionReader::query` with the reader’s permission filter and reports the checkpoint for each index. With `min_commit`, query.api waits for `applied_head` or each index checkpoint to reach it, on the shared watch of section 7, until the deadline. `/history/<slug>/` goes to query.history, which lists the entry’s commits from its versioned rows with `entry_history`, and its unexpired rejected submissions with `rejections`. |
| **W7** Change feed consumers | client-rs → feed-api subscribe(name). feed.api scopes the name by authenticated tenant and principal, reads the cursor with CursorStore::get, checks that its commit ID (or the client’s after\_commit) is still the commit at that seq, then reads commits with OutboxReader::read and streams them, holding back when the client’s HTTP/2 window is full. ack verifies the supplied commit ID at its sequence and advances through `CursorStore::acknowledge` with the same tenant and principal in one transaction. A requested next sequence below OutboxReader::oldest\_retained ends the stream with feed\_truncated; the consumer loads snapshot(at) from the query service, which serves it like any read at a commit, and subscribes from at + 1. Adding the Kafka copy starts feed.relay, which publishes finished transactions through FeedSink; subscribe is unchanged. |
| **W8** Erasure, collection and restore | An administrator calls erase source on commit-api. The erasure commit, by process:erasure, reads the derivation edges of src\_9f, marks the source erased, clears its anchors’ content and representation references, deletes representations and span vectors only on last use, appends source.erased with every entry and block that cited it, and retires each raw blob that no live source still holds, with its representation blobs: no read returns them from that commit on, and collection deletes them once the backup retention delay has passed. Where a deployment has turned per-blob keys on, the commit writes a key-destruction row for each such raw blob instead, and after it commits commit.maintenance destroys those keys through KeyManager::destroy, retrying until done, which makes the raw bytes and the text and layout blobs derived from them unreadable at once. A later redaction order names entry versions, the live one included if named: for each, the body blob is retired, the properties and block map are emptied, and entry.redacted is appended. Collection, in commit.maintenance, follows the data design’s blob states (pending, referenced, retired, deleting): pending blobs go once their holders expire, retired ones once the backup retention delay has passed. Backup is the provider’s backup operation, called by the operator. Restore is in section 10. |

## 7. Runtime and concurrency model

TuskDB serves many agents and people at once, so this section settles how work is scheduled inside and between units, and why it uses neither an actor framework nor a message broker as its backbone.

**Two ways units interact, and nothing else.**

| Interaction | Used for | Mechanism | Delivery |
| --- | --- | --- | --- |
| Request and response | Every call that needs an answer now: writes, reads, sessions | gRPC over HTTP/2, one multiplexed channel per client process | Request delivery can repeat. Use the operation’s retry rules in document 05 |
| The change feed | Every reaction to a commit: projections, re-anchoring impact, gardener agents, analytics | Pull from the outbox (Kafka only as an optional copy), cursor per consumer | At least once, in commit order per tenant |

**Why not an actor framework as the backbone.** An actor framework (Akka, Orleans, or Ractor and Actix in Rust) gives each piece of state an owner that processes one message at a time. Its strength is state that lives in memory. TuskDB keeps none: every unit is stateless and the database is the single owner of every row, which already serializes a tenant’s commits on its head row. A tenant actor would add a second owner that must agree with the database across crashes and rebalancing, and it would not raise the ceiling, because the database still commits one tenant’s transactions in order. Distributed actors also bring placement, failover and at-most-once mailboxes that the outbox and its per-consumer cursors already solve with stronger guarantees.

**Why not a broker for commands.** A broker such as NATS or a Kafka command topic would decouple callers from callees, but every request here needs its answer before the caller continues, and a write sent through a broker becomes a write that may happen twice or after its caller gave up. The one place where publish and subscribe is right, reacting to commits, already has it: the change feed is a durable, ordered log that any number of consumers read at their own pace, and Kafka can carry it when fan-out grows.

**Where the actor idea is used, inside a unit.** Some state is per key and short-lived, and there a task that owns it and reads a bounded channel is the simplest correct design. These are ordinary Tokio tasks, not a framework:

- **Subscription stream, one task per open subscribe.** It reads the outbox from the cursor and stops reading when the client’s window is full, so a slow consumer costs one idle task and nothing else.
- **Read-your-writes waiter in the query service.** Reads with `min_commit` wait on one shared watch of `applied_head` per tenant and serving replica, with separate progress watches per index instead of each polling the replica.

**Async model.** Each unit runs one multi-threaded Tokio runtime. CPU-heavy work never runs on it: hashing a large upload uses `spawn_blocking`, and no unit parses raw source files. Every queue is bounded, so overload becomes a refusal at admission instead of memory growth.

**Deadlines and cancellation.** The deadline arrives in the gRPC timeout, becomes a `Deadline` in runtime-service, and is passed to every trait method; stores turn it into a statement timeout. A caller that gives up drops the request future, which stops work that has not reached `commit`. A commit whose response is lost after `commit` returned is still durable, and the client learns its outcome by retrying with the same idempotency key.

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
| CommitError::TooLarge { updates, bytes } | Size check before step 1 | too\_large |
| `PolicyError::Denied` | common.policy, any unit | permission\_denied |
| `AuthError::{Expired, Revoked, Invalid}` | runtime-service | unauthenticated |
| `AdmissionError::{RateLimited { retry_after }, Overloaded { retry_after }}` | runtime-service | rate\_limited, overloaded |
| `StoreError::Unavailable` | Any provider | overloaded, with a short retry-after |
| `StoreError::Timeout`, `Deadline` passed | Any provider, runtime-service | not\_yet\_applied on reads that waited for `min_commit`; deadline\_exceeded otherwise |
| `StoreError::Constraint` on the idempotency key | The commit store provider | Roll back and reload. Compare requester and hash before replay. A mismatch gives `idempotency_mismatch` |
| `StoreError::Constraint`, any other | The commit store provider | internal (500), logged with the commit’s trace; a constraint the domain did not foresee is a bug |
| CommitError::RepresentationExists { key } | put-representation handler | representation\_exists |
| `QuoteError::Ambiguous` | query.quotes or pipeline step 4 | `ambiguous_quote` with authorized proposals |
| `QueryError::{InvalidQuery, InvalidCursor}` | Query binding or paging | `invalid_query`, `invalid_cursor` |
| `SessionError::Expired` | Session lookup or locked recheck | `session_expired` |
| `LookupError::{NotFound, Erased}` | Authorized lookup or commit recheck | `not_found`, `erased` |
| `CommitError::{InvalidUpdate, RelationExists, NotLive}` | Update validation | `invalid_update`, `relation_exists`, `not_live` |
| `FileError::ReadOnly` | File codec or adapter | `read_only` |
| `FileError::InvalidBinding` | Missing or mismatched read context on replacement | `invalid_update` |
| `QueryError::TooLarge` | Step, layout and page size limits | `too_large` |
| `FeedError::Truncated { oldest }` | feed.app | feed\_truncated |

unsupported\_update is raised by the update registry when no handler serves an update case (section 11), and the commit size check raises too\_large before step 1.

## 9. Scaffold order

Each step ends with something that runs and a test that proves it, and each builds only on what is already proven. Every step follows the extension model of section 11: registries, stages, capabilities and conformance suites exist from step 2; the single binary’s composition root from step 5, and one root per unit at step 12. Steps 1 to 4 run entirely in one process on the in-memory providers, so the deterministic simulation of the test design works from the first week.

| Step | Build | Proves |
| --- | --- | --- |
| 1 | contracts/proto from the interface specification; contracts-rs; common-model with the value types of section 4 | The wire format compiles in Rust and generates the HTTP/JSON mapping |
| 2 | The trait crates of section 4 and providers-memory, with each trait’s conformance suite | Every later provider has a test to pass before it is used |
| 3 | commit-domain and commit-app: the ten pipeline steps, block map validation, handlers for put, set-properties, add-relation and cite; sessions; idempotency | The commit half of W2, with a seeded representation, and W3 against memory providers, invariants I3 and I5 by property tests |
| 4 | simulation crate: commit-app plus a minimal query-app and feed-app over providers-memory, with a seeded scheduler | I2 and I3 under reordered and failed steps; a failing seed replays |
| 5 | sqlite-migrations, commit-store-sqlite, blob-localfs; commit-api and tuskdb-root, the single binary | The same W2 and W3 against SQLite; the I2, I3 and I5 checker queries of the test design |
| 6 | query-store-sqlite, common-query, query-app reads and structured entry queries, query-api, client-rs with session tracking and `min_commit` | W6 entry steps, fields, counted values, grouped children, membership and read-your-writes |
| 7 | feed-store-sqlite, feed-app, feed-api; the put-embeddings handler and embedding spaces; projection-app with the text index, and the vector index over inserted embeddings | W7, and I8 by rebuild comparison |
| 8 | capture; the put-representation handler; a test extractor that inserts pre-extracted text | W1 end to end |
| 9 | The re-anchoring worker, ListAnchorInputs and CommitAnchorStatus; identity handlers, set-label, delete, remove-relation, uncite, revert | W4 and W5 |
| 10 | Control plane and `CommitCatalog`; erasure by retiring blobs, redaction of named versions, blob collection, the `backup` operation; blob-s3 | Catalog changes ordered with commits; W8 erasure |
| 11 | Adapters: HTTP and MCP first, with the file tree (`ls`, `read_file`, `write_file`), including field name and layout expansion, condition discovery, traversal and write bindings, then FUSE with mount sessions, paragraph marker translation, footnote citations and search folders | W6 file paths, conditional saves, editor replacement and the access-protocol rows of the interface specification, except SQL and S3 |
| 12 | The PostgreSQL providers (pg-migrations and the \*-store-pg crates), one composition root per unit, the SQL endpoint, the S3 gateway, the optional keys backends | The store conformance suite and W1 to W8 against PostgreSQL with the units deployed apart; read-your-writes across replica lag; a tenant moved from SQLite to PostgreSQL by tools/migrate |

The scaffold can start at step 1 now; no open issue blocks any step. In version 1 the crate names in the table are modules of the coarser crates in the components document’s Version 1 layout (tuskdb-core, tuskdb-store, tuskdb-blob, tuskdb-server); they become crates of their own at step 12.

## 10. Decisions and open issues

**Decisions.**

- **Blob collection needs no scan.** A pending blob is collected once every holder (session, rejected submission) has expired; a referenced blob only after it was retired and the backup retention delay has passed. Pipeline step 7 locks eligible records and step 10 marks the final references, so a blob a commit references cannot be collected.
- **Blobs need no backup of their own.** They are content-addressed and never change, so the object store’s own durability covers them; collection waits the backup retention delay after retiring a blob, so a restored database finds every blob it names.
- **History never goes back on failover, in the distributed deployment.** The PostgreSQL metadata database runs with a synchronous standby, so a commit is acknowledged only once a second copy holds it, and every replica that the query service and feed publisher read replicates from that standby, so none of them can show a commit that a failover would lose.
- **Restoring a tenant.** Reapply the operator’s outstanding erasure and redaction orders before serving reads. **Feed recovery.** subscribe checks the commit ID of the consumer’s last seq and answers feed\_truncated when that commit is no longer in history; the consumer rebuilds from a snapshot, as after any truncation. A reused sequence number cannot stand in for a commit ID in caches, cursors or ETags. Current visibility checks still apply. A SQLite restore starts from the last backup. Replaying outstanding orders creates new commits with fresh IDs.

**Open issues.** None touches the commit path. The open questions of the other documents stand: one commit over several files on a mount, the graph engine and the published SQL surface (system architecture), valid time and partitioning (data design), and the targets and tolerances of the test design. Group commit, and the routing of a tenant’s commits to one instance that it would need, are deferred until measurements show a tenant near its commit ceiling; until then any commit-engine instance serves any tenant.

## 11. Extension model in code

The components document names what may be extended (backends) and the patterns that decouple each part. Sections 2 to 8 fix how the parts interact. This section fixes how the code makes every kind of change an addition, not an edit, and how the contracts grow without breaking clients. The scaffold is built to it from step 2.

**Five tiers of change.** Each change belongs to exactly one tier, and a tier never needs the one below it.

| What changes | Who changes it | Mechanism | What is touched |
| --- | --- | --- | --- |
| Kinds, relation types, access labels, embedding spaces, settings, grants | A tenant administrator | A catalog commit through the control plane | No code |
| Extractors, feed consumers, adapters, agents | Anyone, in any language | A client of tuskdb.v1: `commit` with put-representation, `subscribe`, the rest of the core API | No TuskDB code |
| Blob storage, log-system sink, keys, identity, projection engines | The operator chooses; anyone writes one | A backend trait, its shared stages and a Cargo feature | One new crate and one line in a composition root |
| The metadata database | The operator chooses; anyone writes one | The store traits, their conformance suite and a Cargo feature | One new provider crate and one line in a composition root |
| Update types, events, preconditions, renderers | A TuskDB release | A registry inside the core | One handler module and one new case in the contract |

**Pattern 1: a registry for everything the core dispatches on.** The registry dispatches on the decoded update kind. The API converts wire messages into domain values before dispatch. The application resolves names and loads rows through its traits. Domain handlers use only those values and staged rows. Each type is a handler that says which conflict keys it carries (for the write-conflict check), how it is authorized and which row changes and events it produces. Preconditions follow the same shape with their own registry.

```rust
pub trait UpdateHandler: Send + Sync + 'static {
    const KIND: UpdateKind;                                   // one case of the Update oneof
    type Update: Send;  // decoded domain value
    fn conflict_keys(&self, u: &Self::Update) -> SmallVec<[ConflictKey; 4]>;
    fn authorize(&self, u: &Self::Update, policy: &Policy) -> Result<(), PolicyError>;
    fn apply(&self, u: Self::Update, cx: &mut HandlerCx<'_>) -> Result<Applied, CommitError>;  // row changes + events
}

pub struct UpdateRegistry { by_kind: HashMap<UpdateKind, Box<dyn ErasedUpdateHandler>> }  // a blanket impl erases each handler
impl UpdateRegistry {
    pub fn builtin() -> Self {
        // PutBlock, RemoveBlock and Split are later; version 1 registers the others
        Self::builder().with(Put).with(SetProperties).with(SetLabel).with(Move).with(Delete).with(AddRelation)
            .with(RemoveRelation).with(AddAlias).with(RemoveAlias).with(Merge).with(Cite).with(Uncite).with(PutRepresentation).with(PutEmbeddings).with(Revert)
            .build()                                          // refuses two handlers for one kind
    }
}
```

**Pattern 2: stages that wrap a backend and are themselves one.** Cross-cutting behavior (tenant scope, hashing, encryption, chunking, retries, metrics) is written once as a stage implementing the same trait as the backend, as section 6.3 of the components document describes. TuskDB defines its own `Layer` with tower’s shape for its traits, and uses tower itself for the request middleware in runtime-service (authentication, admission, deadline, tracing).

```rust
pub trait Layer<S> { type Wrapped; fn layer(&self, inner: S) -> Self::Wrapped; }

let blobs = Stack::new(backend)                               // S3Blob or LocalFsBlob, chosen below
    .layer(TenantScope)
    .layer(DedupeByHash)
    .layer_if(keys.is_some(), Encrypt::new(keys.clone()))      // only where per-blob keys are on
    .layer_if(backend_caps.max_object.is_some(), Chunk::new(backend_caps.max_object))
    .layer(Retry::default())
    .layer(Metrics::new("blob"))
    .build();                                                 // logs the assembled chain at start-up
```

**Pattern 3: capabilities declared, checked at start-up.** Backends with optional capabilities expose them through `capabilities()`, as `BlobStore` does. Required capabilities missing means the unit refuses to start; optional ones switch stages on or off, as `Chunk` above.

**Pattern 4: one conformance suite per trait.** Each trait crate exports a generic suite, fault cases included, and every implementation’s tests call it. providers-memory passes the same suites, which is what makes the simulation trustworthy.

```rust
// in blob-trait
pub async fn conformance<S: BlobStore>(make: impl Fn() -> S) { /* put/get, dedupe, range, lost ack, ... */ }
// in blob-s3
#[tokio::test] async fn conforms() { blob_trait::conformance(|| S3Blob::for_test()).await }
```

**Pattern 5: one composition root per unit, the only code that names concrete types.** Backends compiled in by Cargo features are chosen at start-up by the deployment configuration (for blobs, the scheme of `blob.location`) and held in an enum that implements the trait, so dispatch stays static.

```rust
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cfg = DeploymentConfig::load()?;
    let keys = cfg.keys.as_ref().map(AnyKeyManager::from_config).transpose()?;   // None by default: per-blob keys are optional
    let blobs = blob_stack(AnyBlob::from_config(&cfg.blob)?, &keys)?;
    // commit-root of the distributed deployment; tuskdb-root wires the SQLite store the same way
    let store = PgCommitStore::connect(&cfg.database).await?;
    let catalog = PgCatalogReader::new(store.pool());
    let app = CommitApp::new(store, blobs, keys, catalog, UpdateRegistry::builtin());
    runtime_service::serve(commit_api::router(app), &cfg.server).await
}
```

**Contract evolution.** Clients written against tuskdb.v1 must keep working as TuskDB grows, so the contract follows four rules, also stated in the interface specification:

1. Every list that can grow (update types, event types, error kinds) is a protobuf `oneof` or an enum with an unspecified zero value. Cases are only added; a removed case is reserved, never reused.
2. Clients ignore event cases and fields they do not know; a consumer that needs only some events says so in its subscribe filter.
3. The server refuses an update case it does not know with unsupported\_update, so a new client against an old server fails clearly instead of silently.
4. `describe` returns the tuskdb.v1 minor version and what this deployment and tenant support: update types, event types, error kinds, renderers and access protocols. Adapters and SDKs check it instead of guessing.

A change that cannot follow these rules starts tuskdb.v2, served beside tuskdb.v1 until clients have moved.
