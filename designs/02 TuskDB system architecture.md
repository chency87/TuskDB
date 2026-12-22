# TuskDB: system architecture

Dec 22, 2026 · @Boss · Version 5.0, draft

**Scope.** This document describes the full design. Version 1 builds the single-binary deployment on SQLite; the distributed deployment, the Kafka copy of the feed, the SQL endpoint, the S3 gateway, per-blob keys, rejected submissions, the graph engine, the query cache and inline bodies come later (design overview, Version 1 and later).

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

TuskDB is three layers under the upper layer: adapters, core services and stores. Calls go only downward, one layer at a time, and the commit engine is the only component that writes knowledge, source, history or control data.

![Each layer calls only the layer below; only core services reach the stores](images/02-system-context.png)

*system context · four layers, one direction of calls*

| Boundary | May cross it | May not |
| --- | --- | --- |
| Upper layer → adapters | Any request with a valid credential, including `capture` from connectors | Direct access to the core, the database or the bucket |
| Adapters → core services | Core API calls with the caller’s principal and scope | Reading or writing a store; deciding anything (conflicts, permissions, merges) |
| Core services → stores | Commit engine writes metadata; Commit engine puts every blob; projection builders write projections; Query reads | Any other component writing metadata, except the feed publisher’s own cursors and relay position; any write that bypasses the change feed |
| Inside the core | Calls through the internal APIs listed under Components | Sharing tables across services except through the commit engine |

## Components

TuskDB has five adapters, a data plane, a control plane and three kinds of store. The data plane has two synchronous services (one for writes, one for reads), a policy library linked into both, and an asynchronous side driven by the change feed. Every dependency points one way: synchronous calls go down, and the only upward arrow is workers committing through the same commit engine as every other writer.

### Adapters

Each adapter authenticates the caller, translates the request into core API calls, and translates the answer back. None of them reads a store or decides anything on its own.

| Adapter | Protocol | Translates | Writes allowed |
| --- | --- | --- | --- |
| Files (the file tree, over MCP and HTTP as `ls`, `read_file` and `write_file`, and as a FUSE mount built on them) | Paths, and POSIX file operations | The shared file codec turns layout components, explicit filters and relation hops into `EntryQuery` requests. Other paths use resource reads, history, search and commits | ID-bound body and block map edits, with footnote definitions translated into `cite`; frontmatter per mode; new bytes under `/raw/` become `capture`; creating a derived file inserts a representation |
| S3 gateway | S3 API (ListObjectsV2, GetObject, PutObject) | The file codec maps entry prefixes to `EntryQuery` and checks membership before reads | An entry-file `PutObject` with `If-Match` commits its body, block map and any new citations together |
| MCP server | Model Context Protocol tools | The tools the design overview lists: sessions and `put_blob`, the reads (`search`, `read`, `query`, `graph`, `history`, `lookup_quote`, `provenance`, `explain`), the file tree (`ls`, `read_file`, `write_file`), `commit` and `capture` | Through `commit` and `capture` only |
| HTTP / SDK | REST and client libraries | One-to-one with the core API | Everything the core API allows |
| SQL endpoint (PostgreSQL deployments) | PostgreSQL wire protocol | Queries against published, read-only SQL tables | None |

### Core services

![Synchronous calls only go down; re-anchoring writes back through the commit engine](images/02-data-plane.png)

*data plane · how the core components connect*

| Component | Kind | Responsibility | Called by | Calls | State |
| --- | --- | --- | --- | --- | --- |
| Commit engine | Synchronous service (write path) | capture, sessions, put\_blob, commit: preconditions, identity, relations, citation checks, change feed; anchor statuses from the re-anchoring worker; blob collection and, where per-blob keys are on, key destruction (commit.maintenance). The only writer of knowledge, source, history and control data. | Adapters; the re-anchoring worker; the control plane (CommitCatalog) | Policy library; metadata DB primary; object storage (writes blobs, reads bodies to check block maps and representations to check quotes); the key store, where keys are on | Stateless |
| Query service | Synchronous service (read path) | `resolve`, `read`, `query`, `explain`, graph queries, search, history, `lookup_quote` | Adapters; the re-anchoring worker; projection builders | Policy library; replicas; projections; object storage | Stateless |
| Policy library | Library linked into both services | Authorizes every update; filters every read; applies the both-ends rule to derived data | In-process | Grants tables (read only), cached and invalidated by commit | Cache only |
| Feed publisher | Asynchronous | Serves the change feed in commit order. Every consumer, internal or upper-layer, reads it by subscribe(from\_seq), always served from the outbox; when a log system is configured, a relay also copies the outbox into it for consumers that read the log system directly | The re-anchoring worker, projection builders, upper-layer consumers | Metadata DB (change feed, cursors); the log system, if configured | Consumer cursors in the metadata DB; one relay leader per shard when a log system is used |
| Re-anchoring worker | Asynchronous, a feed consumer | When a revision, representation or anchor arrives, compares each earlier anchor with available later representations of that source and sends the statuses and candidates to the commit engine. It opens no raw file: it reads only stored representations | No one: it pulls from the feed | Feed publisher (subscribe); query service (`ListAnchorInputs` and representation reads), commit engine (`CommitAnchorStatus`) | Its feed cursor |
| Projection builders | Asynchronous, one per projection | Keep the text index and the vector index over the embeddings the upper layer committed current; later also a graph engine and a query cache. Rebuild from scratch on demand. They compute no embedding | No one: they pull from the feed | Feed publisher (subscribe); query service (versioned maps and committed embeddings); projections; object storage; the key store, where keys are on | Last applied commit per projection |

**Why there is no cycle.** A citation is made in two steps. The writer first asks the query service for `lookup_quote(src_9f, r1, "target 450 Wh/kg cells by 2028")` and gets back a proposal (source, revision, representation ID and selectors). It then commits the proposal; the commit engine re-checks the quote against the representation’s blob, read directly from storage, before opening the database transaction; the transaction rechecks the revision binding, access, erasure state and representation identity without waiting on storage. The commit engine therefore never calls another service.

### Control plane

The control plane holds configuration that changes rarely and must be versioned: tenants, principals and grants, access labels, embedding spaces, kind and relation-type schemas, and tenant settings. It is a separate service with an admin API exposed through the HTTP adapter. It validates and versions each change, then has the commit engine write it through one internal operation, CommitCatalog, so every catalog change is a commit with a catalog.changed event and the commit engine stays the only writer of knowledge, source, history and control data. Data-plane components load its configuration by version and cache it; the control plane is never on the path of an ordinary read or write.

### Change feed and log-system copy

The change feed is a transactional outbox. Every commit writes its change-feed row in the same database transaction as its knowledge rows. Consumers pull: each one calls `subscribe(from_seq)` on the feed publisher, which always serves the events from the outbox table. When a log system such as Kafka is configured, a relay also copies the outbox into it, for consumers that read the log system directly.

![Commits always write the outbox; subscribe reads it, Kafka gets an optional copy](images/02-change-feed.png)

*change feed · transactional outbox, optional Kafka copy, consumers pull*

**Why the commit side is not pluggable.** Writing c41 to the database and to Kafka as two separate writes cannot be atomic. If the process dies between them, c41 is committed but never delivered, and anchors, projections and gardener agents miss it. Keeping the outbox row in the commit transaction makes delivery reliable whether or not a Kafka copy sits behind it.

**The provider traits.**

```
CommitSeq    64-bit integer, gap-free per tenant, in commit order
ChangeEvent  { tenant_id, seq: CommitSeq, commit_id, events[] }

OutboxReader                              the only source subscribe reads
  read(tenant, from: CommitSeq, max) -> events[]
  oldest_retained(tenant) -> CommitSeq

FeedSink                                  optional; implemented once per log system
  publish(events[])                        durable when it returns; publishing the same commit ID again is harmless

Relay                                     runs only when a FeedSink is configured
  run(sink)                                copies rows of finished transactions in transaction order,
                                           and records its position after each publish

Subscribe                                 the one way TuskDB serves the feed
  subscribe(from: CommitSeq, after_commit, filter, consumer?) -> stream of ChangeEvent
  ack(consumer, seq, commit_id)            advances the caller’s cursor after checking the commit ID
```

The notation is language-neutral; the interface specification gives the exact schemas.

**Configuration.**

```
feed:
  sink: none                   # none | kafka: also copy the outbox into a log system
  partition_by: tenant         # in the log system, a tenant's events stay in one partition, in seq order
  outbox_retention: <duration> # rows kept after the relay, if any, has passed them
```

| Setup | Relay | Read by | Fits when |
| --- | --- | --- | --- |
| Outbox only (default) | None | Every consumer, through subscribe | Few consumers and moderate commit rates; fewest moving parts |
| Outbox plus a Kafka copy | Copies rows of finished transactions into topic partitions keyed by tenant | subscribe consumers as before; other consumers read Kafka directly, by offset | Many consumers, high fan-out, long retention, or integration with existing streaming systems |

**Rules for every consumer.**

1. subscribe consumers checkpoint the commit sequence number and its commit ID. A consumer that reads Kafka directly tracks Kafka offsets but ignores any (tenant, commit_id) it has already applied, so it can move to subscribe, or back, using the last acknowledged sequence and commit ID. Kafka cannot seek to one tenant’s seq inside a shared partition, which is why subscribe never reads it.
2. Delivery is at least once. Consumers deduplicate by commit ID and use sequence numbers for ordering. A different ID at a previously applied sequence requires rebuilding from a snapshot.
3. Order is guaranteed within a tenant only; nothing depends on order across tenants.
4. The outbox keeps every row until the relay, if one runs, has passed it and the retention period has ended, so a lost topic can be refilled from the outbox, and events older than the outbox can be regenerated from the commits and the versioned rows. Pruning never waits for a consumer: one that falls behind the oldest kept event resynchronizes from a snapshot.

**Order is fixed at commit time.** A sequence number taken when a transaction starts is not enough: two transactions can commit in the opposite order, and a reader that has passed the later one would skip the earlier. The commit engine therefore assigns seq inside the commit, under the lock on the tenant’s head row, so a tenant’s events become visible in seq order. The relay, which copies the outbox of every tenant, meets the same problem across tenants, so each outbox row records its transaction ID, and the relay copies only rows whose transaction is older than the oldest one still running. Every such transaction has finished, so no row can appear behind the relay later.

Adding or removing the Kafka copy never stops commits or consumers: start the relay from the oldest retained outbox row, let it catch up, and let consumers that want Kafka move to it by their last seq. subscribe consumers notice nothing, because subscribe always reads the outbox.

### Stores

| Store | Holds | Technology class |
| --- | --- | --- |
| Metadata DB | Entries, relations, aliases, redirects, sources, revisions, representations, embeddings, anchors, derivation edges, commits and the history head, change feed, sessions, grants, access labels, embedding spaces, blob records; later: rejected submissions, and bodies under the inline size limit | Any database with a provider that passes the store conformance suite (components and modules, section 6.1). SQLite is the default provider: one database file per tenant in WAL mode, where the tenant’s single write connection is the head lock. PostgreSQL is the provider for the distributed deployment: commits run at READ COMMITTED under a row lock on the tenant’s head, and physical replication feeds the standby and the replicas. Others, such as DuckDB, are added the same way |
| Object storage | Immutable blobs: raw bytes, page bodies, representation outputs | Any store with get, put, delete, list; conditional writes are not needed because blobs are content-addressed and never change (S3, R2, MinIO, GCS) |
| Projections | Text index, vector index, graph engine, query cache | Replaceable; each rebuilt from the feed |

## Data ownership

Every kind of data has exactly one writer. Knowledge, source, history and control data change only through the commit engine, so every change, including system changes, appears in the change feed and in history.

| Data | Written by | On behalf of | Read by | Store |
| --- | --- | --- | --- | --- |
| Entries, properties, versioned block maps | Commit engine | Upper-layer writers | Query service, projection builders | Metadata DB |
| Relations, aliases, redirects | Commit engine | Upper-layer writers | Query service, projection builders | Metadata DB |
| Sources, revisions, origins | Commit engine | `capture` callers | Query service | Metadata DB |
| Representation records, extracted properties | Commit engine | Upper-layer extractors, through `put-representation` | Query service, re-anchoring worker | Metadata DB |
| Anchors, derivation edges | Commit engine | Writers through `cite`; the re-anchoring worker for statuses | Query service, re-anchoring worker, feed | Metadata DB |
| Embeddings | Commit engine | Upper-layer embedders, through `put-embeddings` | Query service; projection builders through it, for the vector index | Metadata DB |
| Commits, the history head, sessions, change feed | Commit engine | Everyone | Feed publisher, query service | Metadata DB |
| Rejected submissions | Commit engine | Writers whose commit was refused | Query service | Metadata DB |
| Tenants, principals, grants, access labels, embedding spaces, schemas, tenant settings | Commit engine, through CommitCatalog | Control plane, for administrators | Policy library, all components (configuration) | Metadata DB (control schema) |
| Feed cursors | Feed publisher | Feed consumers | Same | Metadata DB |
| Raw bytes, page bodies | Commit engine (`capture`, `put_blob`) | Writers and `capture` callers | Commit engine for mapped bodies, query service for reads, projection builders for indexing | Object storage |
| Representation outputs | Commit engine, through put\_blob | Upper-layer extractors | Query service, commit engine (quote checks), re-anchoring worker | Object storage |
| Search, vector, graph indexes; query cache | Projection builders | The feed | Query service | Projections |

### Rules

1. **Blobs are written first, given meaning second.** Blobs are put if absent, keyed by hash, but a blob means nothing until a commit references it. Unreferenced blobs are garbage.
2. **System changes are commits too.** A new revision or an anchor going fuzzy is a commit by a system principal (`process:capture`, `process:re-anchor`), so history shows it. A representation is a commit by the extractor that inserted it.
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
4. The agent uploads the page body with `put_blob`; the commit engine writes it to object storage under its hash.
5. The agent calls `commit` with the body reference, a map assigning `b7` to bytes `[0, 42)`, properties, an `about` relation and the citation proposal.
6. The commit engine authorizes every update with the policy library, checks the map against the uploaded bytes, hashes the mapped text, re-checks the quote against the representation blob read from storage, and then, in one database transaction, checks the preconditions, writes the entry and its map, relation, anchor A1 and derivation edge, advances the history head to c43 and appends c43 to the change feed.
7. The feed publisher delivers c43; projection builders index the new page.

### Capture

1. A connector in the upper layer calls `capture` on the commit engine with one file, or a batch of up to 1,000, so a bulk import makes one commit per batch.
2. The commit engine hashes the bytes and puts the blob if it is absent.
3. It commits, as `process:capture`, a new revision of the source for that origin, creating the source if the origin is new.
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
| `cat /entries/northwind-battery-roadmap.md` | FUSE → query service: check membership in the unfiltered selection, authorize, fetch rows from a replica at the requested commit, fetch body from storage, return body and map together, then render front matter, markers and footnotes in the adapter |
| `ls /entries/energy/batteries/works_with=northwind-energy/` | With Acme’s domain and topic layout the codec emits three filters. `query` retains only readable partners inside the topic. The structured request uses the same steps |
| `ls develops/` from that selection | The bare relation requests distinct visible technology pages. `.fields/develops/` reports the available actions and counts separately. Opening `develops/lfp-battery.md` follows the relation and checks membership. Listing `develops=lfp-battery/` filters the partners |
| Save a live member found through either role | The file codec carries the opened ID and version to the commit path. The transaction checks rights, liveness and `entry-at`. A changed relation alone cannot redirect a save |
| `search("solid state cells")` | MCP → query service: the text projection for a text query, the vector projection for a query vector, with permission filters inside the search; result states the commit it reflects |
| `SELECT * FROM kb_v1.relations WHERE type = 'develops'` | SQL endpoint → query service: rewritten onto published views with row filters for the principal |
| `ls /history/northwind-energy/` | FUSE or S3 gateway → query service: list the commits that changed the entry from its versioned rows, each file a read at that commit; rejected/ lists the entry’s rejected submissions that have not expired |

**One entry namespace.** The file client or gateway pins the application’s grouping order and short field names. A layout value expands to a filter. A field name binds to one descriptor regardless of visible data. Multiple parents share one child ID and history. The query service alone determines membership, including the visible members with no group. It evaluates all steps at one snapshot with current visibility on each endpoint. A hop changes the set of IDs returned. Graph reads use the same edge rules when callers need the edges themselves. The [entry contract](05%20TuskDB%20interface%20specification.md#entry-namespace) also defines discovery, pagination and recursive enumeration. No directory writer or second membership store participates.

## Consistency and failure handling

A commit is real once its database transaction commits; everything else either happened before (blobs) and is harmless if orphaned, or happens after (feed, projections) and can be replayed. The change feed doubles as an outbox, so no event is lost between the commit and the feed.

### Guarantees by operation

| Operation | Guarantee | How a client gets read-your-writes |
| --- | --- | --- |
| `commit` | Atomic and durable; serializable with respect to the preconditions it states | The response carries the commit ID |
| `read`, files, entry queries, SQL | Consistent snapshot at one commit; served from a replica, or in the single binary from a read transaction on the tenant’s file | Pass `min_commit`; the query service waits until a replica has applied that commit, up to a timeout |
| Graph queries | Version 1 traverses metadata at a snapshot. A graph projection is a later option | Use the same snapshot rules as `read` |
| Search | Each index reports its applied commit | Pass `min_commit` to wait for all requested indexes |
| Change feed | Every commit delivered at least once, in commit order within a tenant; consumers apply each seq once | Resume from the last cursor |

### Failure cases

| Failure | What happens | Recovery |
| --- | --- | --- |
| Blob uploaded, commit refused or never sent | The blob is unreferenced | Collection deletes it once every holder (session, rejected submission) has expired |
| Commit transaction fails | Nothing changed; the client gets an error | Retry with the same idempotency key |
| Client times out after the commit succeeded | Unknown to the client | Retry with the same idempotency key returns the original commit |
| Feed publisher crashes | Committed rows wait in the change feed | Consumers reconnect to another instance and resume from their cursors; the relay leader restarts from its recorded position |
| Projection builder crashes or falls behind | Search and graph answers lag; results report an older commit | Builder resumes from its last applied commit, or rebuilds from scratch |
| An extractor in the upper layer fails | No representation is inserted; the revision stays without one, and a quote cannot be looked up in it until one exists | The extractor runs again; a representation is keyed by (blob, producer@version, config), so inserting it twice is harmless |
| Re-anchoring falls behind | The new revision contributes no status until checked | Resume from the cursor. Each comparison names its revision, representation and matcher version, so completion order cannot change which revision a query selects |
| Object storage unavailable | Metadata reads, entry queries and SQL still work; page bodies, raw files and representations cannot be read; captures and commits that carry a new body fail | Clients retry; no metadata change is made without its blob |
| Metadata DB primary unavailable (PostgreSQL) | All writes fail; reads continue from replicas at their last commit | Failover to the synchronous standby, which holds every acknowledged commit. Read replicas and the feed publisher replicate from that standby, never from the primary, so no reader or consumer can have seen a commit the standby lacks. A restore to an earlier point is the only way history goes back; consumers detect it because subscribe checks the commit ID of their last seq |
| Single binary: the process dies, or the host is lost | A killed process recovers from SQLite’s write-ahead log, so each commit landed once or not at all. A lost host loses what was not yet copied off it | TuskDB provides a `backup` operation that writes a consistent copy of a tenant’s file, and it detects a restore: consumers learn of one because subscribe checks the commit ID of their last seq. When backups run, where they are kept and for how long is the operator’s management, and so is anything tighter: a log-shipping tool beside the binary, or a provider with synchronous replication, such as PostgreSQL. The recovery point is whatever that schedule gives |
| Two merges of the same entry race | The second commit fails its write-conflict check; its updates are kept as a rejected submission | The writer re-reads and decides |

## Security boundaries

Adapters authenticate, core services authorize, and only core services hold store credentials. A compromised adapter can act only as the principals whose credentials it receives.

| Boundary | Rule |
| --- | --- |
| Client → adapter | Every request carries a credential: an API key, an OAuth token, S3 SigV4 keys or a database login. The adapter verifies it and passes the principal and credential scope to the core. |
| Adapter → core | Core services re-check the scope on every call; an adapter cannot raise it. |
| Core → policy library | Every read is filtered and every update authorized per entry. Derived data follows the both-ends rule: a relation, count or search hit is visible only if every entry it involves is visible. |
| Core → stores | Only core services hold database and storage credentials. Adapters have none. The SQL endpoint forwards queries to the query service, which runs them on replicas under a role that can read only the published views, with row filters for the principal. |
| System principals | Capture, re-anchoring, erasure and maintenance run as named system principals (`process:capture`, `process:re-anchor`, `process:erasure`, `process:gc`), visible in history. |

Agents act for people through credentials scoped down from that person’s grants, so an agent can never do more than the person it works for.

## Deployment, tenancy and scaling

**Decision: every component is its own unit of code, and there are two ways to deploy them.** The components are separate modules, and separate crates once units are deployed apart, behind the same contracts in both, so nothing in the design depends on which one runs.

| Deployment | Units | Metadata database | Fits |
| --- | --- | --- | --- |
| Single binary (default) | All components in one `tuskdb` process, calling each other in process. No file is parsed inside it: extraction runs in the upper layer | SQLite by default, or another embedded provider | Development, product builders, small and single-node deployments |
| Distributed | Each component is its own deployment unit, as the table below lists | PostgreSQL with a synchronous standby and replicas, or another provider that several processes can open | Deployments that need failover, read scaling or separate credentials per unit |

The single binary is not a reduced version: it runs the same commit pipeline, feed and projections, and passes the same workflow tests. It gives up only what one node cannot give: failover without loss, read replicas, and separate credentials per unit. Moving from it to the distributed deployment is a data migration of each tenant’s rows, run by `tools/migrate`, not a redesign.

The rest of this section describes the distributed deployment, where the parts fail differently, scale differently and need different credentials.

### Deployment units

| Unit | Contains | Why it is separate | Scales by | Store credentials |
| --- | --- | --- | --- | --- |
| Adapters | S3 gateway, MCP server, HTTP API, SQL endpoint, each deployed on its own; FUSE runs on the client and calls the HTTP API | Public-facing; each protocol releases on its own schedule | Instances per adapter | None |
| Commit engine | Commit pipeline, capture, blob collection and, where keys are on, key destruction | Sole writer of knowledge, source, history and control data on the primary; its latency is the commit path | Stateless instances; throughput bounded by the DB primary | DB primary (read and write); object storage (put, get, delete); key store (create, use and destroy data keys), only where per-blob keys are on |
| Query service | Reads, entry queries, graph queries, search, lookup\_quote | Replicas serve the data after a primary progress check for current access | Stateless instances plus DB replicas | DB replicas (read); projections (read); object storage (get); key store (use data keys), only where per-blob keys are on |
| Feed publisher | Relay, subscribe streams, consumer cursors | Long-lived subscribe streams must not compete with request traffic; the relay needs one leader per shard | Instances for subscribe streams; relay leaders by tenant shard | A replica of the synchronous standby (outbox); the primary (feed cursors, relay position); the log system, when configured |
| Re-anchoring worker | The feed consumer that compares anchors with new representations | It can lag or restart without touching the commit path | Instances per tenant shard | None: it reads anchors and representation text through the query service and writes through the commit engine |
| Projection builders | One deployment per projection | Each projection can be upgraded, rebuilt or replaced alone | Per projection | Its own projection store; object storage (get); key store (use data keys), only where per-blob keys are on. It reads committed embeddings through the query service |
| Control plane | Tenants, grants, access labels, embedding spaces, schemas, tenant settings | Admin-only; changes are versioned and rolled out to the data plane | Instances | DB replicas (read); its writes go through the commit engine |

TuskDB never parses a raw file, and only the file adapter interprets Markdown block markers. Extraction, with its untrusted input, its crashes and its hangs, happens in the upper layer’s own processes.

### What keeps the split robust

- **Versioned contracts.** Internal APIs and feed events have published schemas and stay backward compatible for at least one release, so units deploy independently.
- **Safe retries.** Use the same key for a commit or capture retry. Session operations, content-addressed uploads and acknowledgements follow their own retry rules in the interface specification.
- **Backpressure.** The commit engine rejects excess load with a retry-after signal instead of queueing without bound; feed consumers read at their own pace.
- **One trace per request.** A trace ID travels from the adapter through the commit to the feed events it produces, and every log line carries the commit ID.
- **Migrations without downtime.** Database schema changes are expanded first and contracted only after every unit runs the new version.

### Extension points

| To add | Implement | Example |
| --- | --- | --- |
| An extractor | A client, in any language, that reads raw bytes and inserts representations with `put-representation` under its own principal | A Word-file extractor run by the team that needs it, labelling its output `docx-text@1` |
| A storage, log-system, key or identity backend | A Rust crate implementing the backend trait, enabled by a Cargo feature | A local file system blob store |
| A metadata database | A Rust crate implementing the store traits (MetadataStore, SnapshotStore, OutboxReader, CursorStore, CatalogReader and CatalogStore) that passes the store conformance suite, enabled by a Cargo feature | A DuckDB provider beside SQLite and PostgreSQL |
| A projection | A Rust crate implementing the Projection trait, run by its own projection builder | An OpenSearch index beside the built-in text index |
| An adapter | A client of the core API with no store access | A WebDAV adapter |
| A kind or relation type | A schema registered in the control plane | An Experiment kind with tested\_by relations |
| A reaction to changes | A client of the feed, in any language, that reads by `subscribe(from_seq)` under its own consumer name; webhooks, where wanted, are one such client in the upper layer | A gardener agent on upstream\_changed |

No code from tenants or third parties runs inside a TuskDB service; the components and modules document gives the rules for backends.

### Tenancy

A tenant is a namespace: its own history, entries, sources, grants and projections, sharing deployment units. Blob keys are prefixed by tenant, so storage can also be split into one bucket per tenant where isolation rules require it. Deduplication of identical bytes happens only within a tenant.

### Connections, sessions and pools

TuskDB behaves like a database server behind a connection pool: each agent or person holds a cheap logical session, while the scarce physical resources (database connections, storage connections) are pooled, admitted under one rate limit per tenant, and released after every call.

![Hundreds of agent sessions share a few dozen database connections](images/02-connections-and-pools.png)

*connections and pools · from clients to stores*

| Database pooling idea | TuskDB equivalent |
| --- | --- |
| Client connection | One multiplexed channel per client process (HTTP/2 or gRPC), carrying many concurrent requests |
| Server-side session | A logical session: a row with base commit and expiry. It holds no connection, lock or memory between calls |
| Transaction pooling (as in PgBouncer) | A database connection is checked out for one transaction (a commit, or one snapshot query) and returned immediately |
| `max_connections` and per-user limits | One rate limit per tenant, set by the operator; finer quotas are the operator’s to build on the metrics |
| Checkout timeout | Queue wait bounded by the request’s remaining deadline; then `overloaded` (503) with a retry-after hint; a tenant over its rate limit gets `rate_limited` (429) |
| Statement timeout | A deadline on every request, carried from adapter to store |
| Idle connection reaping | Session expiry; pending blobs of expired sessions are collected |
| Prepared statements | Reuse parameterized SQL by logical query shape and provider dialect |
| Connection validation | Health checks on pooled connections and backends |

**Worked sizing (illustrative).** 500 agents each run a 20-minute session that commits 300 pages in batches of 30: 5,000 commits in 20 minutes, about 4 per second. If a commit holds a primary connection for 20 ms, the steady load needs fewer than one busy connection, so four write instances with 16 connections each leave ample room for bursts. Reads go to replicas through their own pools and never compete with commits for primary connections. Captures and representations come on top: importing 100,000 files in capture batches of 1,000, with their representations inserted in commits of 100, adds about 1,100 commits, roughly 22 seconds of head-lock time at 20 ms each.

**Rules.**

1. A session never holds a database connection, lock or open transaction between calls; the head lock is held only inside one commit transaction.
2. Each pool belongs to one deployment unit and one purpose: primary connections for commits, replica connections for reads, storage connections for blobs.
3. Admission protects the service and nothing more: one rate limit per tenant, set in the deployment configuration, and refusal with a retry-after hint when the service is full. Priorities between workloads, such as people ahead of ingest pipelines, are for the upper layer to arrange by how fast it sends.
4. Every request carries a deadline; waiting for admission or for a pooled connection never outlives it.
5. Client SDKs keep one channel per process and pool requests over it, so an agent framework running hundreds of agents opens a handful of connections, not hundreds.

### Scaling limits

- **Commit rate per tenant.** A tenant’s commits serialize on its head row, so its ceiling is roughly one commit per lock hold: about 50 per second if a commit holds the lock for 20 ms, about 200 at 5 ms. The worked sizing in the pooling section needs about 4 per second. Large sessions commit in batches, a capture call batches files, commit.max\_updates and commit.max\_bytes bound how long one commit holds the lock, and commits run one at a time. Group commit is deferred: if measurements ever show a tenant near the ceiling, it can be added inside the PostgreSQL provider, letting concurrent commits share one lock acquisition, each in its own savepoint so one that fails rolls back alone, without changing the commit pipeline. Independent workstreams need no separate history: they share the tenant’s one history, isolated by sessions and given their own slices by entry queries, as a semantic file system serves many virtual directories from one store.
- **Fan-out of re-anchoring.** A popular source with many anchors means many comparisons per new representation; the worker takes one source at a time and sends its statuses in calls of at most commit.max\_updates each.
- **Query caching (later).** Separate results by tenant, normalized steps, remaining filter and hop budgets, selection options, snapshot and effective access. Include the layout for grouped results and both file options for rendered listings. A permission class must include credential restrictions. Check current grants, labels, erasure and redaction before reuse, including historical reads. Bypass the cache if visibility cannot be established from its key and current metadata.
- **Small blobs on S3.** In version 1 every entry body is a blob, so a page read costs one storage request, which is a local file read with the default backend. Keeping bodies under `blob.inline_max` inline in the metadata database is a later item, built only if body reads from object storage measure slow (components and modules, section 6.3). Raw files and representations always go to object storage. Further performance work is deferred.

## Correctness: lessons from database systems

TuskDB is a database whose records are knowledge, so its correctness rests on mechanisms databases already proved, and it is verified the way database systems are verified. This section names each borrowed mechanism, states the invariants it protects, and sets out how they are tested.

### Borrowed mechanisms

| Database mechanism | Where it appears here | What it guarantees | Northwind example |
| --- | --- | --- | --- |
| Commit record in the log (write-ahead logging, transactional outbox) | The change-feed row is written in the same transaction as the commit | No committed change is ever missing from the feed; replaying the log rebuilds every derived structure | c41 reaches the feed even if the publisher crashed right after the commit |
| Multi-version snapshots (MVCC) | Commit IDs are snapshot versions; a query cursor also carries the session’s own visible commits | A reader sees whole commits, subject to current permissions and redactions | `/@c43/entries/system:cited_source_id=src_9f/` |
| Optimistic concurrency control | Preconditions checked when the commit runs | No lost updates; conflicts are reported, not merged silently | Step 4 of the overview’s walkthrough: the second agent gets a 409 |
| Snapshot isolation and serializable isolation | Default: the commit engine rolls a commit back when another session wrote one of its conflict keys after the session’s base, so the first committer wins (snapshot-isolation-like). Opt-in: preconditions on everything read (serializable-like) | Write skew happens only when a writer accepts it | Two agents each delete one of two `works_with` relations, each assuming the other stays |
| Foreign keys and deferred constraints | Strong relations refuse deletion of their target | No citation or `about` relation points at nothing | Deleting `src_9f` is refused while A7 exists, except through erasure |
| Unique constraints | Slugs and aliases per tenant | A name always means one entry | “Northwind” cannot be claimed by two entries |
| System catalog | Control-plane schemas, versioned | All components agree on kinds and relation types | `develops` means the same to writers, entry queries and the graph engine |
| Secondary indexes and materialized views | Projections and the query cache | Derived data is never the truth, is rebuildable, and states how current it is | Search answers carry the commit they reflect |
| Vacuum with a snapshot horizon | Blob collection deletes a pending blob only after all its holders expire, and a retired blob only after the backup retention delay | No blob that is still reachable is deleted | Body blobs of an unfinished session survive until it expires |
| Write data first, then commit the pointer (shadow paging; Iceberg and Delta tables) | Blobs are put before the commit that references them | No two-phase commit across the database and S3; a crash leaves only unreferenced blobs | A failed commit after `put_blob` leaves garbage, never a dangling reference |
| Idempotent redo | Idempotency keys on commits; representations keyed by input, producer and config | Retries never duplicate work | A timed-out agent retries and gets c41 back |
| Expand-and-contract schema migration | Database and contract changes | Rolling upgrades with no downtime | A new column is added, back-filled, then required |

### Invariants

These must hold at every commit. Each is enforced by one mechanism above, and each is checked by the tests below.

1. **I1 Referenced blobs exist.** All blobs required by readable committed versions exist. Retired content and reference-only inputs have no storage requirement.
2. **I2 The change feed is complete and ordered.** Each commit produces one logical feed item in tenant sequence order. Transport may redeliver it. Consumers apply each item once and rebuild from a snapshot after truncation.
3. **I3 The head moves only through valid commits.** A tenant’s history advances only by a commit whose write-conflict check and preconditions held when it committed.
4. **I4 Citations were true when made.** Each anchor’s quote occurred in its revision’s representation when cited. For an unredacted version, each current edge resolves to a mapped ID with the cited normalized text hash. A different hash makes the edge stale. An absent ID makes it dropped.
5. **I5 Names are unambiguous.** Every live slug or alias resolves to one live entry. No live name occurs twice and redirect chains have no cycles.
6. **I6 No dangling strong relations.** No strong relation points to a deleted entry.
7. **I7 Revisions are append-only.** No revision’s blob is ever replaced.
8. **I8 Projections equal a replay.** A projection at commit c holds the same content as one rebuilt from the log up to c. Approximate indexes, such as vector search, may rank results differently but must not hold different content.
9. **I9 No unauthorized disclosure.** No principal can read an entry, relation, count or search hit it is not allowed to read.

### Verification

| Method | Borrowed from | Checks |
| --- | --- | --- |
| Formal specification of the commit protocol, garbage collection and erasure (TLA+) | AWS’s use of TLA+ for S3 and DynamoDB designs | Later, with the distributed deployment: I1, I2, I3 and I7 under crashes and concurrency |
| Deterministic simulation of the data plane | FoundationDB | Whole-system runs with injected crashes, delays and reordering; any failing seed replays exactly |
| History checking against a live deployment (Jepsen later, with the distributed deployment) | Jepsen and the Elle checker | Lost updates, write skew where a writer asked for serializable, reads older than `min_commit` |
| Projection equivalence tests | Testing of materialized view maintenance | I8: incremental projection versus a full rebuild at the same commit |
| Property-based tests | Standard practice | I4 and I5: quote found implies an exact anchor; merge then revert restores identity |
| Fault injection in staging | Chaos engineering | Feed leader loss, database failover, storage outage; all invariants re-checked afterwards |

Version 1 relies on the invariant checkers, the property tests, the eight workflow scenarios and the seeded simulation. The TLA+ models, the Jepsen runs and fault injection in staging come with the distributed deployment.

**Known limits.** Lost updates are prevented by default; protection for what a writer only read is opt-in, so serializability is not automatic. There are no transactions across tenants.

## Open questions

- **Graph engine.** Which engine serves multi-hop queries, and how far may it lag the commit log?
- **Atomic multi-file writes over a mount.** A mount is a session, and each accepted change to a member is one commit (design overview, Semantic file system ideas). Whether a mount should also offer one commit over several files is open; until then that uses the commit API.
- **SQL surface.** Which tables and columns `kb_v1` publishes, and when a column change needs a new schema version.
- **When to add the Kafka copy.** At what consumer count and fan-out should a deployment add the log-system copy beside subscribe?
- **Performance targets.** Commit rate per tenant, read latency per access protocol and projection lag need numbers before capacity planning.
