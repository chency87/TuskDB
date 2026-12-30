# TuskDB

TuskDB is a database in development for wikis maintained by LLMs. It’s designed
to let agents edit the same wiki, trace claims to passages in specific source
revisions and query relationships between pages with ordinary file commands.

**Current status** — The Rust workspace generates the [core and file API types](contracts/proto/tuskdb/v1/),
expands entry paths and checks the structure of entry queries and block maps.
Metadata persists to SQLite, DuckDB or PostgreSQL, and files to a local directory or S3.
An operator can create tenants, and an administrator the accounts, keys, grants and page
kinds inside one. Files can be uploaded and captured version by version, and the text an
extractor made from them inserted. Writers create, edit and link entries and cite exact
passages of sources, and edits mark citations stale. Readers open pages at any commit,
select, group and count them by properties and links, look up quotes, trace a claim to its
passage and list who changed what. Entry paths like those below already run as queries.
These are libraries so far: the network server with its file calls, search and the file
mount are still under development.

## What happens when a source changes?

Northwind changes its battery target from **450 Wh/kg by 2028** to **500 Wh/kg by 2029**.
Which sentences in the wiki still rely on the old target?

![At c49, TuskDB flags block b7. At c50, an agent updates it to cite r2.](designs/images/northwind.svg)

At `c49`, TuskDB flags block `b7` because the original quote has only an
approximate match in the November report. The citation still points to the
exact passage on page 4 of September’s report. An agent can find affected
pages by looking for citations to Northwind’s report (`src_9f`) with an
approximate match (`fuzzy`).

```console
$ cd /@c49/entries/system:cited_source_id=src_9f/
$ ls system:anchor_status=fuzzy/
northwind-battery-roadmap.md
```

An archive could keep the September account. Acme’s wiki tracks the latest
target, so an agent updates the sentence and its citation in one commit
(`c50`). If another writer has edited the page since the agent read it,
TuskDB reports a conflict. Readers can still open `c43` to see who wrote
the earlier claim and check it against the original report.

## Which of Northwind’s partners develops LFP batteries?

In TuskDB’s planned [file system][namespace], a **property** describes a
page. A **relation** connects two pages. You can test either with `=`.
Between tests, `/` means **and**. A relation on its own takes you to the
linked pages.

Acme groups pages by domain and topic. Start in `energy/batteries/`,
short for `domain=energy/topic=batteries/`, and find Northwind’s partners.

```console
$ cd /entries/energy/batteries/
$ ls
factorial-energy.md  lfp-battery.md  quantumscape.md  solid-state-battery.md
$ cd works_with=northwind-energy/
$ ls
factorial-energy.md  quantumscape.md
```

![In Acme’s example, Factorial develops LFP batteries and both partners develop solid-state batteries.](designs/images/partners.svg)

**Which partners develop lithium iron phosphate (LFP) batteries?**
From the partner directory, test the `develops` relation.

```console
$ ls develops=lfp-battery/
factorial-energy.md
```

**What else does that company develop?** Follow the same relation from the
matching company. The first step selected Factorial. The second lists all
of its technologies.

```console
$ ls develops=lfp-battery/develops/
lfp-battery.md  solid-state-battery.md
```

From both partners, `ls develops/` also returns two pages. Three links lead
to two distinct technologies. Both companies share the solid-state page.

### One page under several parents

QuantumScape belongs to two topics. Each topic links to the same entry.

```text
/entries/energy/batteries/quantumscape.md ─┐
                                          ├─ one entry, one history
/entries/energy/transport/quantumscape.md ─┘
```

To find pages in **both** topics, join the two conditions. Reversing
the conditions gives the same result.

```console
$ ls /entries/topic=batteries/topic=transport/
quantumscape.md
```

An edit through Batteries appears under Transport on the next fresh read.
Removing the Batteries link leaves the page under Transport. If two editors
open the same version through different paths, the second save reports a
conflict. Historical paths are read-only. HTTP and MCP run the [same queries][queries].
The [same rule applies to a lab with two owners][parents].

[parents]: designs/01%20TuskDB%20design%20overview.md#one-entry-under-many-parents
[namespace]: designs/01%20TuskDB%20design%20overview.md#walkthrough-finding-northwinds-battery-partners
[queries]: designs/05%20TuskDB%20interface%20specification.md#entry-queries

## Build and test

The full suite builds both embedded databases from source. Install stable Rust,
Cargo and a C++ toolchain, then run

```sh
cargo build --locked --workspace
cargo test --locked --workspace --all-features
```

## Provider development

Application code depends on the [metadata traits](crates/tuskdb-store/src/traits.rs),
[feed ports](crates/tuskdb-store/src/feed.rs) and [blob interface](crates/tuskdb-blob/src/traits.rs).
Permission rules and credential checks live in one crate,
[tuskdb-security](crates/tuskdb-security/src/lib.rs).
The composition root enables a Cargo feature, checks what a blob backend guarantees
and supplies a clock and a source of fresh session IDs. No backend is selected
by default in any of these crates.

| Driver | Constructor | Test command |
| --- | --- | --- |
| SQLite | `SqliteStore::open(file_path, clock, next_session, pool_size, writer_wait).await` | `cargo test --locked -p tuskdb-store --features sqlite` |
| DuckDB | `DuckDbStore::open(file_path, clock, next_session, pool_size, writer_wait).await` | `cargo test --locked -p tuskdb-store --features duckdb` |
| PostgreSQL | `PostgresStore::open(config, clock, next_session, pool_size, writer_wait).await` | `cargo test --locked -p tuskdb-store --features postgres` |

All three are drivers under one metadata implementation, with the same
[schema](crates/tuskdb-store/src/sql/schema.sql) and statements. One database holds
every tenant: each key and index leads with `tenant_id`, and every statement binds the
tenant. There is no in-memory metadata provider: the simulation
(`cargo test --locked -p tuskdb-sim`) runs SQLite and a blob directory in a temporary place.

Blobs live in one [object store adapter](crates/tuskdb-blob/src/object.rs). The location
selects the backend, from those that a Cargo feature compiled in:

| Location | Feature | Test command |
| --- | --- | --- |
| `file:///var/lib/tuskdb/blobs` | `local` | `cargo test --locked -p tuskdb-blob --features local` |
| `s3://bucket/prefix` | `s3` | `cargo test --locked -p tuskdb-blob --features s3 -- --ignored` |

The S3 test needs `TUSKDB_TEST_S3_URL` and the usual `AWS_` variables, and any
S3-compatible server. A misspelled S3 setting is refused. On a real bucket, set a lifecycle rule that aborts incomplete
multipart uploads, which an interrupted upload can leave behind.

Each request borrows one of `pool_size` connections. Reads run in one read
transaction. A write, including a commit from `lock_head` to `commit`, holds its
tenant's head lock in a write transaction on its connection. Writers use at
most one connection on SQLite and DuckDB, and all but one on PostgreSQL, so waiting
writers leave connections to reads when `pool_size` is at least 2. Writers of one tenant
queue in the process and take one connection at a time, so a busy tenant leaves the others
free. A writer waits up to `writer_wait` for its turn in the process and again for the lock,
then fails with `Unavailable`:

- SQLite takes the file's write lock (`BEGIN IMMEDIATE`), so writers of all tenants
  serialize.
- DuckDB reports write conflicts only at commit, so a writer takes a process-wide
  lock instead and serializes like SQLite. Only one process can open the file.
- PostgreSQL takes a transaction-level advisory lock on the tenant, so writers of
  different tenants proceed in parallel. Several processes may share the database.
  The database must use the `C` collation, without an ICU locale, and UTF-8, for example
  `CREATE DATABASE tuskdb TEMPLATE template0 ENCODING 'UTF8' LC_COLLATE 'C' LC_CTYPE 'C'`.
  Right after a large first import, grouped listings can be slow until PostgreSQL has
  collected statistics, which autovacuum does within about a minute.
  The connection's `sslmode` decides about encryption. `prefer`, the default, encrypts if
  the server can, without checking its certificate. `require` insists on encryption and on
  a certificate for the host's name from an authority that the system trusts. To trust
  another one, name a PEM file in `SSL_CERT_FILE`. It replaces the system's list, for S3 as
  well, so it must hold every authority the process needs.
  The tests read `TUSKDB_TEST_POSTGRES_URL` from the environment or `.env` and fail
  without it.

Opening a store creates missing tables. Snapshot lookups and pages use SQL, and no
request replays history. Decoded catalogs are cached by commit ID, up to 32 MiB of
encoded catalogs across all tenants. Driver errors are logged through `tracing`. Blob bytes live outside the metadata database.

To add a database, implement the `Driver` trait in
[the SQL module](crates/tuskdb-store/src/sql/driver.rs) and add it to the
[driver tests](crates/tuskdb-store/tests/drivers.rs). They run the
[shared suite](crates/tuskdb-store/src/conformance/metadata.rs), tenant isolation,
cold reopen, rollback and historical reads on a fresh database. The
[blob tests](crates/tuskdb-blob/tests/backends.rs) run the same kind of suite on
each blob backend.
The [commit](crates/tuskdb-sim/tests/commit.rs) and [control](crates/tuskdb-sim/tests/control.rs) tests run
one service at a time on SQLite, a blob directory and real API keys, with a simulated clock.
The [system tests](crates/tuskdb-sim/tests/system/main.rs) run all of it as one story, on real
databases and files, and fail if a built operation is never used:
`cargo test --locked -p tuskdb-sim --all-features --test system`.

[Design overview](designs/01%20TuskDB%20design%20overview.md) · [All design documents](designs/README.md) · [CI checks](.github/workflows/ci.yml)
