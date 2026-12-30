# TuskDB: components and modules

Dec 22, 2026 · @Boss · Version 5.0, draft

**Scope.** This document describes the full design. Version 1 builds the part the design overview lists (Version 1 and later), as one program; what needs several servers is in [Several servers](09%20TuskDB%20later%20several%20servers.md).

## 1. Purpose and scope

This document fixes the internal structure of every TuskDB component: its layers, its modules, the design pattern each module follows, how backends extend it, and which module may depend on which. The goal is that any part (a storage backend, a projection, a protocol) can be replaced or extended without changing the parts around it.

| Field | Value |
| --- | --- |
| Standard | IEEE 1016-2009: composition, logical, dependency and interface viewpoints |
| Version | 5.0, draft |
| Implementation language | Rust for core services, adapters, and backends; TypeScript only for a frontend. Contracts are language-neutral, so clients in any language can use them |
| Builds on | [System architecture](02%20TuskDB%20system%20architecture.md) (components and boundaries) |
| Feeds into | [Data design](04%20TuskDB%20data%20design%20IEEE%201016.md) (persistence behind the storage provider traits); the API specification (contracts named here) |
| Prior art | PostgreSQL’s [table access method](https://www.postgresql.org/docs/current/tableam.html) interface, [setting contexts](https://www.postgresql.org/docs/current/view-pg-settings.html), system views and replicas that read the log from their last position; DuckDB’s system functions. A module that follows one of them says so in its section |

**Scope.** Only TuskDB modules appear here. Upper-layer modules (ingest agents, gardeners, wiki-specific kinds and rules) are clients of the adapters and are never imported by any module below.

**Terms.**

| Term | Meaning |
| --- | --- |
| Provider trait | A Rust trait through which a component reaches the outside world: storage, keys, identity. Application code depends on the trait, never on a technology |
| Provider | An implementation of a provider trait, such as the metadata store with its SQLite, DuckDB and PostgreSQL drivers, or a blob backend. Only the metadata store holds metadata-store credentials; a provider is compiled in and must pass the conformance suite, whoever wrote it |
| Backend trait and backend | A provider trait that others may implement and an operator chooses once per deployment, such as BlobStore; a backend is one implementation of it, compiled in (section 6.1) |
| Extractor | A program in the upper layer that reads raw bytes and inserts representations through the core API. It is a client like any other and no part of TuskDB (section 6.2) |

## 2. Layering model

Every core service has the same five layers. The domain sits in the middle and performs no I/O; everything that touches storage, networks or protocols is at the edge, behind a provider trait or in the API layer.

![Dependencies point inward: the domain knows nothing about storage or protocols](images/03-layering.png)

*layering · the same five layers inside every service*

| Layer | Holds | Depends on | Never |
| --- | --- | --- | --- |
| API | Decoding and encoding of core API calls; the guard in front of each operation; for adapters, protocol codecs | Application | Contains a business rule |
| Application | Use cases: the commit pipeline, session handling, re-anchoring and projection runners, entry query execution | Domain, common library, provider traits | Calls a database, bucket or broker directly |
| Domain | Rules of this component: update handlers, identity, citations, re-anchoring | Common library | Performs I/O |
| Provider traits | Traits the application needs: its own (`MetadataStore`, `SnapshotStore`) and backend traits (`BlobStore`, `KeyManager`) | Common library types | Contains an implementation |
| Providers | The metadata store with its database drivers; backends such as S3 or a key service | The trait they implement | Are called except through their trait |

The composition root is the only code that chooses providers, backends included. Swapping S3 for a local file system changes configuration in that root and nothing else.

**Four parts, from decisions down to bytes.** Name the part whenever a rule or a finding concerns storage.

| Part | Job | Never |
| --- | --- | --- |
| Services (`tuskdb-core`) | Decide which rows a request writes: update handlers, citation states, merge, revert, when to collect a blob. The only part that uses both the metadata store and the blob store, and so the one that orders them: bytes before the rows that name them, and a blob record marked deleting before its bytes go | Contain SQL or a vendor call |
| Metadata store (`tuskdb-store`) | Keep the stored rows consistent with each other in one transaction: conflict keys and body replacements recorded from the rows written, blob states and reference counts, live names, the outbox row | Call a blob store, or decide what a change should be |
| Database engine (SQLite, DuckDB, PostgreSQL), behind the `Driver` trait | Run SQL and transactions | Know what a row means |
| Blob storage (S3, a local file system), behind `BlobStore` | Keep bytes under a key | Know who uses a blob or why |

Selection, permission filtering, version lookup, ordering, counting and paging run inside the database; a service never loads rows to do them. Permission rules live once, in `security.policy`: the metadata store evaluates them on the catalog of its own read transaction, so no revocation falls between the check and the read, and applies the result as a filter in the query.

**Permissions and secrets.** One crate, `tuskdb-security`, holds every permission rule and everything that handles a secret. Other crates call it and hold none of their own.

| Module | Contents | Used by |
| --- | --- | --- |
| `security.policy` | The only permission rules, pure, and never given a secret. A credential lists, for each permission, the kinds it covers, and only narrows the principal’s grants. Includes the both-ends rule for derived data and the filter attached to every scan and hop | The guard; the metadata store for reads, the commit pipeline for writes |
| `security.auth` | The `Authenticator` trait, which turns a presented credential into a caller, its suite, and the API-key authenticator | The guard; the control plane, to issue a key |
| `security.keys` (later) | The `KeyManager` trait, which creates, uses and destroys the data keys of raw blobs, and its suite | The Encrypt stage of the blob store; commit.maintenance, to destroy |

Four rules keep it safe:

1. It depends on the common library alone, so any crate can use it.
2. A caller gets a result, never the secret: an identity from a credential, sealed or opened bytes from a key. A secret is held only in a type that redacts its debug output and clears its memory.
3. No key and no presented credential reaches the metadata store, so none can end up in the metadata database or its backups. It holds only a fingerprint of each API key, from which the key cannot be recovered.
4. Sharing a crate shares no access. Each provider gets only the secrets it uses. The composition root reads the database password and the storage keys from the deployment’s configuration and gives each to its one provider.

**API keys.** A key is `tusk_` followed by the text form of its tenant, principal and credential IDs and 32 random bytes. The control plane shows it once and stores the SHA-256 of the random part with the credential. To check a key, the authenticator asks the metadata store for that one principal’s grants and that one credential, through the `AccessReader` lookup, and compares fingerprints. It holds no database credential and needs no lookup across tenants. The cost of a check does not depend on how many keys the account has. An unknown, revoked or expired key gets the same answer.

**The guard.** Every request enters a core service through its guard, and no adapter makes any of these checks. The first two checks form a gate shared by all operations; they need only the credential, so they run before the body is read. The guard of the operation then reads the JSON body itself, and only for a caller that passed the gate. The core has no other way to decode a request, so every protocol gets the same order. The other checks are an ordered chain of filters over the decoded request, one chain per operation. The guard returns a permit, which also proves who is calling, and the application layer accepts nothing else. A request is checked once: a service that calls another hands over its permit. A filter has one method, reads no store and knows no other filter, so a new check is one filter added to one chain.

| Order | Check | Refuses |
| --- | --- | --- |
| 1 | Authenticate: the configured `Authenticator` turns the credential into a caller | unauthenticated |
| 2 | Admit: the tenant is within its rate, counted across protocols. TuskDB’s own workers do not count against it | rate\_limited |
| then | Read the body: it is JSON of this request, without an unknown field | invalid\_query for a read, else invalid\_update |
| 3, always the first filter | The credential lists every permission the request needs | permission\_denied |
| 4 | The request is within its limits, such as `commit.max_updates` and `commit.inline_body_max` | too\_large |
| 5 | The request is well formed: only known updates, a valid entry query | unsupported\_update, invalid\_query |

A request states what it needs; it never decides whether the caller has it. A put-representation needs `represent`, put-embeddings `embed`, every other update `write`, and a read `read`. In the same way an update handler names the permission and the entries it touches, and the pipeline asks `security.policy` once for all of them under the head lock. No handler, adapter or store holds a permission rule of its own. The architecture gives the [order of a whole request](02%20TuskDB%20system%20architecture.md#order-of-a-request).

## 3. Common library and contracts

Logic that two components must apply identically lives once, in the common library; anything components exchange is defined once, in contracts. Common-library modules are pure: no network, disk, clock or randomness, which are passed in through provider traits. That keeps them deterministic, so the same input gives the same answer in every component and in tests.

| Module | Contents | Used by | Why shared |
| --- | --- | --- | --- |
| `common.model` | Value types (entry ID, seq, blob reference, slug, kind reference) and domain entities (entry version, relation, anchor) with their invariants | All core services | One meaning for every identifier and record |
| `common.preconditions` | Preconditions (`entry-at`, `absent`; `head-at` later) as composable predicates over a snapshot | Commit engine (evaluates); the serialized form is defined in contracts | A writer and the engine must agree on what each precondition means |
| `common.anchoring` | Text normalization, selector resolution and quote matching, with an algorithm version | Query service (`lookup_quote`), commit engine (re-check), re-anchoring worker | The proposal, the check in the commit and later re-anchoring must give the same result |
| `common.blocks` | Validate unique IDs and ordered, disjoint UTF-8 byte ranges. Slice before applying `common.anchoring` normalization and SHA-256. | Commit engine, query service and projection builders | Readers, citations and indexes must agree on which bytes a block names. |
| `common.query` | `EntryQuery`, filter and follow steps, layout and selection types, validation, limits and normalization within runs | Query service | The codec builds the wire request using contracts. The service validates the domain form |
| `common.schema` | Validation of properties against a registered kind schema, per mode (off, warn, enforce) | Commit engine, control plane | A schema accepted at registration must validate the same way at commit |
| `common.addressing` | Content hashing, blob key layout, tenant prefixes | Commit engine, query service | Every component must compute the same key for the same bytes |

**Block hashes.** The first release fixes the normalization below for block hashes. A new source matcher does not change the hash rules for stored blocks.

**Anchoring versions.** The matcher reports an anchor’s match against a representation as exact, fuzzy or orphaned. Each result records the matcher version. A new matcher version runs beside the old one and re-anchors in the background, preserving past results. Re-anchoring leaves the citation’s state unchanged.

**Normalization.** Quotes and representations are compared in normalized form, because text extracted from a PDF rarely equals what a writer types. The rules are: Unicode NFKC, so a ligature matches its letters; a run of white space as one space; a hyphen or soft hyphen at a line end joined to the next line; other soft hyphens removed; typographic quotes and dashes folded to their plain forms. A match in normalized form is `exact`. The anchor stores the span of the original representation text, so a reader is shown the source’s own text. The rules belong to the matcher version: changing one makes a new version, never a silent change.

**Fuzzy matches are saved, not judged.** When a quote is not found exactly on a new revision, re-anchoring saves what the matcher did find: candidate passages, each with its selectors and score, in the anchor’s status row. Each matcher version declares a minimum candidate score and a maximum number of candidates (five), and `describe` reports both. The status is fuzzy when at least one candidate scores at or above the floor and orphaned when none does. Changing either value makes a new matcher version. TuskDB applies no acceptance rule and never picks a candidate; the anchor stays on the revision it was made for, and the upper layer reads the candidates and decides. Text that extraction itself garbled (words split by stray spaces, interleaved columns, wrong characters from OCR) is not the matcher’s to repair either: a better extractor in the upper layer repairs it, and inserts a new representation.

### 3.1 Contracts

| Contract | Defines | Format | Versioning |
| --- | --- | --- | --- |
| Core API | Every operation clients may call (open\_session, put\_blob, commit, capture, read, query, search, explain, lookup\_quote, provenance, history, subscribe…), with request, response and error schemas | Protocol Buffers and gRPC; the public HTTP API and its OpenAPI description are generated by gRPC-JSON transcoding | Semantic version; additive within a major version |
| Private RPCs | `ListAnchorInputs` and `CommitAnchorStatus` for the re-anchoring worker, and reachable only from it. In the single binary they are calls that carry a permit | Protocol Buffers in `tuskdb.internal.v1` | Released with the services |
| Feed events | The canonical change events (entry.updated, source.revised, anchor.status\_changed, upstream\_changed, source.erased, catalog.changed and others). Every consumer, internal or upper-layer, reads this form; HTTP clients receive it as JSON through transcoding | Protocol Buffers | Semantic version per event type |
| Published SQL schemas | Knowledge tables and columns (`kb_v1`) and system tables (`sys_v1`), readable through the SQL endpoint | SQL DDL | Versioned schema name |

The [public schemas](../contracts/proto/tuskdb/v1/) cover the core, file and administrative calls. The [private schema](../contracts/proto/tuskdb/internal/v1/services.proto) imports public value types. Only public methods enter the HTTP descriptor set and the SDK. Both sets generate Rust service traits, for the server to implement. Backend traits are not contracts: they are Rust traits compiled into each unit and versioned with the release.

## 4. Modules per component

Each component below is split into the layers of section 2. Tables list modules from the outside in: API, application, domain, then the provider traits the component needs. Backends and extensions are in section 6; the crates that hold everything are in section 9.

![Every module sits in one component and one layer; components meet only through contracts](images/03-module-map.png)

*module map · components by layer, with the boundary and allowed dependencies*

Read the map row by row: each component’s modules sit in the layer they belong to, and an empty cell means that component has no module in that layer. The map is the reference for the dependency rules in section 7: a dependency that does not follow an arrow on this map is forbidden.

### 4.1 Commit engine

![Checks that need no lock run first; the transaction holds only what must be atomic](images/03-commit-pipeline.png)

*commit pipeline · stages and update types*

Stages before the transaction (authorization, schema validation, checking block maps against body bytes, the citation re-check) can be slow or touch storage, so they run without holding the head lock. Inside the transaction, each update is dispatched to its handler; any failure rolls back the whole commit. Conflicts and failed preconditions return 409. Invalid maps return 422 before the transaction starts.

| Layer | Module | Responsibility | Pattern |
| --- | --- | --- | --- |
| API | `commit.api` | Decodes core API calls, runs the guard, encodes results and 409 conflicts | Anti-corruption layer |
| Application | `commit.sessions` | Opens, refreshes and closes sessions, and removes expired ones as others open; keeps each session’s base, which moves only on refresh | Lease |
| Application | `commit.pipeline` | Checks replay before staging and again under the head lock. Stores unchanged results separately. Commits changes, result IDs and the outbox item atomically | Pipeline (chain of responsibility) |
| Application | `commit.capture` | Checks up to 1,000 distinct origins in one transaction. Commits changed revisions together or records just the retry result for an unchanged batch | Command |
| Application | `commit.admin` | Performs authorized source erasure, entry redaction and the history truncation commit through the commit pipeline. | Command |
| Application | commit.anchors | Accepts anchor statuses and candidates from the re-anchoring worker through the private operation CommitAnchorStatus, and commits them as process:re-anchor with their anchor.status\_changed and upstream\_changed events | Idempotent receiver |
| Application | `commit.rejections` (later) | Saves the updates of a commit refused by a write conflict or a precondition as a rejected submission, in its own short transaction after the rollback; keeps the blobs they name until it expires; expires them. Never touches history or the head lock | Memento |
| Application | commit.maintenance | Collects pending blobs whose holders have expired and retired blobs; where a KeyManager is configured, destroys data keys after an erasure, from the key-destruction rows its commit wrote; copies a tenant’s blobs to another backend location when the tenant is moved; removes history before a cut in bounded batches (data design, section 9.3). Runs in the commit-engine unit, the only unit with permission to delete blobs and destroy keys | Background job; idempotent receiver |
| Domain | `commit.updates` | The rules of each update type: put, set-properties, set-label, move, delete, add-relation, remove-relation, add-alias, remove-alias, merge, cite, uncite, put-representation, put-embeddings, revert, unmerge; later put-block, remove-block and split. Each type names its conflict keys | Command: one enum case per type, matched exhaustively |
| Domain | `commit.identity` | Slug, alias and redirect rules; merge (a redirect, and the merged entry’s relations, aliases and slug moved to the surviving entry, with the moved set recorded on the redirect), unmerge and split; cycle checks | Domain service |
| Domain | `commit.citations` | Check quotes against representations. Compare each cited ID and hash with the resulting map, even when only the map changed. Record current, stale or dropped transitions. | Domain service |
| Provider trait | `MetadataStore` | Transactional reads and writes of versioned rows; head lock; outbox append | Repository and unit of work |
| Provider trait | `BlobStore` | Put and get blobs by hash | Repository |
| Provider trait | `CatalogStore` | Read the current kind schemas, relation types, labels and settings. Grants are not versioned: the pipeline reads the caller’s current access under the head lock | Read-only facade |
| Provider trait | KeyManager (optional, off by default) | Create, use and destroy the data keys of raw blobs | Backend (section 6.1) |

### 4.2 Query service

| Layer | Module | Responsibility | Pattern |
| --- | --- | --- | --- |
| API | query.api | Serves the read operations, `describe` with the kinds and relation types of the current catalog, and the paged `snapshot` export. Applies `min_commit` | Anti-corruption layer |
| Application | query.resolve | Slug, alias and redirect resolution at a commit | Domain service |
| Application | query.snapshot | Reads rows through the store’s snapshot reads (a read transaction on a pooled connection) as of a commit, or as of a session’s base plus its own commits | Repository, snapshot read |
| Application | query.read | Assembles the authorized body, versioned block map, properties, relations and visible citations of an entry, as data. Streams one part of any size for `read_blob`, without holding it in memory. It knows no file format | Repository, snapshot read |
| Application | query.entries | Checks the request and passes `EntryQuery` to `SnapshotStore` (`run`, `values`, `fields`), once per page of entries, fields or values. A page of children reads groups, then files. It writes no SQL | Facade over the store |
| Application | query.search | Sends a text query to the text projection and a query vector to the vector projection, and fuses the rankings when a caller sends both. Query steps go through the same check and compiler as in query.entries and restrict the ranking. It embeds nothing | Strategy (engines), strategy (fusion) |
| Application | query.graph | Shares authorized edge scans with query.entries and returns nodes and edges for graph reads to depth 4 as recursive queries on the metadata store; against a graph projection later | Facade |
| Application | query.quotes | Resolves an authorized source revision and returns a unique representation and passage as a citation proposal (lookup\_quote); serves provenance by block or anchor and the private `ListAnchorInputs` scan | Domain service over common.anchoring |
| Application | query.system | Serves the `sys_v1` tables from catalog and operations rows | Read-only facade |
| Application | query.history | Commit ranges or one entry’s commits, including relation, alias and citation changes, with who made them and when, and later its rejected submissions; serves the /history/\<slug>/ listings of the file and S3 protocols | Repository, snapshot read |
| Provider trait | SnapshotStore, BlobStore, ProjectionReader (from projection-trait) | Snapshot reads, blob reads, projection queries | Repository; facade |

**Current access.** Apply current policy, labels, erasure and redaction to the selected snapshot. Feed delivery and search use the same current checks.

**Entry query pipeline.** At c53, Acme’s `/entries/energy/batteries/works_with=northwind-energy/develops/` lists technologies among the selected partners.

1. **Translate.** The codec expands two grouping fields and `works_with=northwind-energy` into three conditions. The bare `develops` adds a traversal. Replacing it with `develops=lfp-battery` would add a fourth condition on the companies. The pinned short names determine which field is meant even when no matching entries are visible. A structured client supplies [the same steps](05%20TuskDB%20interface%20specification.md#entry-queries).
2. **Bind.** Resolve names, aliases and redirects at one snapshot. Group consecutive filters by subject. Check the eight-filter and four-hop budgets before collapsing duplicates and normalizing each run. An unknown tenant field or hidden target yields an empty match.
3. **Compile.** The metadata store does this, in two parts: `plan.rs` splits the steps into runs of filters separated by hops, and `selection.rs` writes one statement with a stage per run, from left to right. Attach policy to every scan. Correlate citation predicates on one edge and anchor and extracted fields on one representation. A hop joins the current IDs to authorized edges, selects the opposite endpoints and deduplicates. Use those IDs as the next input.
4. **Select.** Count distinct visible partners per technology before paging. Preserve shared values and report whether each narrows the selection. For grouped children combine visible groups with members lacking a visible grouping value. For a file, restrict the final set to its live slug and read the ID in the same snapshot.
5. **Page.** The cursor carries the snapshot, a digest of the request and the last key. Each page checks access again. File cursors also pin short names. `explain` strips details that could expose hidden rows. Test the plans of every driver with equivalent structured and file requests.

**System tables.** `query.system` serves `sys_v1`, TuskDB’s counterpart of PostgreSQL’s `pg_stat_activity` and DuckDB’s `duckdb_extensions()`: `sys_v1.settings`, `sys_v1.sessions`, `sys_v1.feed_lag` and, later, `sys_v1.rejections`. Each reads rows the metadata store already holds (settings, session rows, and consumer checkpoints against the outbox), so it needs no call to another service and reports current operational state. Session and cursor rows have no historical versions. Reject `at` on those tables. Each is filtered by the reader’s grants. State that exists only inside one process, such as how full a connection pool is, is exported as metrics instead.

### 4.3 Feed publisher

| Layer | Module | Responsibility | Pattern |
| --- | --- | --- | --- |
| API | feed.api | Serves `subscribe` with optional filter, resume position and consumer name. Serves `cursor` and `ack(consumer, seq, commit_id)` within the authenticated tenant and principal | Server-side stream and unary calls |
| Application | feed.cursors | Stores the last acknowledged sequence and commit ID by tenant, principal and consumer name. `sys_v1.feed_lag` reports the lag | Repository |
| Provider trait | OutboxReader, CursorStore | Outbox reads by tenant and seq for subscribe; consumer cursors | Repository |

**Pull, not push.** A database replica reads the primary’s log from the last position it applied; feed consumers work the same way. Each calls `subscribe(from_seq)` and applies events in seq order; a consumer that gives a name has its cursor kept by `feed.cursors`, which is all the delivery state TuskDB holds. There are no endpoints to call, retries to schedule or subscriptions to register, so an upper layer that wants webhooks runs them as one more consumer. Events have one form, the Protocol Buffers schema in contracts; HTTP clients receive the same events as JSON through transcoding. Acme’s analytics team and a gardener agent read the same commit positions with events filtered by their grants and subscriptions, so their cursors mean the same thing.

### 4.4 Re-anchoring worker

| Layer | Module | Responsibility | Pattern |
| --- | --- | --- | --- |
| Application | reanchor.runner | Read the feed; for each missing comparison, load the anchors and the representation, run the matcher, send the statuses to the commit engine, checkpoint | Template method; idempotent receiver |
| Domain | reanchor.match | Compares each anchor’s quote with the new text and returns exact, fuzzy with candidates, or orphaned | Domain service over common.anchoring |

The worker consumes `source.revised`, `representation.ready` and `anchor.created`. A representation can serve several revisions with the same input. A new anchor can point to an older revision after later representations already exist. For each event, `ListAnchorInputs` joins the affected anchors, later revisions of their source and matching representations at the event commit. Compare each combination once per matcher version. The worker reads stored representation text. Applications extract raw files.

### 4.5 Projection builders

| Layer | Module | Responsibility | Pattern |
| --- | --- | --- | --- |
| Application | `projection.runner` | Read the feed, apply each commit, checkpoint; rebuild from scratch on demand | Template method; idempotent receiver |
| Provider trait | `Projection`, `ProjectionReader` | Apply a commit, report its sequence and immutable ID, rebuild; and answer queries for the query service. Both traits live in projection-trait, so a projection backend depends on one trait crate | Backend (section 6.1) |

For an entry update, the runner fetches the body reference and map at the event’s commit through the query service. It indexes the full text, including gaps, and uses the map for block hits. A map change with an unchanged blob still refreshes block hits and vector eligibility. A removed block has no searchable vector. A snapshot rebuild uses exactly the same ranges.

### 4.6 Control plane

| Layer | Module | Responsibility | Pattern |
| --- | --- | --- | --- |
| API | control.api | Admin operations for tenants, principals, credentials, grants, schemas, labels, relation types, embedding spaces and tenant settings | Anti-corruption layer |
| Domain | control.schemas | Versioned kind schemas and relation types; validation with common.schema | Registry; append-only versions |
| Domain | control.settings | Declares each tenant setting’s name, type and default; resolves a tenant’s value over the default | Layered configuration |
| Application | control.distribution | Commits each change, a definition with the next catalog version; data-plane components read the current version through CatalogStore | Publish and subscribe; cache with version check |
| Provider trait | CatalogStore | Reads control tables as they are now | Repository |

**Two levels of configuration.** PostgreSQL gives every setting a context that says when it may change. TuskDB needs only two: deployment configuration, which the operator sets and TuskDB reads at start, and tenant settings, which the control plane stores and distributes. A name belongs to exactly one level, so nothing overrides anything and nothing needs locking. A per-request choice such as search fusion is a request parameter, not a setting.

| Level | Set by | A change takes effect | Example |
| --- | --- | --- | --- |
| Deployment configuration | The operator, in the deployment’s configuration | At the next restart | `blob.location`, `admission.rate_limit`, `metadata.writer_wait` |
| Tenant setting | A tenant administrator, through control.api | On that tenant’s next request after the catalog commit | `capture.source_kind` for Acme |

### 4.7 Adapters

Every adapter has two modules: a protocol codec (FUSE operations, S3 requests, MCP tools, HTTP routes, SQL wire messages) and a core API client. The codec is an anti-corruption layer: it maps protocol semantics (a POSIX rename, an S3 `If-Match`) onto core operations and never adds rules of its own. The shared file codec translates `/entries/` paths, including `.fields/`, equality conditions and relation traversal, into typed entry queries. It keeps the original read binding through temporary-file replacement, validates create intent and never infers relation updates from path changes. In patch mode only the `properties` mapping is writable in front matter. For entry files it converts `^id` paragraph markers to and from the `blocks` array, measures UTF-8 byte ranges after stripping file syntax, renders citations as footnotes, translates footnote definitions into `cite` updates. It serves `/search/` folders through `search` and keeps the mount’s session. The SQL adapter serves `kb_v1` and `sys_v1` read-only; HTTP and MCP carry `explain` like any other read. When a body and map cannot round-trip through Markdown, the codec exposes a read-only file. Structured calls bypass the codec.

### 4.8 Admission and pooling

Connection pooling and the guard live only at the edges of each service, so no application or domain module knows either exists.

| Module | Layer | Responsibility | Pattern |
| --- | --- | --- | --- |
| `*.guard` (in each `*.api`; the chain itself is in `runtime-service`) | API | Authenticates, admits and checks a request before its operation (section 2) | Chain of responsibility |
| `*.admission` (part of the guard) | API | One rate limit per tenant, deadlines, 429 with retry-after | Rate limiter; bulkhead |
| The metadata database pool in `tuskdb-store` | Provider | One pool for all tenants; a connection checked out per transaction, whatever the driver | Object pool; transaction pooling |
| Pools in the object store adapter | Backend | Reused HTTP connections to the storage service | Object pool |
| Channel pool in `client-rs` | Client library | One multiplexed channel per process, shared by all agents in it | Object pool; multiplexing |

The [system architecture](02%20TuskDB%20system%20architecture.md) keeps the two layers apart: “Client connections and sessions” covers the upper layer’s side, and “Metadata database pool” covers TuskDB’s own connections, with a worked sizing.

## 5. Design pattern catalog

Each pattern is used where it decouples something that is expected to change. A pattern whose “decouples” cell would be empty has no reason to be here.

| Pattern | Where | Decouples | Northwind example |
| --- | --- | --- | --- |
| Hexagonal architecture (provider traits and providers) | Every core service | Domain and application logic from storage, transports and protocols | The commit pipeline runs unchanged on S3 or a local directory, and on SQLite, DuckDB or PostgreSQL |
| Pipeline (chain of responsibility) | The guard of each operation; commit.pipeline | The order of checks from the checks themselves | Adding a size filter does not touch the permission filter |
| Decorator | Pipelines around backends (section 6.3) | Behavior every backend needs from each backend | Every backend gets digest verification without containing it |
| Command | commit.updates | New update types from the pipeline that runs them | split is one new enum case; the compiler points at every place that has to handle it |
| Specification | common.preconditions | Conditions from the code that evaluates them | entry-at(northwind-energy, c44) and absent(...) combine freely |
| Repository and unit of work | MetadataStore, SnapshotStore | Domain rules from SQL; the transaction boundary from the handlers | All updates of c41 commit or roll back together |
| Transactional outbox | Commit pipeline, feed.api | Commit success from event delivery | c41 is delivered even if no consumer was connected |
| Strategy | Search engines and fusion | Algorithms chosen by configuration from the code that uses them | Replacing the built-in text index with OpenSearch |
| Query compiler | query.entries | Separate ordered steps and selection from provider SQL | `query` can group Northwind’s partners by the technologies they develop |
| Template method | reanchor.runner, projection.runner | The fixed read, apply and checkpoint protocol from the work inside it | A new projection only implements the apply step |
| Layered configuration | control.settings | Where a setting is set from where it is read | Acme changes `capture.source_kind` without a redeploy; `blob.location` is deployment configuration, which no tenant can see or set |
| Lease | Sessions, blob deletion claims | Liveness from correctness: a dead holder loses its lease | An abandoned session expires and its pending blobs are collected |
| Idempotent receiver | Projection runner, re-anchoring worker, feed consumers | At-least-once delivery from exactly-once effect | Applying c41 twice leaves the index as after once |
| Anti-corruption layer | Every adapter and API module | Protocol semantics from the domain model | An S3 If-Match maps to rendering validation plus `entry-at` and `head-at` |
| Bulkhead and circuit breaker | Feed streams, admission, projection builders | One failing dependency from everything else | A slow projection store stalls only its own projection builder |
| Composition root | One, in `tuskdb-server` | Wiring and configuration from all other code | The same commit code runs on SQLite, DuckDB or PostgreSQL, and in simulation |

## 6. Extension points

TuskDB is extended in one way, by backends, and it runs no code from tenants or third parties inside its services. Everything else that works with TuskDB is a client of its API: extractors, agents, connectors and feed consumers.

|  | Backends | Clients |
| --- | --- | --- |
| What | Where blobs are kept, which database holds the metadata, how keys are managed and identity checked, which engines build projections | Extractors that turn raw files into text, agents that write pages, connectors that capture, consumers of the feed |
| Chosen by | The operator, once per deployment, in configuration | Whoever runs them |
| Written by | The core team or anyone, as a Rust crate against a backend trait | Anyone, in any language |
| Runs | Inside `tuskdb-server`, compiled in and enabled by a Cargo feature | Outside TuskDB, wherever its owner runs it |
| Trust | Trusted code, reviewed into the build | A client: it acts as its own principal, and what it commits is checked |
| Contract | The Rust trait, versioned with the release | The core API |

PostgreSQL shows the first model: a table access method is trusted code that the core reaches only through a fixed struct of callbacks. The second is the ordinary client model of every database: work that is not the database’s own runs in a client that talks to it through its API. File rendering is not an extension point: the file codec writes and reads one format, Markdown with YAML front matter, and an upper layer that wants another shape builds it from the data a read returns.

### 6.1 Backends

| Backend trait | Operations | The implementation must guarantee | Built in | Others |
| --- | --- | --- | --- | --- |
| BlobStore | `put_if_absent`, `get`, `head`, `delete`, `list` | Read-after-write for a key it has acknowledged; content returned exactly as put; no partially written blob ever visible | A local file system (the default of the single binary); S3-compatible storage | R2, MinIO, GCS, a database (section 6.3) |
| Projection | Both report `checkpoint`. Builders use `apply` and `rebuild`. Readers use `query` | Idempotent apply; can rebuild from a snapshot, subsequent events and referenced data (I8) | Text index, vector index; a query cache later | OpenSearch, a vector database, a graph engine |
| KeyManager | Optional, off by default (below). data\_key(raw blob), destroy(raw blob): envelope encryption with one data key per raw blob, shared by the blobs derived from it; keys are never stored in the metadata database | A destroyed key can never decrypt again | A cloud key service for the tenant’s key, with a key table of wrapped data keys (below) | HashiCorp Vault, hardware security modules |
| Authenticator | verify(credential) → principal, scope | Never widens a scope | OIDC, API keys | Enterprise identity providers |

Rules for every backend:

1. **Chosen per deployment.** The composition root picks one BlobStore and at most one KeyManager, and a set of Authenticators and Projections. A tenant may get its own location (a bucket, a key ring) but not its own implementation: moving a tenant to another backend is a data migration run by commit.maintenance, not a configuration switch.
2. **Compiled in.** A backend is a Rust crate implementing its trait, enabled by a Cargo feature of a composition root. Nothing is loaded at run time, and no backend call crosses a network hop the backend itself does not need.
3. **Conformance before release.** Each backend trait ships a conformance suite, fault cases included (a timeout in the middle of publish, a lost acknowledgement). A build enables a backend only if it passes.
4. **Capabilities in code.** A backend declares what it supports, and its trait says which capabilities are required. For BlobStore, exact bytes, atomic puts and read-after-write are required, and a backend without them is rejected at start-up; range reads and a size limit are optional.
5. **No metadata-store credentials.** A backend gets only the configuration of its own system. Reading the outbox for subscribe is the work of the metadata store (its OutboxReader), not of a backend.

**Per-blob keys are optional.** By default no KeyManager is configured. Blobs rely on the storage service’s own encryption, and erasure retires a source’s blobs at once, so no read returns them, and collection deletes them soon after, with no key to manage or to lose. A deployment that must also make copies outside TuskDB unreadable configures a KeyManager; the next paragraph applies to it.

**Where data keys live.** A cloud key service holds a few long-lived keys; it does not hold one key per raw blob. The built-in KeyManager therefore has two parts: the tenant’s key in the key service, and a key table of wrapped data keys, one row per raw blob, in a small store of its own, separate from the metadata database. That store has three duties:

1. It is replicated, because losing it loses every raw file.
2. It keeps no old copies: no versioning, no point-in-time recovery and no backups. Its durability comes from replication alone, because any retained copy could bring a destroyed key back.
3. `destroy` removes the row on every replica before it returns.

The KeyManager conformance suite checks all three against each store a release supports, and a store that fails one is not supported. keys-local, for tests and single-node use, keeps the tenant’s key and the key table in files beside the metadata database. They are left out of the backup copies, so a lost disk loses every key and with it every raw file; a deployment that turns it on accepts that, or uses a key service.

One [adapter](../crates/tuskdb-blob/src/object.rs) over the Rust `object_store` library serves every object store. The scheme of the configured location selects the backend at start-up, from those that Cargo features compiled in:

| `blob.location` | Backend | Status |
| --- | --- | --- |
| `file:///var/lib/tuskdb/blobs` | A local directory, flushed to disk before an upload is acknowledged | Built, the default |
| `s3://bucket/prefix` | S3 or a compatible service, with the usual `aws_` options such as an endpoint. An unknown option stops the start | Built |
| `gs://…`, `az://…` | Google Cloud Storage, Azure Blob Storage | One Cargo feature each, when a deployment needs one |

Supporting another store that the library knows takes a feature and a run of the conformance suite, and no TuskDB code. A store it does not know implements `BlobStore` itself.

**The metadata store is one implementation with three drivers.** The `sql` module of `tuskdb-store` implements the store traits (MetadataStore, SnapshotStore, OutboxReader, CatalogStore, CursorStore) once, with one [schema](../crates/tuskdb-store/src/sql/schema.sql) and one set of parameterized statements. SQLite, DuckDB and PostgreSQL are drivers under it: a driver opens pooled connections and supplies its dialect’s few differences, and every driver runs the same [metadata suite](../crates/tuskdb-store/src/conformance/metadata.rs). SQLite is the default driver of the single binary. Another database becomes a driver the same way.

The suite is the whole contract. Every driver must give:

1. A serial order of each tenant’s commits, with all rows of a commit applied or none.
2. Snapshot reads at a commit, and at a session’s base plus its own commits.
3. One live owner for each name across slugs and aliases in a tenant, through a `live_names` row keyed by tenant and name and written in the commit transaction. Redirects are unique by source entry ID.
4. The outbox row in the same transaction as the commit, readable in commit order.
5. Durability of an acknowledged commit, to the level the driver declares.
6. Schema changes that apply fully or not at all.
7. A serialized retry check for committed and unchanged write results under the tenant’s head lock.
8. Current visibility even when the requested data snapshot is old.

On every driver one database holds every tenant, with `tenant_id` leading every key, reached through one connection pool (system architecture, Metadata database pool). The table compares the drivers.

|  | SQLite (default) | DuckDB | PostgreSQL |
| --- | --- | --- | --- |
| Head lock | The database’s single write lock (`BEGIN IMMEDIATE`), so the commits of all tenants run one at a time | A process-wide writer gate, so the commits of all tenants run one at a time | A transaction-scoped advisory lock on the tenant, so tenants commit in parallel |
| Snapshot reads | Read transactions on pooled connections, in WAL mode | Read transactions on pooled connections | Read transactions on pooled connections |
| SQL endpoint | Not offered | Not offered | Offered (later) |
| Enough until | One node’s disk or one writer for all tenants is too little | One node’s disk is too little | — |

### 6.2 Extractors are clients

TuskDB does not process raw files, so it has no processors, no job protocol and no registry of them. An extractor is a program in the upper layer that reads a raw file and inserts what it produced:

| Step | Core API call |
| --- | --- |
| Learn of a new revision | `subscribe`, for source.revised events; or the connector that captured the file runs the extractor itself |
| Read the bytes | `read` of the revision’s raw blob |
| Upload the text and the layout map | `put_blob` |
| Insert the result | `commit` with `put-representation`: the revision, a producer name and version, a config hash, the blobs and the extracted properties |

Rules for every representation:

1. **Inserted, never produced here.** TuskDB stores the text, layout and properties it is given. It checks their form (UTF-8 text; a layout map that follows the contract) and nothing about how they were made.
2. **The extractor’s own principal.** The commit names the principal that inserted the representation, which needs the grant to write representations. History shows who inserted what.
3. **One key, one output.** A representation is keyed by (input blob, producer name and version, config hash). The same key with the same content is accepted and changes nothing; the same key with other content is refused, so a representation that a citation points to never changes.
4. **Versions side by side.** A new producer version or config is a new representation beside the old one. Whether to extract old revisions again is the upper layer’s decision.
5. **Raw file parsing stays outside TuskDB.** Treat all submitted text, layouts, metadata and paths as untrusted input and validate their format at the interface.

A team that needs Word files runs its own extractor: it reads each new `.docx` revision, extracts the text, and inserts it as `docx-text@1`. Its representations appear beside those labelled `pdf-text`, with the same keys and the same history.

### 6.3 Pipelines around backends

Behavior every implementation needs (tenant scoping, hashing, encryption, chunking, retries, metrics, caching) is written once as pipeline stages, so a backend implements only its own operations. Each stage implements the same trait as the backend and wraps the next one (the decorator pattern); the composition root assembles the chain from configuration and from the capabilities the backend declares. These pipelines are the only interception points. PostgreSQL hooks, by contrast, are global function pointers that each extension chains by hand, so their order depends on load order; here a chain’s stages and their order are declared.

**Built today.** One stage exists: `VerifyDigest`, which checks SHA-256 before a blob is published and again whenever a whole blob is read. A damaged blob is an internal error at the end of the stream, and the log names it. A byte range cannot be checked. The check took 27 ms for 64 MiB and 0.2 ms for 256 KiB. The composition root must install it, because the adapter trusts the hash it is given. The adapter over `object_store` itself puts the tenant in the key and skips bytes that are already there, and the library retries. The other stages below are built when something needs them.

![A backend implements only its own operations; shared stages wrap every backend the same way](images/03-blob-pipeline.png)

*blob pipeline · shared stages around a backend*

Storing revision r2 of the Northwind report (3.2 MB) runs the stages in order:

1. Tenant scope turns the hash into `t/acme/b/c3/d4/c3d4…`.
2. Hash, dedupe checks the hash; if the bytes are already stored, nothing more happens.
3. **Encrypt** runs only where a KeyManager is configured, which is off by default. It then encrypts with the data key of raw blob c3d4, which its text and layout outputs share, so erasure can destroy that one key. With no KeyManager the stage is absent and the storage service’s own encryption applies.
4. Chunk is skipped for S3 and the local file system. A database backend that declares a size limit of 8 MiB stores the PDF whole; a 200 MB recording would be split into 25 chunks of at most 8 MiB plus a small manifest blob, invisible to every caller.
5. Retry, metrics applies timeouts and retries, and records latency and size.

**Small blobs stay in the database (a later item).** With the default local file system backend, reading a body is a local file read, so this stage is built only if bodies on object storage measure slow. An entry body is usually a few kilobytes, and one storage request per page read would dominate read latency. The Inline stage keeps a blob that is under `blob.inline_max` (deployment configuration, default 64 KiB) and encrypted with the tenant’s key, which in practice means an entry body, in the table ops.blob\_inline of the metadata database instead of the backend. Callers see no difference: the blob has the same hash and the same blob record. Raw files and representations always go to the backend, whatever their size, so that erasure can retire and delete them, or destroy their keys where keys are on, without touching the database. The stage reaches the table through a provider trait (InlineBlobs) that the metadata store implements, so still no backend holds database credentials.

| Blob backend | Good for | Watch for |
| --- | --- | --- |
| S3-compatible (built in) | Production at any scale | Many small blobs mean many requests |
| Local file system (built in, the default of the single binary) | Development, single-node and on-premises deployments, edge devices | Durability is the disk’s. The file system must support hard links. A process that is killed during an upload leaves a file named `<hash>#<n>`, which nothing collects |
| Database (for example PostgreSQL) | Small deployments that want one system to operate | Blobs inflate the database; size limits make chunking necessary |

**The same pattern everywhere.** Each backend trait has its own stage library, so implementations stay small:

| Path | Shared stages |
| --- | --- |
| BlobStore | Tenant scope, hash and dedupe, encrypt (where keys are on), inline (later), chunk, cache, retry, metrics |
| Projection | Validate sequence and commit ID, checkpoint atomically, orchestrate snapshot rebuilds |

## 7. Dependency rules

The following rules govern the modules inside the crates of section 9.

| Module group | May depend on | Must not depend on |
| --- | --- | --- |
| `common-*` | Other `common-*` crates, standard library | Anything with I/O; any other workspace crate |
| `contracts` | Nothing but the schema languages and their code generators | Any implementation crate |
| `security-*` | `common-*`; for a backend of `auth-trait` or `keys-trait`, a vendor library | Services, runtime, the metadata store, blob backends |
| Backend trait crates (`*-trait`) | `common-model`, `common-addressing` | Services, runtime, providers |
| `runtime-*` | `common-*`, backend trait crates, `contracts` | Any service or provider; business rules |
| Domain crates of a service | `common-*` | Its application or API crates; provider traits; providers; other services |
| Application crates of a service | Its domain crate, `common-*`, its own `*-traits`, backend traits, runtime crates, generated contract clients or `client-rs` for cross-service calls | Providers; other services (only their contracts) |
| API crates of a service | Its application crate, `contracts`, `runtime-service` | Domain internals; providers |
| The metadata store (`metadata-sql`, with its drivers) | The trait crates it implements, `common-model`, `security-policy`, `common-query`, the database libraries of its drivers | Application or domain crates; backends |
| Backends | Their backend trait crate, `common-model`, a vendor library | Any service, runtime or other provider; metadata-store credentials |
| Composition root | Everything in its own unit | Nothing depends on it |
| `client-rs` | `contracts` | Any core crate |
| File codec | `contracts` for typed steps, field descriptors and file bindings | Core implementation, policy or store access |
| Adapters (FUSE, S3, MCP, HTTP, SQL) | Their codec, `client-rs`, `contracts` | Any core crate; any store library |
| `simulation` | Every application crate, `metadata-sql` with its drivers, the local blob backend | Nothing depends on it |

**Enforcement.** Continuous integration rejects any dependency edge between workspace crates that the table does not allow. Within a crate, Rust visibility and review keep the modules apart.

**Cycles.** The module graph must have no cycles. The re-anchoring worker commits through the commit engine’s contract, so the commit engine never depends on it.

## 8. Testing seams

Provider traits double as test seams: the whole data plane runs in one process with a simulated clock, and a test can wrap a backend to make it slow or fail. There are no in-memory stand-ins: tests run blobs in a temporary directory and real API keys. The metadata store has one implementation, and tests run it on SQLite in a temporary directory.

| Seam | Test it enables | Catches |
| --- | --- | --- |
| SQLite MetadataStore and local blobs in a temporary directory | Deterministic simulation of all services with injected crashes, delays and reordering; any failing seed replays exactly | Ordering and recovery bugs behind I1–I3 |
| Backend and metadata-store conformance suites | Every backend of a trait, and the metadata store on every driver, runs the same suite, fault cases included | A blob store that shows a partial write; a driver that shows half a commit |
| Anchoring corpus | A fixed corpus of representations and revised representations runs through the matcher | A matcher change that alters a status without a new matcher version |
| Pure common-library modules | Property-based tests on block maps, anchoring, preconditions, entry queries and policy | A quote found by lookup\_quote but rejected by the commit check; a query that leaks a hidden entry |
| Entry query plans | The generated SQL and the database’s plan for a fixed corpus of structured queries are compared with approved ones, as databases keep regression suites of query plans | A compiled statement without the permission predicate; a plan that stops using the relation index |
| Contract schemas | Compatibility checks between the old and new version of each contract | A field removed within a major version |
| Composition roots | A start-up test that wires the server with production providers against disposable instances | Misconfiguration before release |

## 9. Repository and crate layout

The crate, binary and protocol names below are working names. Confirm the public prefix before publishing packages or freezing the wire contract.

One Cargo workspace. Three rules decide where code goes:

1. **A binary links only what it runs.** Drivers and backends are Cargo features.
2. **Shared machinery holds no business rule.** The guard’s chain, admission, deadlines, tracing and configuration loading are used by every component and know none of them.
3. **Everything outside TuskDB is outside the core crates.** Adapters reach TuskDB only through its API, exactly as a third-party client would, and extractors are clients built outside the workspace.

**Crates.** One metadata implementation and one server binary need few crates, so the layers are modules inside them. Module names such as commit-domain in these documents name modules of `tuskdb-core`:

```text
tuskdb-contracts     proto, generated types, the HTTP/JSON mapping
tuskdb-common        model, preconditions, anchoring, blocks, query, schema, addressing (pure, no I/O)
tuskdb-security      permission policy and authentication, with their suites and backends; later data keys
tuskdb-core          the guard, with authentication and admission; commit, query, feed, re-anchoring, projection (with the text and vector indexes) and control, each with its domain and application modules
tuskdb-store         store and feed traits and their suite; the metadata store with its SQLite,
                     DuckDB and PostgreSQL drivers; later the projection traits
tuskdb-blob          BlobStore, its stages, local file system and S3 backends
tuskdb-server (bin)  step 8: HTTP and MCP, the composition root
tuskdb               step 8: the client library
tuskdb-files         the file codec, shared by the mount and the MCP and HTTP file calls
tuskdb-fuse (bin)    step 13: the file mount
tuskdb-sim           the system tests, the invariant checkers and the tests on a simulated clock
```

The dependency rules of section 7 apply between modules as well. CI checks workspace dependencies and provider feature selections. Within a crate, enforce boundaries with Rust visibility and review. A module becomes a crate of its own only when another binary needs to link it alone.

**Composition root.** `tuskdb-server` will be the only place where providers and backends are chosen. Until step 8 builds it, the system tests in `tuskdb-sim` are. It wires every module with the metadata store on the configured driver, SQLite by default, and connects components with in-process calls.

## 10. Open issues

None at present.

**Decided.**

- One adapter over the Rust `object_store` library serves local directories and S3-compatible services. The scheme of `blob.location` selects the backend, so TuskDB keeps no registry or S3 client of its own (2026-12-23).
- The implementation language is Rust for core services, adapters, and backends; TypeScript only for a frontend (2026-12-19).
- Extension points are compiled-in backends. No code from tenants or third parties runs inside TuskDB services, so there is no plugin runtime, sandbox or extension interface (2026-12-20).
- The file codec owns the whole file format, header included, for reading and for writing. The query service returns data and renders nothing (2026-12-23, replacing the built-in renderers of 2026-12-20).
- Each contract has one source format: Protocol Buffers for the core API and feed events, with the HTTP API generated by transcoding; SQL DDL for published schemas (2026-12-20).
- The change feed is pulled: every consumer reads by `subscribe(from_seq)` and may keep a named cursor. There are no webhooks or subscriptions in TuskDB, feed events have one form, and subscribe always reads the outbox (2026-12-20).
- Embeddings are computed by the upper layer and committed with put-embeddings. TuskDB stores them and computes similarity, and the vector index is a projection of the committed vectors (2026-12-21, replacing the decision of 2026-12-20 that the vector projection computes them).
- System commits are batched: a capture call commits up to 1,000 files (2026-12-20).
- Collection of pending blobs, deletion of retired blobs, and key destruction where a KeyManager is configured run in commit.maintenance, in the commit-engine unit, which alone holds database, storage and key credentials (2026-12-20).
- Layouts, explicit filters and bounded relation steps use one entry compiler. Editable members save by ID and version through the commit engine. `graph` returns the actual edges (2026-12-22).
- Configuration has two levels: deployment configuration and tenant settings (2026-12-20).
- Soft identity such as `same_as` is a relation type a tenant registers, not a TuskDB concept (2026-12-20).
- Anchor statuses record the matcher version (the version of common.anchoring) that produced them, as representations record their producer version (2026-12-20).
- The writer supplies an optional block map on `put`. A citation records the normalized text hash at its ID. Moving a block preserves the citation. A different hash makes it stale and a missing ID makes it dropped (2026-12-21).
- Quote matching normalizes text, and the rules are part of the matcher version (2026-12-21).
- Later: put-block and remove-block change one block and carry that block’s conflict key, so writers on different blocks of one entry do not conflict (2026-12-21).
- Every entry carries an access label; a grant is on the tenant, or on a kind with a label (2026-12-24, replacing separate grants on kinds and on labels).
- Requests name uploaded bytes by an opaque upload ID and never by their hash (2026-12-24).
- A redaction order removes the text of the entry versions it names. Which versions go is decided outside TuskDB, which supplies the list of citing entries and the mechanism (2026-12-21).
- Where a deployment turns per-blob keys on, data keys live in a replicated key table that keeps no old copies, and the cloud key service holds only tenant keys (2026-12-21).
- Keeping blobs under the inline size limit in the metadata database is a later item, built only if reading bodies from object storage measures slow (2026-12-21).
- The metadata store is one implementation with SQLite, DuckDB and PostgreSQL drivers on one schema, one set of statements and one conformance suite; SQLite is the default driver. One database holds every tenant, with `tenant_id` leading every key; another database becomes a driver by passing the suite (2026-12-22).
- The file codec translates paragraph markers into ranges, renders citations as footnotes and translates footnote definitions into `cite`; `/search/<question>/` is a ranked, read-only folder; a mount is a session in follow mode, and pinned mode is later (2026-12-21).
- A save through a mount carries entry-at on the version the file was read at; every read of an entry, at any commit, uses its current kind and label (2026-12-23).
- Per-blob keys are optional and off by default; without them erasure retires blobs at once and collection deletes them (2026-12-21).
- Version 1 is the scope the design overview lists; it starts with the crate layout at the end of section 9 (2026-12-21).
- TuskDB provides interfaces and leaves management to the upper layer and the operator. It processes no raw file: extractors in the upper layer insert representations with `put-representation`, and TuskDB has no processors, job protocol or processor registry. It has no quotas or priority classes: one rate limit per tenant protects the service. It has no backup or restore: the operator uses the tools of the database and the object store (2026-12-23).
