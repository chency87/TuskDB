# TuskDB: system architecture

Dec 22, 2026 · @Boss · Version 5.0, draft

**Scope.** TuskDB runs as one program on one server, and this document describes that. Everything that needs more than one server is in [Several servers](09%20TuskDB%20later%20several%20servers.md). The SQL endpoint, the S3 gateway, per-blob keys, rejected submissions, the graph engine, the query cache and inline bodies come later (design overview, Version 1 and later).

## Purpose and scope

This document fixes the boundaries of TuskDB: which components exist, what each one owns, which component may call which, and what happens when something fails. The concepts it uses (entries, sources, revisions, anchors, commits) are defined in the design overview, [TuskDB: a knowledge substrate for LLM wikis](01%20TuskDB%20design%20overview.md); the exact API contracts belong to the interface specification.

### Boundary decisions

| Question | Decision | Consequence |
| --- | --- | --- |
| Is capturing raw files part of TuskDB? | No. TuskDB offers an upload API, `capture`. | Crawlers, drive sync and other connectors live in the upper layer and call `capture` like any client. |
| Who extracts content from raw files? | The upper layer. TuskDB stores the raw bytes and the representations (text, layout, properties) that an extractor inserts, and never opens or parses a raw file. Re-anchoring, which only compares stored text, is TuskDB’s. Embeddings are the upper layer’s to compute as well: it inserts them with `put-embeddings`, and TuskDB stores them and computes similarity. | Extractors are clients like any writer. Anything that needs judgment, including LLM-written summaries of files, is also written by upper-layer agents through commits. |
| Who identifies blocks? | A client sends an optional map of IDs to UTF-8 byte ranges. The shared file codec translates Markdown markers. | The engine validates ranges, computes block hashes and stores the map with the entry version. The editor chooses the boundaries. |
| Is there SQL access? | Yes, read-only, in PostgreSQL deployments: stable, permission-filtered SQL tables over entries, relations, sources and history. | All writes still go through `commit`; SQL never writes. |
| Who maintains the knowledge? | Applications decide whether a claim remains valid and manage any review or revision. | TuskDB records anchor matches and emits events. Re-anchoring leaves the citing entry, its properties and its citation unchanged. |

### Terms used here

- **Upper layer**: any client of TuskDB, such as ingest agents, gardener agents, question-answering apps and connectors.
- **Adapter**: a protocol front end (FUSE, S3, MCP, HTTP, SQL) that translates requests into calls on the core API.
- **Core service**: a component that implements rules and is the only kind of component allowed to reach the stores.
- **Precondition**: a condition a commit states, such as `entry-at`.

## System context

TuskDB is three layers under the upper layer: adapters, core services and stores. Calls go only downward, one layer at a time, and the commit engine is the only component that writes knowledge and sources. The control plane commits its own changes to the same history, with the same steps.

![Each layer calls only the layer below; only core services reach the stores](images/02-system-context.png)

*system context · four layers, one direction of calls*

| Boundary | May cross it | May not |
| --- | --- | --- |
| Upper layer → adapters | Any request that carries a credential, including `capture` from connectors | Direct access to the core, the database or the bucket |
| Adapters → core services | Core API calls with the credential the client presented | Reading or writing a store; deciding anything (who is calling, conflicts, permissions, merges) |
| Core services → stores | Commit engine and control plane write metadata, each its own; Commit engine puts every blob; projection builders write projections; Query reads | Any other component writing metadata, except the feed publisher’s own cursors; any write that bypasses the change feed |
| Inside the core | Calls through the internal APIs listed under Components | Writing a table that belongs to another service |

### Order of a request

Every request, whatever its protocol, crosses the same boundaries in the same order. Each step may refuse it, and no step does the work of another.

![Every request crosses the same boundaries in the same order](images/02-request-order.png)

*request order · who checks what, from the client down to the bytes*

| Step | Part | Decides | Uses | Refuses with |
| --- | --- | --- | --- | --- |
| 1. Authenticate | Guard | Who is calling: tenant, principal and credential | The credential | unauthenticated |
| 2. Admit | Guard | Whether the tenant is within its rate. A bound on requests in progress comes with the server (step 8) | The tenant | rate\_limited; later overloaded |
| 3. Permission | Guard | Whether the credential lists every permission the request needs | The credential and the request | permission\_denied |
| 4. Limits | Guard | Whether the request is too large | The request | too\_large |
| 5. Form | Guard | Whether the request is valid. A body that is no such request at all is refused before step 3 | The request | invalid\_query, invalid\_update, unsupported\_update |
| 6. Operate | Core service | Which rows and blobs a write changes, or what a read asks for | A permit from the guard | The errors of the operation |
| 7. Permission by row | Metadata store for reads, commit pipeline for writes | Which entries the caller’s permission covers, by current kind and label | The caller’s access row, in the same transaction: inside the query for a read, under the head lock for a write | A hidden entry is absent for reads and writes; writing to a readable one without the grant gets permission\_denied |
| 8. Store | Database engine, blob storage | Nothing | Rows, bytes | overloaded |

The guard sits in the core service, not in the adapters. The core cannot trust an adapter’s word about who is calling, every protocol gets the same checks, and a tenant’s rate counts its requests whichever protocol carried them. An adapter does only what depends on its protocol: it finds the credential, in a header, a login or a signature, and hands it over unjudged. Authentication comes before admission because the rate belongs to the tenant, which only the credential reveals. Both need no request, so they run before the body is read, and a malformed request counts against the rate like any other. A stranger’s body is never read, so a stranger learns nothing from it. The guard then reads the body, before step 3, because the permissions that a request needs depend on what it asks for.

Steps 3 and 7 both ask `security.policy`, so there is one set of permission rules. They cannot merge into one step: which entries a caller may touch depends on stored rows, and those can change until the lock is held. An operation accepts only a permit, only a guard makes one, and a guard takes only a caller that passed the gate. So an adapter that skips a step, or changes their order, does not compile. The adapter builds the operation’s guard with the function that the service provides.

## Components

TuskDB has five adapters, a data plane, a control plane and three kinds of store. The data plane has two synchronous services (one for writes, one for reads), a policy library linked into both, and an asynchronous side driven by the change feed. Every dependency points one way: synchronous calls go down, and the only upward arrow is workers committing through the same commit engine as every other writer.

### Adapters

Each adapter translates the request into core API calls, passes on the credential it found, and translates the answer back. None of them reads a store or decides anything on its own.

| Adapter | Protocol | Translates | Writes allowed |
| --- | --- | --- | --- |
| Files (the file tree, over MCP and HTTP as `ls`, `read_file` and `write_file`, and as a FUSE mount built on them) | Paths, and POSIX file operations | The shared file codec turns layout components, explicit filters and relation hops into `EntryQuery` requests. Other paths use resource reads, history, search and commits | ID-bound body and block map edits, with footnote definitions translated into `cite`; frontmatter per mode; new bytes under `/raw/` become `capture`; creating a derived file inserts a representation |
| S3 gateway | S3 API (ListObjectsV2, GetObject, PutObject) | The file codec maps entry prefixes to `EntryQuery`; the query service decides membership before a read | An entry-file `PutObject` with `If-Match` commits its body, block map and any new citations together |
| MCP server | Model Context Protocol tools | The tools the design overview lists: sessions and `put_blob`, the reads (`search`, `read`, `read_blob`, `query`, `graph`, `history`, `lookup_quote`, `provenance`, `explain`), the file tree (`ls`, `read_file`, `write_file`), `commit` and `capture` | Through `commit` and `capture` only |
| HTTP / SDK | REST and client libraries | One-to-one with the core API | Everything the core API allows |
| SQL endpoint (PostgreSQL deployments) | PostgreSQL wire protocol | Queries against published, read-only SQL tables | None |

### Core services

![Synchronous calls only go down; re-anchoring writes back through the commit engine](images/02-data-plane.png)

*data plane · how the core components connect*

| Component | Kind | Responsibility | Called by | Calls | State |
| --- | --- | --- | --- | --- | --- |
| Commit engine | Synchronous service (write path) | capture, sessions, put\_blob, commit: preconditions, identity, relations, citation checks, change feed; anchor statuses from the re-anchoring worker; blob collection and, where per-blob keys are on, key destruction (commit.maintenance). The only writer of knowledge and source data. | Adapters; the re-anchoring worker | Policy library; metadata DB; object storage (writes blobs, reads bodies to check block maps and representations to check quotes); the key store, where keys are on | Stateless |
| Query service | Synchronous service (read path) | `resolve`, `read`, `query`, `explain`, graph queries, search, history, `lookup_quote` | Adapters; the re-anchoring worker; projection builders | Policy library; metadata DB; projections; object storage | Stateless |
| Policy library (`security.policy`) | Library linked into every service that reads or writes entries | Authorizes every update; filters every read; applies the both-ends rule to derived data | In-process | Nothing: it is pure. Its callers give it the caller’s access row, read in the same transaction as the data | None |
| Feed publisher | Asynchronous | Serves the change feed in commit order. Every consumer, internal or upper-layer, reads it by subscribe(from\_seq), always served from the outbox | The re-anchoring worker, projection builders, upper-layer consumers | Metadata DB (change feed, cursors) | Consumer cursors in the metadata DB |
| Re-anchoring worker | Asynchronous, a feed consumer | When a revision, representation or anchor arrives, compares each earlier anchor with available later representations of that source and sends the statuses and candidates to the commit engine. It opens no raw file: it reads only stored representations | No one: it pulls from the feed | Feed publisher (subscribe); query service (`ListAnchorInputs` and representation reads), commit engine (`CommitAnchorStatus`) | Its feed cursor |
| Projection builders | Asynchronous, one per projection | Keep the text index and the vector index over the embeddings the upper layer committed current; later also a graph engine and a query cache. Rebuild from scratch on demand. They compute no embedding | No one: they pull from the feed | Feed publisher (subscribe); query service (versioned maps and committed embeddings); projections; object storage; the key store, where keys are on | Last applied commit per projection |

**Why there is no cycle.** A citation is made in two steps. The writer first asks the query service for `lookup_quote(src_9f, r1, "target 450 Wh/kg cells by 2028")` and gets back a proposal (source, revision, representation ID and selectors). It then commits the proposal; the commit engine re-checks the quote against the representation’s blob, read directly from storage, before opening the database transaction; the transaction rechecks the revision binding, access, erasure state and representation identity without waiting on storage. The commit engine therefore never calls another service.

### Control plane

The control plane holds configuration that changes rarely and must be versioned: tenants, principals and grants, access labels, embedding spaces, kind and relation-type schemas, and tenant settings. It is a separate service with an admin API exposed through the HTTP adapter. It validates and versions each change and commits it under the tenant’s head lock, with the same steps that the commit engine uses, so every catalog change is a commit with a catalog.changed event, ordered with the writes it governs. Data-plane components load its configuration by version and cache it; the control plane is never on the path of an ordinary read or write.

### Change feed

The change feed is a transactional outbox. Every commit writes its change-feed row in the same database transaction as its knowledge rows. Consumers pull: each one calls `subscribe(from_seq)` on the feed publisher, which always serves the events from the outbox table.

![Every commit writes the outbox; every consumer reads it through subscribe](images/02-change-feed.png)

*change feed · transactional outbox, consumers pull*

**Why the outbox row is in the commit.** If the feed were written after the commit, a crash between the two would leave c41 committed but never delivered, and anchors, projections and gardener agents would miss it.

**The provider trait.**

```
CommitSeq    64-bit integer, gap-free per tenant, in commit order
ChangeEvent  { tenant_id, seq: CommitSeq, commit_id, events[] }

OutboxReader                              the only source subscribe reads
  read(tenant, from: CommitSeq, max) -> events[]
  oldest_retained(tenant) -> CommitSeq

Subscribe                                 the one way TuskDB serves the feed
  subscribe(from: CommitSeq, after_commit, filter, consumer?) -> stream of ChangeEvent
  ack(consumer, seq, commit_id)            advances the caller’s cursor after checking the commit ID
```

The notation is language-neutral; the interface specification gives the exact schemas. The deployment configuration sets one value, `feed.outbox_retention`: how long rows are kept.

**Rules for every consumer.**

1. A consumer checkpoints the commit sequence number and its commit ID.
2. Delivery is at least once. Consumers deduplicate by commit ID and use sequence numbers for ordering. A different ID at a previously applied sequence requires rebuilding from a snapshot.
3. Order is guaranteed within a tenant only; nothing depends on order across tenants.
4. The outbox keeps every row until the retention period has ended. Events older than the outbox can be regenerated from the commits and the versioned rows. Pruning never waits for a consumer: one that falls behind the oldest kept event resynchronizes from a snapshot.

**Order is fixed at commit time.** A sequence number taken when a transaction starts is not enough: two transactions can commit in the opposite order, and a reader that has passed the later one would skip the earlier. The commit engine therefore assigns seq inside the commit, under the tenant’s head lock, so a tenant’s events become visible in seq order.

### Stores

| Store | Holds | Technology class |
| --- | --- | --- |
| Metadata DB | Entries, relations, aliases, redirects, sources, revisions, representations, embeddings, anchors, derivation edges, commits and the history head, change feed, sessions, grants, access labels, embedding spaces, blob records; later: rejected submissions, and bodies under the inline size limit | One metadata implementation on a SQLite (default), DuckDB or PostgreSQL driver, each passing the store conformance suite (components and modules, section 6.1). One database holds every tenant, with `tenant_id` leading every key; Metadata database pool below covers connections and the head lock. On PostgreSQL, commits run at READ COMMITTED under the tenant’s advisory lock |
| Object storage | Immutable blobs: raw bytes, page bodies, representation outputs | Any store with put, get, head, delete and list, and a put that fails if the object exists (`If-None-Match: *` on S3), which small blobs use. Larger ones are sent in parts of 8 MiB, at most 10,000 of them, so an object has at most 80 GB |
| Projections | Text index, vector index, graph engine, query cache | Replaceable; each rebuilt from the feed |

## Data ownership

Every kind of data has exactly one writer. Knowledge and sources change only through the commit engine and control data only through the control plane, each time in a commit, so every change, including system changes, appears in the change feed and in history.

| Data | Written by | On behalf of | Read by | Store |
| --- | --- | --- | --- | --- |
| Entries, properties, versioned block maps | Commit engine | Upper-layer writers | Query service, projection builders | Metadata DB |
| Relations, aliases, redirects | Commit engine | Upper-layer writers | Query service, projection builders | Metadata DB |
| Sources, revisions, origins | Commit engine | `capture` callers | Query service | Metadata DB |
| Representation records, extracted properties | Commit engine | Upper-layer extractors, through `put-representation` | Query service, re-anchoring worker | Metadata DB |
| Anchors, derivation edges | Commit engine | Writers through `cite`; the re-anchoring worker for statuses | Query service, re-anchoring worker, feed | Metadata DB |
| Embeddings | Commit engine | Upper-layer embedders, through `put-embeddings` | Query service; projection builders through it, for the vector index | Metadata DB |
| Commits, the history head, change feed | Commit engine; control plane for its own commits | Everyone | Feed publisher, query service | Metadata DB |
| Rejected submissions (later) | Commit engine | Writers whose commit was refused | Query service | Metadata DB |
| Tenants, principals, grants, access labels, embedding spaces, schemas, tenant settings | Control plane | Control plane, for administrators | Policy library, all components (configuration) | Metadata DB (control schema) |
| Feed cursors | Feed publisher | Feed consumers | Same | Metadata DB |
| Raw bytes, page bodies | Commit engine (`capture`, `put_blob`) | Writers and `capture` callers | Commit engine for mapped bodies, query service for reads, projection builders for indexing | Object storage |
| Representation outputs | Commit engine, through put\_blob | Upper-layer extractors | Query service, commit engine (quote checks), re-anchoring worker | Object storage |
| Search, vector, graph indexes; query cache | Projection builders | The feed | Query service | Projections |

### Rules

1. **Blobs are written first, given meaning second.** Blobs are put if absent, keyed by hash, but a blob means nothing until a commit references it. Unreferenced blobs are garbage.
2. **Every change is a commit with an author.** A new revision is a commit by whoever captured it, and a representation by the extractor that inserted it. What TuskDB does by itself, such as recording that an anchor went fuzzy, is a commit by a system principal (`process:re-anchor`).
3. **Projections are never a source of truth.** Deleting a projection loses nothing; it is rebuilt from a snapshot, the subsequent feed and the versioned data they reference.
4. **Grants are not knowledge.** Grants change only through the control plane’s admin API, never through knowledge commits, so a writer can never commit itself more rights.

## Key flows

Four flows cover almost all traffic: capture, write and cite, source update, and reads. Each is shown with the Northwind example; component names match the Components section.

### Write and cite

An ingest agent writes the roadmap summary and cites page 4 of the report.

![A citation is proposed by a read, then re-checked before the commit’s transaction](images/02-write-and-cite.png)

*write and cite · sequence across core services and stores*

1. The agent calls `open_session()` through MCP. The commit engine records the session and its base commit (c42).
2. The agent reads the extracted text through the query service, as of the session’s base (c42) plus the session’s own commits.
3. The agent asks the query service for `lookup_quote(src_9f, r1, "target 450 Wh/kg cells by 2028")`. The query service finds it on page 4 of `pdf-text@3` and returns a proposal naming the source, revision, representation ID and selectors.
4. The agent uploads the page body with `put_blob`; the commit engine writes it to object storage under its hash and returns an upload ID.
5. The agent calls `commit` with the body reference, a map assigning `b7` to bytes `[0, 42)`, properties, an `about` relation and the citation proposal.
6. The commit engine authorizes every update with the policy library, checks the map against the uploaded bytes, hashes the mapped text, re-checks the quote against the representation blob read from storage, and then, in one database transaction, checks the preconditions, writes the entry and its map, relation, anchor A1 and derivation edge, advances the history head to c43 and appends c43 to the change feed.
7. The feed publisher delivers c43; projection builders index the new page.

### Capture

1. A connector in the upper layer calls `capture` on the commit engine with one file, or a batch of up to 1,000, so a bulk import makes one commit per batch.
2. The commit engine hashes the bytes and puts the blob if it is absent.
3. It commits, with the connector as author, a new revision of the source for that origin, creating the source if the origin is new.
4. Nothing else happens in TuskDB. The feed delivers `source.revised`, and an extractor in the upper layer reads the bytes and inserts a representation with `put-representation`.

### Source update

1. `capture` records revision r2 of `src_9f`, as above.
2. An extractor in the upper layer reads r2, extracts its text and commits it with `put-representation`, labelled `pdf-text@3`.
3. A re-anchoring worker tries every anchor on `src_9f` against r2 and commits the new statuses (A1: fuzzy).
4. The feed delivers `source.revised`, `anchor.status_changed` and `upstream_changed(northwind-battery-roadmap b7)` to every consumer that subscribes, internal or upper-layer.

TuskDB’s work ends here. A subscriber can leave the page unchanged. In the Northwind example, the wiki’s gardener agent chooses to update the target and submits a separate commit through the normal write path.

### Reads

| Request | Path through the system |
| --- | --- |
| `cat /entries/northwind-battery-roadmap.md` | FUSE → query service: check membership in the unfiltered selection, authorize, fetch rows at the requested commit, fetch body from storage, return body and map together, then render front matter, markers and footnotes in the adapter |
| `ls /entries/energy/batteries/works_with=northwind-energy/` | With Acme’s domain and topic layout the codec emits three filters. `query` retains only readable partners inside the topic. The structured request uses the same steps |
| `ls develops/` from that selection | The bare relation requests distinct visible technology pages. `.fields/develops/` reports the available actions and counts separately. Opening `develops/lfp-battery.md` follows the relation and checks membership. Listing `develops=lfp-battery/` filters the partners |
| Save a live member found through either role | The file codec carries the opened ID and version to the commit path. The transaction checks rights, liveness and `entry-at`. A changed relation alone cannot redirect a save |
| `search("solid state cells")` | MCP → query service: the text projection for a text query, the vector projection for a query vector, with permission filters and any query steps inside the search; result states the commit it reflects |
| `SELECT * FROM kb_v1.relations WHERE type = 'develops'` | SQL endpoint → query service: rewritten onto published views, with the row filter that `security.policy` returns for the caller |
| `ls /history/northwind-energy/` | FUSE or S3 gateway → query service: list the commits that changed the entry from its versioned rows, each file a read at that commit; later, rejected/ lists the entry’s rejected submissions that have not expired |

**One entry namespace.** The file client or gateway pins the application’s grouping order and short field names. A layout value expands to a filter. A field name binds to one descriptor regardless of visible data. Multiple parents share one child ID and history. The query service alone determines membership, including the visible members with no group. It evaluates all steps at one snapshot with current visibility on each endpoint. A hop changes the set of IDs returned. Graph reads use the same edge rules when callers need the edges themselves. The [entry contract](05%20TuskDB%20interface%20specification.md#entry-namespace) also defines discovery, pagination and recursive enumeration. No directory writer or second membership store participates.

## Consistency and failure handling

A commit is real once its database transaction commits; everything else either happened before (blobs) and is harmless if orphaned, or happens after (feed, projections) and can be replayed. The change feed doubles as an outbox, so no event is lost between the commit and the feed.

### Guarantees by operation

| Operation | Guarantee | How a client gets read-your-writes |
| --- | --- | --- |
| `commit` | Atomic and durable; serializable with respect to the preconditions it states | The response carries the commit ID |
| `read`, files, entry queries, SQL | Consistent snapshot at one commit, from one read transaction on the metadata database | Nothing to do: a read sees every finished commit |
| Graph queries | Version 1 traverses metadata at a snapshot. A graph projection is a later option | Use the same snapshot rules as `read` |
| Search | Each index reports its applied commit | Pass `min_commit` to wait for all requested indexes |
| Change feed | Every commit delivered at least once, in commit order within a tenant; consumers apply each seq once | Resume from the last cursor |

### Failure cases

| Failure | What happens | Recovery |
| --- | --- | --- |
| Blob uploaded, commit refused or never sent | The blob is unreferenced | Collection deletes it once every holder (a session; later also a rejected submission) has expired |
| Commit transaction fails | Nothing changed; the client gets an error | Retry with the same idempotency key |
| Client times out after the commit succeeded | Unknown to the client | Retry with the same idempotency key returns the original commit |
| Feed publisher crashes | Committed rows wait in the change feed | Consumers reconnect and resume from their cursors |
| Projection builder crashes or falls behind | Search and graph answers lag; results report an older commit | Builder resumes from its last applied commit, or rebuilds from scratch |
| An extractor in the upper layer fails | No representation is inserted; the revision stays without one, and a quote cannot be looked up in it until one exists | The extractor runs again; a representation is keyed by (blob, producer@version, config), so inserting it twice is harmless |
| Re-anchoring falls behind | The new revision contributes no status until checked | Resume from the cursor. Each comparison names its revision, representation and matcher version, so completion order cannot change which revision a query selects |
| Object storage unavailable | Metadata reads, entry queries and SQL still work; page bodies, raw files and representations cannot be read; captures and commits that carry a new body fail | Clients retry; no metadata change is made without its blob |
| Metadata DB unavailable | Reads and writes fail with a retryable error | Clients retry with the same idempotency key. A restore to an earlier point is the only way history goes back; consumers detect it because subscribe checks the commit ID of their last seq |
| The process dies | A killed process recovers from SQLite’s write-ahead log, so each commit landed once or not at all | Start it again. If the operator restores the database to an earlier point, consumers learn of it because subscribe checks the commit ID of their last seq |
| Two merges of the same entry race | The second commit fails its write-conflict check; later, its updates are also kept as a rejected submission | The writer re-reads and decides |

## Security boundaries

Core services authenticate and authorize, and only core services hold store credentials. A compromised adapter can act only as the principals whose credentials it receives.

| Boundary | Rule |
| --- | --- |
| Client → adapter | Every request carries a credential: an API key, an OAuth token, S3 SigV4 keys or a database login. The adapter finds it and passes it on without judging it. |
| Adapter → core | The guard verifies the credential and checks its permissions on every call, whichever adapter sent it. The caller comes from the credential alone, so an adapter cannot name another caller or raise a permission. For an S3 request, which is signed instead of carrying a key, the adapter passes the signature and what it covers. |
| Core → policy library | Every read is filtered and every update authorized per entry. Derived data follows the both-ends rule: a relation, count or search hit is visible only if every entry it involves is visible. |
| Core → stores | Only core services hold database and storage credentials. Adapters have none. The SQL endpoint forwards queries to the query service, which runs them under a role that can read only the published views. The row filter comes from `security.policy`, as for every other read; the views hold no permission rule. |
| System principals | Re-anchoring, erasure and maintenance run as named system principals (`process:re-anchor`, `process:erasure`, `process:gc`), visible in history. They come with the workers that use them (steps 9 and 11), which create theirs in a tenant on first use; no request can create one. |
| Core → core | A request is checked once. A service hands its permit to the next, and nothing checks it again. (Later, between processes, a permit cannot travel, so the call carries the credential and the receiving guard checks it.) |

Agents act for people through credentials scoped down from that person’s grants, so an agent can never do more than the person it works for.

## Deployment, tenancy and scaling

**Decision: TuskDB is one program.** All components run in one `tuskdb-server` process and call each other in process. The metadata database is SQLite by default, or DuckDB or PostgreSQL. Blobs are on the local file system or in S3. No raw file is parsed inside the process: extraction runs in the upper layer.

The components are still separate modules with fixed boundaries, because that keeps each one understandable and testable. TuskDB never parses a raw file, and only the file adapter interprets Markdown block markers.

### What keeps it robust

- **Safe retries.** Use the same key for a commit or capture retry. Session operations, content-addressed uploads and acknowledgements follow their own retry rules in the interface specification.
- **Backpressure.** The commit engine rejects excess load with a retry-after signal instead of queueing without bound; feed consumers read at their own pace.
- **One trace per request.** A trace ID travels from the adapter through the commit to the feed events it produces, and every log line carries the commit ID.

### Extension points

| To add | Implement | Example |
| --- | --- | --- |
| An extractor | A client, in any language, that reads raw bytes and inserts representations with `put-representation` under its own principal | A Word-file extractor run by the team that needs it, labelling its output `docx-text@1` |
| A storage, key or identity backend | A Rust crate implementing the backend trait, enabled by a Cargo feature | A local file system blob store |
| A metadata database | A driver for the one metadata implementation, which keeps its schema and SQL, passes the store conformance suite and is enabled by a Cargo feature | A driver for another SQL database beside SQLite, DuckDB and PostgreSQL |
| A projection | A Rust crate implementing the Projection trait, run by its own projection builder | An OpenSearch index beside the built-in text index |
| An adapter | A client of the core API with no store access | A WebDAV adapter |
| A kind or relation type | A schema registered in the control plane | An Experiment kind with tested\_by relations |
| A reaction to changes | A client of the feed, in any language, that reads by `subscribe(from_seq)` under its own consumer name; webhooks, where wanted, are one such client in the upper layer | A gardener agent on upstream\_changed |

No code from tenants or third parties runs inside a TuskDB service; the components and modules document gives the rules for backends.

### Tenancy

A tenant is a namespace: its own history, entries, sources, grants and projections, sharing the same process. Blob keys are prefixed by tenant, so storage can also be split into one bucket per tenant where isolation rules require it. Deduplication of identical bytes happens only within a tenant.

### Client connections and sessions

This is the boundary between the upper layer and TuskDB. Tenants reach TuskDB only through its interface and never see the metadata database.

1. A client process keeps one multiplexed channel (HTTP/2 or gRPC) and sends many concurrent requests over it, so an agent framework running hundreds of agents opens a handful of channels, not hundreds.
2. Every call carries a credential. TuskDB derives the caller, its tenant and principal, from it.
3. A TuskDB session is a unit of agent work: a row in the metadata database with a base commit and an expiry. It holds no database connection, lock or transaction between calls, and it ends by expiry or close.
4. Admission protects the service and nothing more: one rate limit per tenant, set in the deployment configuration, and `rate_limited` (429) with a retry-after hint. A tenant may use one second’s requests at once. Priorities between workloads are for the upper layer to arrange by how fast it sends.
5. Every request carries a deadline, from the adapter to the store.

### Metadata database pool

This is internal to TuskDB. TuskDB alone connects to the metadata database, and nothing about a connection belongs to a tenant or a session.

1. One metadata database holds every tenant; `tenant_id` leads every key. TuskDB reaches it through one connection pool, sized in the deployment configuration. The driver (SQLite, DuckDB or PostgreSQL) decides only how a pooled connection is opened.
2. A connection is borrowed for one transaction, a commit or one snapshot read, and returned at once. The tenant appears only as a column value and as the key of its head lock.
3. A commit holds its connection in one write transaction from taking the head lock to commit. PostgreSQL takes a transaction-scoped advisory lock on the tenant, so tenants commit in parallel; SQLite and DuckDB have one writer for all tenants. A tenant suspended on PostgreSQL can still finish a commit that had already checked its access. A writer that waits longer than `metadata.writer_wait` (deployment configuration, 10 s by default) gets `overloaded`.
4. A writer waits in two queues before it borrows a connection: first behind the other writers of its tenant, then for its turn among all tenants, one at a time on SQLite and DuckDB and all connections but one on PostgreSQL. A tenant therefore uses at most one connection for writes, however many writers it has waiting. In a pool of two or more, waiting writers never block reads. `metadata.writer_wait` bounds the wait in the two queues together, and the wait for the head lock separately. Waiting for a pooled connection is bounded by the request's deadline, then answers `deadline_exceeded`.
5. Prepared statements are cached per connection, and a connection whose transaction cannot be rolled back is closed. So is a PostgreSQL connection whose statement was cancelled because its request stopped waiting: the server may act on the cancel request late, when the connection already serves another request. The request is sent again, with growing pauses, until the statement ends, because the server ignores one that arrives before the statement starts. A pooled connection that was lost, for example when PostgreSQL restarted, is replaced as the next transaction begins, so only a transaction that was already running fails with `overloaded`.
6. The `sslmode` of the PostgreSQL settings decides about encryption, for the requests that cancel a statement as well. `disable` never encrypts. `prefer`, the default, encrypts when the server can and accepts any certificate, so it does not protect against a server that poses as the database; TuskDB logs a warning at the start if PostgreSQL reports no encryption. `require` refuses a server that does not encrypt, or whose certificate is not for its host name from a trusted authority.

**Worked sizing (illustrative).** 500 agents each run a 20-minute session that commits 300 pages in batches of 30: 5,000 commits in 20 minutes, about 4 per second. If a commit holds a connection for 20 ms, the steady load needs fewer than one busy connection, so a pool of 16 leaves ample room for bursts. Captures and representations come on top: importing 100,000 files in capture batches of 1,000, with their representations inserted in commits of 100, adds about 1,100 commits, roughly 22 seconds of head-lock time at 20 ms each.

### Scaling limits

- **Commit rate per tenant.** A tenant’s commits serialize on its head lock, so its ceiling is roughly one commit per lock hold: about 50 per second if a commit holds the lock for 20 ms, about 200 at 5 ms. The worked sizing in the pooling section needs about 4 per second. Large sessions commit in batches, a capture call batches files, commit.max\_updates and commit.max\_bytes bound how long one commit holds the lock, and commits run one at a time. On SQLite the single write lock serializes the commits of all tenants together, so this ceiling is the whole database’s; PostgreSQL takes an advisory lock per tenant, so tenants commit in parallel. Group commit is deferred: if measurements ever show a tenant near the ceiling, it can be added inside the PostgreSQL driver, letting concurrent commits share one lock acquisition, each in its own savepoint so one that fails rolls back alone, without changing the commit pipeline. Independent workstreams need no separate history: they share the tenant’s one history, isolated by sessions and given their own slices by entry queries, as a semantic file system serves many virtual directories from one store.
- **Fan-out of re-anchoring.** A popular source with many anchors means many comparisons per new representation; the worker takes one source at a time and sends its statuses in calls of at most commit.max\_updates each.
- **Query caching (later).** Separate results by tenant, normalized steps, remaining filter and hop budgets, selection options, snapshot and effective access. Include the layout for grouped results and both file options for rendered listings. A permission class must include credential restrictions. Check current grants, labels, erasure and redaction before reuse, including historical reads. Bypass the cache if visibility cannot be established from its key and current metadata.
- **Small blobs on S3.** In version 1 every entry body is a blob, so a page read costs two storage requests, for the size and the bytes, which is a local file read with the default backend. Keeping bodies under `blob.inline_max` inline in the metadata database is a later item, built only if body reads from object storage measure slow (components and modules, section 6.3). Raw files and representations always go to object storage. Further performance work is deferred.

## Correctness: lessons from database systems

TuskDB is a database whose records are knowledge, so its correctness rests on mechanisms databases already proved, and it is verified the way database systems are verified. This section names each borrowed mechanism, states the invariants it protects, and sets out how they are tested.

### Borrowed mechanisms

| Database mechanism | Where it appears here | What it guarantees | Northwind example |
| --- | --- | --- | --- |
| Commit record in the log (write-ahead logging, transactional outbox) | The change-feed row is written in the same transaction as the commit | No committed change is ever missing from the feed; replaying the log rebuilds every derived structure | c41 reaches the feed even if the publisher crashed right after the commit |
| Multi-version snapshots (MVCC) | Commit IDs are snapshot versions; a query cursor also carries the session’s own visible commits | A reader sees whole commits, subject to current permissions and redactions | `/@c43/entries/system:cited_source_id=src_9f/` |
| Optimistic concurrency control | Preconditions checked when the commit runs | No lost updates; conflicts are reported, not merged silently | Step 4 of the overview’s walkthrough: the second agent gets a 409 |
| Snapshot isolation and serializable isolation | Default: the commit engine rolls a commit back when a commit outside the snapshot the writer read wrote one of its conflict keys after the base, so the first committer wins (snapshot-isolation-like). Opt-in: preconditions on everything read (serializable-like) | Write skew happens only when a writer accepts it | Two agents each delete one of two `works_with` relations, each assuming the other stays |
| Foreign keys and deferred constraints | Strong relations refuse deletion of their target | No strong relation points at a deleted entry | Deleting northwind-energy is refused while the roadmap’s strong `about` relation points at it |
| Unique constraints | Slugs and aliases per tenant | A name always means one entry | “Northwind” cannot be claimed by two entries |
| System catalog | Control-plane schemas, versioned | All components agree on kinds and relation types | `develops` means the same to writers, entry queries and the graph engine |
| Secondary indexes and materialized views | Projections and the query cache | Derived data is never the truth, is rebuildable, and states how current it is | Search answers carry the commit they reflect |
| Vacuum with a snapshot horizon | Blob collection deletes a pending blob only after all its holders expire, and a retired one in its next pass | No blob that is still reachable is deleted | Body blobs of an unfinished session survive until it expires |
| Write data first, then commit the pointer (shadow paging; Iceberg and Delta tables) | Blobs are put before the commit that references them | No two-phase commit across the database and S3; a crash leaves only unreferenced blobs | A failed commit after `put_blob` leaves garbage, never a dangling reference |
| Idempotent redo | Idempotency keys on commits; representations keyed by input, producer and config | Retries never duplicate work | A timed-out agent retries and gets c41 back |
| Expand-and-contract schema migration | Database and contract changes | An upgrade step that fails is undone without losing data | A new column is added, back-filled, then required |

### Invariants

These must hold at every commit. Each is enforced by one mechanism above, and each is checked by the tests below.

1. **I1 Referenced blobs exist.** All blobs required by readable committed versions exist. Retired content and reference-only inputs have no storage requirement.
2. **I2 The change feed is complete and ordered.** Each commit produces one logical feed item in tenant sequence order. Transport may redeliver it. Consumers apply each item once and rebuild from a snapshot after truncation.
3. **I3 The head moves only through valid commits.** A tenant’s history advances only by a commit whose write-conflict check and preconditions held when it committed.
4. **I4 Citations were true when made.** Each anchor’s quote occurred in its revision’s representation when cited. For an unredacted version, each current edge resolves to a mapped ID with the cited normalized text hash. A different hash makes the edge stale. An absent ID makes it dropped.
5. **I5 Names are unambiguous.** Every live slug or alias resolves to one live entry. No live name occurs twice and redirect chains have no cycles. A deletion closes the entry’s aliases in the same commit.
6. **I6 No dangling strong relations.** No strong relation points to a deleted entry.
7. **I7 Revisions are append-only.** No revision’s blob is ever replaced.
8. **I8 Projections equal a replay.** A projection at commit c holds the same content as one rebuilt from the log up to c. Approximate indexes, such as vector search, may rank results differently but must not hold different content.
9. **I9 No unauthorized disclosure.** No principal can read an entry, relation, count or search hit it is not allowed to read.

### Verification

| Method | Borrowed from | Checks |
| --- | --- | --- |
| Deterministic simulation of the data plane | FoundationDB | Whole-system runs with injected crashes, delays and reordering; any failing seed replays exactly |
| History checking against a live deployment | The Elle checker | Lost updates, write skew where a writer asked for serializable, reads older than `min_commit` |
| Projection equivalence tests | Testing of materialized view maintenance | I8: incremental projection versus a full rebuild at the same commit |
| Property-based tests | Standard practice | I4 and I5: quote found implies an exact anchor; merge then revert restores identity |

Version 1 relies on the invariant checkers, the property tests, the eight workflow scenarios and the seeded simulation. TLA+ models, Jepsen runs and staging come with [Several servers](09%20TuskDB%20later%20several%20servers.md).

**Known limits.** Lost updates are prevented by default; protection for what a writer only read is opt-in, so serializability is not automatic. There are no transactions across tenants.

## Open questions

- **Graph engine.** Which engine serves multi-hop queries, and how far may it lag the commit log?
- **Atomic multi-file writes over a mount.** A mount is a session, and each accepted change to a member is one commit (design overview, Semantic file system ideas). Whether a mount should also offer one commit over several files is open; until then that uses the commit API.
- **SQL surface.** Which tables and columns `kb_v1` publishes, and when a column change needs a new schema version.
- **Performance targets.** Commit rate per tenant, read latency per access protocol and projection lag need numbers before capacity planning.
