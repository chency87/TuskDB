# TuskDB: later, several servers

Dec 23, 2026 · @Boss · Version 5.0, draft

**Nothing in this document is built, and no other document depends on it.** TuskDB runs as one program on one server, which documents 01 to 07 describe. This document keeps the design for the day one server is not enough, so that nobody has to work it out again, or think about it before then. Section 8 estimates it.

**What would bring it in:** a deployment that must fail over without losing a commit, that reads more than one server can answer, or that has so many feed consumers that they need a log system.

## 1. What changes, in short

| Topic | One server | Several servers |
| --- | --- | --- |
| Calls between components | A function call that hands on the permit | gRPC. A permit cannot travel, so the call carries the credential and the receiving guard checks it: the administrator’s own for a catalog change, a service credential for a worker’s calls |
| Metadata database | SQLite, DuckDB or PostgreSQL | PostgreSQL with a standby and replicas |
| Current access on a read | Read in the same transaction | The replica must first reach the primary’s position |
| Rate limit per tenant | Counted in the process | Each server counts its own requests, so the limit must be divided or shared |
| Change feed | The outbox | The outbox, and optionally a copy in Kafka |
| Crates | A few, with modules inside | One per component and layer, so a server links only what it runs |

## 2. Deployment units

**Decision: every component is its own unit of code, and there are two ways to deploy them.** The components are separate modules, and separate crates once units are deployed apart, behind the same contracts in both, so nothing in the design depends on which one runs.

| Deployment | Units | Metadata database | Fits |
| --- | --- | --- | --- |
| Single binary (default) | All components in one `tuskdb-server` process, calling each other in process. No file is parsed inside it: extraction runs in the upper layer | SQLite by default, or DuckDB or PostgreSQL | Development, product builders, small and single-node deployments |
| Distributed | Each component is its own deployment unit, as the table below lists | PostgreSQL with a synchronous standby and replicas | Deployments that need failover, read scaling or separate credentials per unit |

The single binary is not a reduced version: it runs the same commit pipeline, feed and projections, and passes the same workflow tests. It gives up only what one node cannot give: failover without loss, read replicas, and separate credentials per unit. Moving from it to the distributed deployment is a data migration of each tenant’s rows, run by `tools/migrate`, not a redesign.

The rest of this section describes the distributed deployment, where the parts fail differently, scale differently and need different credentials.

| Unit | Contains | Why it is separate | Scales by | Store credentials |
| --- | --- | --- | --- | --- |
| Adapters | S3 gateway, MCP server, HTTP API, SQL endpoint, each deployed on its own; FUSE runs on the client and calls the HTTP API | Public-facing; each protocol releases on its own schedule | Instances per adapter | None |
| Commit engine | Commit pipeline, capture, blob collection and, where keys are on, key destruction | Sole writer of knowledge, source, history and control data on the primary; its latency is the commit path | Stateless instances; throughput bounded by the DB primary | DB primary (read and write); object storage (put, get, delete); key store (create, use and destroy data keys), only where per-blob keys are on |
| Query service | Reads, entry queries, graph queries, search, lookup\_quote | Replicas serve the data after a primary progress check for current access | Stateless instances plus DB replicas | DB replicas (read); projections (read); object storage (get); key store (use data keys), only where per-blob keys are on |
| Feed publisher | Relay, subscribe streams, consumer cursors | Long-lived subscribe streams must not compete with request traffic; the relay needs one leader per shard | Instances for subscribe streams; relay leaders by tenant shard | A replica of the synchronous standby (outbox); the primary (feed cursors, relay position); the log system, when configured |
| Re-anchoring worker | The feed consumer that compares anchors with new representations | It can lag or restart without touching the commit path | Instances per tenant shard | None: it reads anchors and representation text through the query service and writes through the commit engine |
| Projection builders | One deployment per projection | Each projection can be upgraded, rebuilt or replaced alone | Per projection | Its own projection store; object storage (get); key store (use data keys), only where per-blob keys are on. It reads the vector version visible at the event commit through the query service |
| Control plane | Tenants, grants, access labels, embedding spaces, schemas, tenant settings | Admin-only; changes are versioned and rolled out to the data plane | Instances | DB replicas (read); its writes go through the commit engine |

TuskDB never parses a raw file, and only the file adapter interprets Markdown block markers. Extraction, with its untrusted input, its crashes and its hangs, happens in the upper layer’s own processes.

**What keeps the split robust.**

- **Versioned contracts.** Internal APIs and feed events have published schemas and stay backward compatible for at least one release, so units deploy independently.
- **Migrations without downtime.** Database schema changes are expanded first and contracted only after every unit runs the new version.

## 3. How the units talk

| Decision | Instead of | Why |
| --- | --- | --- |
| Units call each other over gRPC on HTTP/2 with the tuskdb.v1 contracts. client-rs routes each operation group to the unit that serves it, from endpoints in the deployment configuration | A gateway unit in front of all services | One hop fewer, and no unit that every request depends on; the guard of each unit already authenticates |
| The query service reads database replicas directly, kept current by the database’s own physical replication. Those replicas, and the feed publisher’s, replicate from the synchronous standby, never from the primary. Only search, vector and graph projections are built from the feed | Rebuilding the tables from the feed in a separate read store | Versioned rows already give an exact snapshot at any commit; a second copy built from the feed would be a second database to keep correct. A replica that follows the standby can never show a commit that a failover would lose |

**In the single binary** the same units are modules of one process. Calls between them go through the same generated service traits without a network hop, the metadata database is reached through one pool on the configured driver, SQLite by default, and “primary” and “replica” below both mean that one database, written and read on pooled connections. Everything else in this document holds unchanged, which is why the scaffold builds the single binary first.

**Current access on delayed replicas.** At request start the metadata store obtains a current primary read position for the tenant. The serving replica must reach that position before checking credentials, grants, labels, erasure, redaction and session state. For PostgreSQL replicas the store can use a primary WAL position and wait for replay, including changes that do not advance the tenant head. Without replicas a read is already current. Use the historical predicate only for the requested data. Recheck before each streamed page or feed batch. If the check cannot complete, fail closed. Catalog events warm caches and cannot authorize a request by themselves.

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

## 4. PostgreSQL with a standby and replicas

- **History never goes back on failover, in the distributed deployment.** The PostgreSQL metadata database runs with a synchronous standby, so a commit is acknowledged only once a second copy holds it, and every replica that the query service and feed publisher read replicates from that standby, so none of them can show a commit that a failover would lose.

| Failure | What happens | Recovery |
| --- | --- | --- |
| Metadata DB primary unavailable (PostgreSQL) | All writes fail; reads continue from replicas at their last commit | Failover to the synchronous standby, which holds every acknowledged commit. Read replicas and the feed publisher replicate from that standby, never from the primary, so no reader or consumer can have seen a commit the standby lacks. A restore to an earlier point is the only way history goes back; consumers detect it because subscribe checks the commit ID of their last seq |

**Driver capabilities.** A driver also declares capabilities, as a blob backend does: whether it offers read replicas, synchronous replication, access from several processes at once, and which SQL dialect the entry query compiler emits for it. The composition root refuses a deployment that needs a capability its driver lacks; the distributed deployment, for example, needs a driver that several processes can open.

## 5. The Kafka copy of the feed

**Kafka copy (later).** subscribe is always served from the outbox. When a log system is configured, a relay also copies every item into Kafka, one topic per deployment with the tenant as the partition key, for consumers that read Kafka directly: they track Kafka offsets, deduplicate by tenant and commit ID, and see each tenant’s items in seq order. Kafka cannot seek to one tenant’s seq inside a shared partition, so it never serves subscribe.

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

1. subscribe consumers checkpoint the commit sequence number and its commit ID. A consumer that reads Kafka directly tracks Kafka offsets but ignores any (tenant, commit_id) it has already applied, so it can move to subscribe, or back, using the last acknowledged sequence and commit ID. Kafka cannot seek to one tenant’s seq inside a shared partition, which is why subscribe never reads it.

**Relay order.** The relay, which copies the outbox of every tenant, meets the same problem across tenants, so each outbox row records its transaction ID, and the relay copies only rows whose transaction is older than the oldest one still running. Every such transaction has finished, so no row can appear behind the relay later.

Adding or removing the Kafka copy never stops commits or consumers: start the relay from the oldest retained outbox row, let it catch up, and let consumers that want Kafka move to it by their last seq. subscribe consumers notice nothing, because subscribe always reads the outbox.

**Module and backend.** `feed.relay` is one more application module of the feed publisher, and Kafka one more backend.

| Layer | Module | Responsibility | Pattern |
| --- | --- | --- | --- |
| Application | feed.relay | When a log system is configured, copies outbox rows of finished transactions, in transaction order, into the FeedSink and records its position; subscribe never reads the log system | Polling publisher; transactional outbox |

| Backend trait | Operations | The implementation must guarantee | Built in | Others |
| --- | --- | --- | --- | --- |
| FeedSink | publish(events) | Durable once publish returns; publishing the same commit ID again is harmless; a tenant’s events stay in order within one partition | Kafka | Other log systems, such as Redpanda or Pulsar |

Its shared stages: idempotent publish by (tenant, commit_id), retry, metrics.

```rust
pub trait FeedSink: Send + Sync + 'static {       // the optional log-system copy, as in the system architecture
    async fn publish(&self, events: &[ChangeEvent], d: Deadline) -> Result<(), FeedError>;   // idempotent by (tenant, commit_id)
}
```

**Pruning.** With a relay, the outbox keeps every row until the relay has passed it and the retention period has ended, so a lost topic can be refilled from the outbox. It still never waits for a consumer.

**Schema.** `hist.outbox` gains a column and an index:

```sql
  xact_id    xid8        NOT NULL DEFAULT pg_current_xact_id(),   -- the relay reads only finished transactions
CREATE INDEX outbox_relay ON hist.outbox (xact_id);
```

| Decision | Chosen | Rejected | Why |
| --- | --- | --- | --- |
| Relay order | The transaction ID recorded in each outbox row; the relay reads below the oldest running transaction | An identity column read below a watermark | Identity values are taken at insert, not at commit, so a transaction that commits late with a smaller value would be skipped forever |

- **When to add the Kafka copy.** At what consumer count and fan-out should a deployment add the log-system copy beside subscribe?

## 6. One crate per component and layer

One Cargo workspace. Each module group of section 7 is one crate, named `<component>-<layer>`, so the dependency rules are the crates’ declared dependencies and a reviewer can see a forbidden one from the manifest alone. Every published package name carries the prefix tuskdb- (tuskdb-commit-app), because crates.io has one flat namespace; the Rust SDK, client-rs, is published as tuskdb. Four rules decide where code goes:

1. **A trait lives with its owner.** A trait that one service needs and only the core implements goes in that service’s `*-traits` crate. A backend trait, which several services use and others may implement, gets its own `*-trait` crate, so the S3 backend depends on `blob-trait` alone, not on three services.
2. **A unit links only what it runs.** Drivers and backends are Cargo features, so a binary links only those its deployment uses, and no binary links a store it holds no credentials for.
3. **Shared machinery is a runtime crate, not a service.** The guard’s chain, admission, deadlines, tracing and configuration loading are needed by several units but hold no business rule, so they sit in `runtime-*`, beside but outside the common library, which does no I/O.
4. **Everything outside TuskDB is outside the core crates.** Adapters reach TuskDB only through `client-rs`, exactly as a third-party client would, and extractors are clients built outside the workspace against the same core API.

```text
Cargo workspace                one crate per module group, named <component>-<layer>

contracts/
  proto/                       core API and feed events
  sql/                         published schemas kb_v1 and sys_v1
  contracts-rs/                generated Rust types, gRPC stubs, HTTP transcoding
common/                        pure, no I/O
  common-model/  common-preconditions/  common-anchoring/  common-query/
  common-schema/  common-addressing/  common-blocks/
security/                      permission rules and everything that handles a secret
  security-policy/  auth-trait/  keys-trait/
backend-traits/                one crate per backend trait: trait, conformance suite, shared stages, in-memory backend for tests
  blob-trait/  feed-trait/  projection-trait/
runtime/
  runtime-service/             the guard chain, admission, deadlines, tracing, configuration loading
services/
  commit/      commit-api/  commit-app/  commit-domain/  commit-traits/  commit-root/ (bin)
  query/       query-api/  query-app/  query-traits/  query-root/ (bin)
  feed/        feed-api/  feed-app/  feed-traits/  feed-root/ (bin)
  reanchor/    reanchor-app/  reanchor-domain/  reanchor-root/ (bin)
  projection/  projection-app/  projection-root/ (bin)
  control/     control-api/  control-app/  control-domain/  control-traits/  control-root/ (bin)
  tuskdb-root/ (bin)           the single binary: every *-app crate in one process, the metadata store on SQLite by default, in-process calls
providers/                     the only crate that may hold metadata-store credentials
  metadata-sql/                the one metadata store: schema, statements, migrations, connection pool, the backup
                               operation, and the SQLite (default), DuckDB and PostgreSQL drivers as features
backends/                      each enabled by a Cargo feature of a composition root
  blob-s3/  blob-localfs/  blob-postgres/  feed-kafka/
  projection-text-index/  projection-vector-index/  projection-query-cache/  keys-kms/  keys-local/  auth-oidc/  auth-apikey/
client/
  client-rs/                   Rust SDK with the core API client and channel pool
adapters/                      each a binary crate
  file-codec/ (lib, shared by fuse, mcp, http and later s3-gateway)  fuse/  s3-gateway/  mcp/  http/  sql/
tools/
  migrate/ (bin)               applies migrations; moves a tenant between drivers, such as SQLite to PostgreSQL
simulation/                    deterministic harness: every service in one process, the metadata store on SQLite, in-memory backends

Outside the workspace
  web/                         frontend (TypeScript)
  sdks/                        clients in other languages, generated from contracts/proto
```


**Composition roots.** The \*-root crates are the composition roots, the only place where providers and backends are chosen; each backend is a Cargo feature of a root. Every backend lives in backends/; subscribe reads the outbox through the metadata store’s OutboxReader, so no backend needs database credentials. tuskdb-root is the composition root of the single binary: it wires every application crate with the metadata store on the configured driver, SQLite by default, and replaces the gRPC channels between units with in-process calls through the same generated service traits.

The picture shows one unit’s slice, the commit engine, because it is built first; the table gives every crate of the distributed layout; metadata-sql is the one metadata store for every driver, and in the single program these names are modules of the coarser crates in the components document.

![The commit engine crates depend downward; only its root sees the providers](images/06-commit-engine-crates.png)

*commit engine crates · direct dependencies*

Application code is generic over its traits and the root picks the concrete types, so dispatch is static and a provider is chosen at compile time by a Cargo feature, as the architecture decided.

| Crate | Direct dependencies |
| --- | --- |
| **Commit engine** |  |
| commit-api | commit-app, contracts-rs, runtime-service |
| commit-app | commit-domain, commit-traits, blob-trait, keys-trait, common-model |
| commit-domain | common-model, common-preconditions, common-anchoring, security-policy, common-schema, common-addressing, common-blocks |
| commit-traits | common-model |
| commit-root | commit-api, metadata-sql (drivers by feature), one blob backend, a keys backend (optional feature), runtime-service |
| **Query service** |  |
| query-api | query-app, contracts-rs, runtime-service |
| query-app | query-traits, projection-trait, blob-trait, common-model, common-query, security-policy, common-anchoring, common-blocks |
| query-root | query-api, metadata-sql, one blob backend, the projection backends, runtime-service |
| **Feed publisher** |  |
| feed-api | feed-app, contracts-rs, runtime-service |
| feed-app | feed-traits, feed-trait, common-model, security-policy |
| feed-root | feed-api, metadata-sql, feed-kafka (feature), runtime-service |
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
| control-domain | common-model, common-schema, security-policy |
| control-traits | common-model |
| **Shared** |  |
| runtime-service | auth-trait, common-model, contracts-rs |
| client-rs | contracts-rs |
| file-codec | contracts-rs for request and binding types. It constructs wire steps. The query service validates and binds them through common-query |
| adapters | their codec, client-rs, contracts-rs |
| simulation | every \*-app crate, metadata-sql with the SQLite driver, the in-memory backends of the backend trait crates |
| tuskdb-root | every \*-api crate, reanchor-app and projection-app, metadata-sql (SQLite by default), one blob backend, the built-in projection backends, optionally keys-local or keys-kms (off by default), runtime-service |
| control-root | control-api, metadata-sql, runtime-service |
| metadata-sql | commit-traits, query-traits, feed-traits, control-traits, common-model, security-policy, common-query, the database libraries of its drivers (by feature) |

## 7. Verification

| Method | Borrowed from | Checks |
| --- | --- | --- |
| Formal specification of the commit protocol, garbage collection and erasure (TLA+) | AWS’s use of TLA+ for S3 and DynamoDB designs | Later, with the distributed deployment: I1, I2, I3 and I7 under crashes and concurrency |
| Fault injection in staging | Chaos engineering | Feed leader loss, database failover, storage outage; all invariants re-checked afterwards |
| Jepsen runs against a live deployment | Jepsen | Lost updates and stale reads under failover and partitions |

**Models (TLA+, with the distributed deployment).** Three specifications are model-checked before the distributed deployment is built, and kept in step with it:

1. The commit protocol: head lock, write-conflict check, preconditions and outbox row in one transaction (I2, I3).
2. Blob collection with open sessions, retained backups and crashes at each step (I1).
3. Erasure with shared raw blobs: retirement, and per-blob keys (I1, I7).

| Environment | Stores and transports | Faults | Used for |
| --- | --- | --- | --- |
| Staging | PostgreSQL primary with a synchronous standby and two read replicas cascading from it, an S3-compatible store (MinIO), Kafka as the optional feed copy, every deployment unit as in production | Network fault proxy, process kills, database failover, storage outage | L4, L5 and L6 before each release |

| Fault | Injected at | Expected outcome | Checkers |
| --- | --- | --- | --- |
| Primary fails over during a commit | Inside the transaction | That commit either committed once or not at all; seq has no gap | I2, I3 |
| Primary fails right after its local flush, before the standby confirms | Between the primary’s flush and the standby’s acknowledgement | The commit was never acknowledged, and no replica or consumer saw it, because they replicate from the standby; the retry with the same idempotency key commits it once | I2, I3 |
| Replica lags | Read path | Reads with min\_commit wait or time out; none returns an older commit than asked | I8 |
| Network partition between services and the database | Fault proxy | Requests fail within their deadline; no partial commit | I2, I3 |

| Suite | What every case asserts | Catches |
| --- | --- | --- |
| FeedSink conformance | Publishing the same commit ID twice is harmless; durable once publish returns; a tenant’s events stay in order | A sink that reorders or loses a tenant’s events |

Workflow W7 gains a step:

| Step | Call | Expected |
| --- | --- | --- |
| 4 | (Later) Add the Kafka copy while commits continue; a second consumer reads Kafka directly, then resumes at the next sequence with the last applied commit ID | subscribe consumers see no change; the Kafka consumer sees each tenant’s seqs in order, applies each once, and continues on subscribe with no gap or duplicate |

Workflow W6 gains a case. Delay a replica and revoke a grant on the primary. A subsequent read, search, open or feed batch must wait or fail until it can enforce the revocation. Repeat for a relabel and redaction.

It is finished when W1 to W8 pass on PostgreSQL with the units deployed apart, with read-your-writes across replica lag, and a tenant has been moved from SQLite to PostgreSQL by tools/migrate.

## 8. Plan and estimate

This plans everything the design describes, several servers included: 12 to 14 people for 50 weeks. It says nothing about version 1, which the [development plan](08%20TuskDB%20development%20plan.md) covers, and its weeks and dates are only an indication until version 1 has been measured. “GA” and “full scope” mean the release with several servers.

### 8.1 Scope and assumptions

In scope for the full-scope release is everything the design documents specify:

- the seven deployment units: commit engine, query service, feed publisher, re-anchoring worker, projection builders, control plane and adapters;
- the common library, the contracts and client-rs;
- the one metadata store with its conformance suite and its SQLite (default), DuckDB and PostgreSQL drivers, in a single binary or, on PostgreSQL, with the units deployed apart;
- the backends named in the components document: S3-compatible storage and the local file system, a KMS key store and a local one, the Kafka copy of the feed, and the text, vector and graph projections;
- the five access protocols: HTTP, MCP, the S3 gateway, the SQL endpoint and FUSE;
- the test harness, staging environment and operations tooling the test design requires.

Out of scope: upper-layer agents, connectors and crawlers, content quality, and any upper-layer user interface.

Nothing built is thrown away: version 1 builds its components to their final design, behind their final traits, and what it leaves out is added later without a rewrite. In the full-scope plan below, each phase likewise builds components to their final design with their conformance suites, and milestones gate quality.

Planning assumptions, to be confirmed:

| Assumption | Value used | If it changes |
| --- | --- | --- |
| Start | Monday 4 January 2027 | Every date moves by the same amount |
| Team | 1 tech lead, 1 project manager, 10 engineers, rising to 12 by July | Phases 2 to 5 stretch roughly in proportion; phases 0, 1 and 6 barely change |
| Language | Rust for every unit; TypeScript only for a frontend, if one is built | — |
| Design baseline | Documents 01–07, draft revision 5.0 of 22 December 2026 | A design change goes through change control (How the project is run) |
| Calendar | 5-day weeks; 2 weeks a year lost to holidays, spread across phases | — |

### 8.2 Work breakdown

The work splits into 9 workstreams and 28 work packages. Each package ends in crates that pass their tests, so its progress is never a percentage of a guess. Squads are named under Team and staffing.

| WP | Work package | Delivers | Squad | Weeks |
| --- | --- | --- | --- | --- |
| 1.1 | Repository, CI and composition roots | Crate skeletons for every unit, one root per unit, build and release pipeline | Platform | 4 |
| 1.2 | Contracts | contracts/proto (tuskdb.v1, tuskdb.internal.v1), contracts-rs, HTTP/JSON mapping, breaking-change check | Commit | 6 |
| 1.3 | Traits and metadata store | Trait crates of internal-interfaces section 4 with a conformance suite per trait and in-memory backends; the metadata store on its SQLite, DuckDB and PostgreSQL drivers | Commit | 6 |
| 1.4 | Protocol models | TLA+ models of the commit protocol, blob collection and erasure, checked | Platform | 10 |
| 2.1 | Common library, part 1 | common-model, common-addressing, common-preconditions, common-blocks (map validation, UTF-8 slicing and hashing) | Commit | 8 |
| 2.2 | Common library, part 2 | common-anchoring, common-query, security-policy, common-schema, with property tests | Read | 10 |
| 3.1 | Commit pipeline | commit-domain and commit-app: the ten pipeline steps, conflict keys, sessions, idempotency, put, put-block, set-properties, add-relation and cite handlers, stale citations | Commit | 8 |
| 3.2 | Single binary on SQLite | Commit writes and the outbox on the metadata store’s SQLite driver, blobs in a local directory, commit-api, tuskdb-root | Commit | 8 |
| 3.3 | Capture and representations | capture batch, unchanged write results, the put-representation handler, CommitAnchorStatus | Commit | 8 |
| 3.4 | Identity | Alias, merge as redirect, revert, unmerge, uncite and remove-alias handlers | Commit | 8 |
| 3.5 | Erasure and maintenance | KeyManager, keys-kms with its key table, erasure and redaction commits, commit.maintenance (collection, retirement, key destruction, tenant moves), blobs in S3 | Commit | 9 |
| 3.6 | Distributed deployment on PostgreSQL | One composition root per unit, PostgreSQL replicas, the workflows with the units deployed apart, tools/migrate between drivers | Commit, Platform | 10 |
| 4.1 | Simulation and checkers | Simulation crate with a seeded scheduler; the nine invariant checkers | Platform | 10 |
| 4.2 | Staging and workflow scenarios | Staging (PostgreSQL with standby and cascading replicas, MinIO, Kafka); scenarios W1 to W8 | Platform | 19 |
| 4.3 | Faults and consistency | Fault matrix, Jepsen and Elle runs, 100,000-seed nightly | Platform | 13 |
| 4.4 | Performance and upgrades | Performance and capacity table, expand-migrate-contract drill | Platform | 9 |
| 5.1 | Query service | Reads, one entry compiler for filters, bounded hops, fields, counted values, grouped children and membership, explain, lookup\_quote, provenance, client-rs with min\_commit | Read | 10 |
| 5.2 | Projections | Text index, similarity index over inserted embeddings, graph; rebuild from the feed | Read | 13 |
| 6.1 | Feed publisher | feed-app and subscribe over the metadata store’s OutboxReader, cursors and relay position | Pipeline | 8 |
| 6.2 | Extractor fixtures | A test extractor and pre-extracted fixtures for the test corpus; TuskDB itself processes no file | Pipeline | 2 |
| 6.3 | Re-anchoring | ListAnchorInputs, the re-anchoring worker as a feed consumer, late anchors and recovery scans, anchor.status\_changed, upstream\_changed | Pipeline | 8 |
| 6.4 | Kafka copy | Relay in transaction order, feed-kafka FeedSink and its conformance suite | Pipeline | 6 |
| 7.1 | Control plane | control-\* crates, a private catalog write to the commit engine, schema modes, grants, access labels, settings | Pipeline | 11 |
| 8.1 | HTTP and MCP adapters | Shared layout and field name codec, condition discovery and traversal, read bindings, passing on credentials, pooling | Read | 7 |
| 8.2 | S3 gateway and SQL endpoint | S3 codec with the same entry prefixes, conditional writes and SigV4; SQL wire endpoint over kb\_v1 and sys\_v1 | Read | 8 |
| 8.3 | FUSE | FUSE client over client-rs: mount sessions, original-ID saves and temporary replacement, shared block map codec, footnote citations, search folders | Read | 7 |
| 9.1 | Operations | Metrics, traces, dashboards, deployment manifests, runbooks | Platform | 15 |
| 9.2 | Release | Security review, operator documentation, release candidate, 4-week canary soak | All | 5 |

### 8.3 Phases and milestones

Seven phases follow the twelve scaffold steps of the internal-interfaces document; phases overlap where a squad can start before the previous milestone closes. A milestone is met only when its tests pass and the nine invariant checkers stay clean on the state they leave, as the test design requires.

| Milestone | Date | Phase it closes | Scaffold steps | Exit criteria |
| --- | --- | --- | --- | --- |
| M0 Contracts and traits frozen | 26 Feb 2027 | 0 Foundations | 1, 2 | tuskdb.v1 compiles to Rust and HTTP/JSON; every trait has a conformance suite that its in-memory backend, or the metadata store on every driver, passes |
| M1 Commit core proven | 9 Apr 2027 | 1 Commit core | 3 | The commit portions of W2 and W3 pass against the metadata store on SQLite with seeded inputs; I3 and I5 hold in property tests |
| M2 Durable data plane | 18 Jun 2027 | 2 Stores, reads and feed | 4 to 7 | Core cases of W2, W3, W6 and W7 pass on SQLite with seeded source data and direct entry queries; I2 and I3 hold under reordered and failed steps across 1,000 seeds; I8 holds for the text index by rebuild comparison |
| M3 Sources end to end | 27 Aug 2027 | 3 Sources and identity | 8, 9 | W1, W4 and W5 pass on the single binary; TuskDB opens no raw file |
| M4 Feature complete | 24 Sep 2027 | 4 Control, erasure, Kafka, PostgreSQL | 10, 12 | W8 passes; all eight workflows pass via core contracts on staging; the security cases pass |
| M5 Access protocols complete | 29 Oct 2027 | 5 Adapters | 11 | All adapter cases pass, including W6 path equivalence, scoped traversal, paging and saves through two paths; Elle finds no anomaly outside the default rule |
| M6 Release candidate | 12 Nov 2027 | 6 Hardening | — | Performance pass marks met; upgrade drill passes; 1,000 seeds per scenario and a clean 100,000-seed nightly |
| GA, full scope | 17 Dec 2027 | Release | — | Checkers clean on the canary tenant through a 4-week soak; no critical defect open |

### 8.4 Gantt chart

![Full-scope plan: the critical path runs through the commit engine](images/08-gantt.png)

*Gantt · 28 work packages and 8 milestones, January to December 2027*

The same plan as Mermaid, which GitHub and most Markdown editors draw:

```mermaid
gantt
    title TuskDB full-scope plan, 2027 (to be re-estimated)
    dateFormat YYYY-MM-DD
    axisFormat %b
    todayMarker off
    section 1 Foundations
    1.1 Repository, CI, roots        :p11, 2027-01-04, 2027-01-29
    1.2 Contracts                    :crit, p12, 2027-01-04, 2027-02-12
    1.3 Traits, metadata store       :p13, 2027-01-18, 2027-02-26
    1.4 Protocol models (TLA+)       :p14, 2027-01-11, 2027-03-19
    section 2 Common library
    2.1 Common library, part 1       :p21, 2027-01-18, 2027-03-12
    2.2 Common library, part 2       :p22, 2027-02-15, 2027-04-23
    section 3 Commit engine
    3.1 Commit pipeline              :crit, p31, 2027-02-15, 2027-04-09
    3.2 Single binary on SQLite      :crit, p32, 2027-04-12, 2027-06-04
    3.3 Capture, representations     :crit, p33, 2027-05-17, 2027-07-09
    3.4 Identity                     :p34, 2027-06-07, 2027-07-30
    3.5 Erasure and maintenance      :crit, p35, 2027-07-12, 2027-09-10
    3.6 PostgreSQL, distributed      :p36, 2027-07-12, 2027-09-17
    section 4 Verification
    4.1 Simulation and checkers      :p41, 2027-03-01, 2027-05-07
    4.2 Staging and scenarios        :p42, 2027-05-03, 2027-09-10
    4.3 Faults and consistency       :p43, 2027-08-02, 2027-10-29
    4.4 Performance, upgrades        :crit, p44, 2027-09-13, 2027-11-12
    section 5 Read path
    5.1 Query service                :p51, 2027-04-12, 2027-06-18
    5.2 Projections                  :p52, 2027-06-07, 2027-09-03
    section 6 Feed and re-anchoring
    6.1 Feed publisher               :p61, 2027-04-26, 2027-06-18
    6.2 Extractor fixtures           :p62, 2027-07-12, 2027-07-23
    6.3 Re-anchoring                 :p63, 2027-07-05, 2027-08-27
    6.4 Kafka copy                   :p64, 2027-08-16, 2027-09-24
    section 7 Control plane
    7.1 Control plane                :p71, 2027-07-05, 2027-09-17
    section 8 Adapters
    8.1 HTTP and MCP                 :p81, 2027-07-19, 2027-09-03
    8.2 S3 gateway, SQL endpoint     :p82, 2027-08-30, 2027-10-22
    8.3 FUSE                         :p83, 2027-09-13, 2027-10-29
    section 9 Operations and release
    9.1 Operations                   :p91, 2027-08-02, 2027-11-12
    9.2 Release and soak             :crit, p92, 2027-11-15, 2027-12-17
    section Milestones
    M0 Contracts and traits frozen   :milestone, m0, 2027-02-26, 0d
    M1 Commit core proven            :milestone, m1, 2027-04-09, 0d
    M2 Durable data plane            :milestone, m2, 2027-06-18, 0d
    M3 Sources end to end            :milestone, m3, 2027-08-27, 0d
    M4 Feature complete              :milestone, m4, 2027-09-24, 0d
    M5 Access protocols complete     :milestone, m5, 2027-10-29, 0d
    M6 Release candidate             :milestone, m6, 2027-11-12, 0d
    GA full scope                    :milestone, ga, 2027-12-17, 0d
```

The accent bars form the critical path, from contracts in January to the release in December: each one can finish only after the one before it, though 3.3 starts early against the metadata store in a temporary directory. Phases 2 to 5 overlap because squads build against the metadata store on SQLite and in-memory backends before the single binary lands.

### 8.5 Dependencies and critical path

The critical path runs through the commit engine and has no slack: contracts (1.2), commit pipeline (3.1), single binary on SQLite (3.2), capture and representations (3.3), erasure and maintenance (3.5), performance and upgrades (4.4) and release (9.2). A week lost on any of these moves GA by a week.

Everything else has slack: faults (4.3) 2 weeks before M6, projections (5.2) 3 weeks before M4, the control plane (7.1) 1 week before M4, the adapters (8.x) 2 weeks before M6. The metadata store and the in-memory backends let most packages start before what they depend on is finished.

| Package | Waits for | Starts early against |
| --- | --- | --- |
| 3.1 Commit pipeline | 1.2 | The traits of 1.3 and common-model of 2.1, as they land |
| 3.2 Single binary on SQLite | 3.1 | — |
| 3.6 Distributed deployment | 3.2, 1.4 (protocol models) | — |
| 3.3 Capture and representations | 3.2 | The metadata store of 1.3 |
| 3.5 Erasure and maintenance | 3.3 (blob holders) | — |
| 4.2 Staging scenarios | 3.2 for the single binary; 3.6 for staging on PostgreSQL | The simulation (4.1) |
| 5.1 Query service | 2.2, 3.2 (schema) | The reference DDL of the data design |
| 5.2 Projections | 6.1 | A recorded event stream from simulation |
| 6.1 Feed publisher | 3.2 (outbox writes) | The metadata store’s OutboxReader (1.3) |
| 6.2 Extractor fixtures | 3.3 | — |
| 6.3 Re-anchoring | 2.2 (anchoring), 3.3, 6.1 (feed) | A recorded event stream from simulation |
| 7.1 Control plane | 3.2 (the private catalog write) | — |
| 8.1 to 8.3 Adapters | 5.1, 3.2, client-rs | A client-rs pointed at the simulation |
| 9.2 Release | M6 | — |

### 8.6 Team and staffing

Four squads own the workstreams; each owns its units end to end, from code to runbook. The team starts at 12 and reaches 14 in July, when re-anchoring and the adapters run in parallel with the commit work.

| Role or squad | Owns | Jan–May | Jun | Jul–Dec |
| --- | --- | --- | --- | --- |
| Tech lead | Design baseline, change control, critical-path reviews | 1 | 1 | 1 |
| Project manager | Plan, tracker, milestone reviews, risk log | 1 | 1 | 1 |
| Commit squad | Contracts, traits, common library part 1, commit engine (1.2, 1.3, 2.1, 3.x) | 3 | 3 | 3 |
| Read squad | Common library part 2, query service, projections, adapters (2.2, 5.x, 8.x) | 2 | 2 | 3 |
| Pipeline squad | Feed publisher, re-anchoring, Kafka copy, control plane (6.x, 7.1) | 2 | 3 | 3 |
| Platform squad | CI, protocol models, simulation, staging, faults, performance, operations (1.1, 1.4, 4.x, 9.1) | 3 | 3 | 3 |
| Total |  | 12 | 13 | 14 |

Before its own packages start in April, the Pipeline squad works on the trait conformance suites (1.3) and the simulation (4.1). The Platform squad needs one engineer with TLA+ and one with Jepsen experience for the protocol models (1.4) and fault runs (4.3), which belong to the distributed deployment.

### 8.7 Risks

| Risk | Likelihood | Impact | Mitigation | Early signal |
| --- | --- | --- | --- | --- |
| Key hires slip: TLA+ and Jepsen skills for the distributed deployment, two engineers in June and July | Medium | Medium | Open the roles in December 2026; adapters have 2 weeks of slack | A role still open on 1 March |
| Open design questions block late packages: one commit over several files on a mount, the published SQL surface, latency targets | High | Medium | A decision date for each under Open decisions, before the package that needs it starts | A question still open 4 weeks before its date |
| The key table of wrapped data keys must be durable yet keep no old copies, and no cloud key service provides that by itself | Medium | High | Per-blob keys are optional and off by default. Where they are on, the key table is specified in the components document (section 6.1); its conformance suite, with the replication and no-old-copies cases, runs against each target store in phase 0 | A store fails the destroy case, or keeps a recoverable copy |
| The standby-cascade replication topology is hard to operate | Medium | Medium | Staging uses that topology from May; failover drills in 4.3; runbooks in 9.1 | A failover drill needs manual repair |
