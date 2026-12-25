# TuskDB: development plan

Dec 22, 2026 · @Boss · Version 5.0, draft

TuskDB is built as one program on one server: a single binary, SQLite by default, estimated at about 102 person-weeks, which is about eight months for three engineers. What several servers would add, and what that would take, is in [Several servers](09%20TuskDB%20later%20several%20servers.md#8-plan-and-estimate) and is not planned here.

## Version 1 plan

**Scaffold status.** The code holds the contracts with their [wire tests](../contracts/tests/wire.rs); the common library, with block map validation, text normalization and hashing, and property schemas; query validation, the guard and the commit service in tuskdb-core; the path codec; the store ports and the metadata store with its SQLite, DuckDB and PostgreSQL drivers and conformance suites; and the blob trait with its backends, stages and conformance suite. The commit service handles sessions, retries, conflicts, uploads, `capture`, `put`, `set-properties`, `add-relation`, `remove-relation`, `put-representation`, `cite` with exact quotes and `uncite`, including citation states after an edit; it answers every other update type with `unsupported_update`. The query service answers `resolve`, `read`, `query`, `lookup_quote`, `provenance` and `history` from one snapshot per listing. The control plane manages tenants for the operator, and accounts, keys, grants, labels, kinds, relation types and settings inside each; embedding spaces come with search. Blobs persist in a local directory or an S3-compatible service through one adapter. There is no server or file mount yet.

The estimates include the shared entry query and file codec within the existing read and adapter packages. They are judgments, good to about half as much again either way. They are replaced by measured progress as the areas finish.

| Area | Delivers | Person-weeks |
| --- | --- | --- |
| Contracts and common library | The contracts with their HTTP/JSON mapping; block map validation and hashing, anchoring with normalization, entry query steps, selections and layouts, policy | 10 |
| Commit engine on SQLite | Pipeline, sessions, conflict keys, idempotency, the version 1 updates | 12 |
| Citations | cite by quote or proposal, stale citations, provenance | 5 |
| Sources | capture, revisions, put-representation, the re-anchoring worker, upstream\_changed | 8 |
| Identity | Aliases, merge, revert, unmerge | 6 |
| Reads | read, resolve, rendering, filtering, traversal, grouping and discovery, history | 10 |
| Feed and search | subscribe and cursors; the text index; put-embeddings, snapshot-correct vector replay and the similarity index | 8 |
| Access and catalog | Principals, credentials, grants, labels, kind schemas, relation types, embedding spaces, tenant settings, the rate limit per tenant | 8 |
| Erasure and collection | Retire and delete, redaction, blob collection | 5 |
| HTTP and MCP | The two network protocols and the shared file codec for namespace navigation, bound saves, Markdown markers and footnotes; streamed downloads | 7 |
| File mount | The mount’s session, read bindings and editor replacement, search folders | 6 |
| Verification | Checkers, property tests, workflows W1 to W8, a seeded simulation of the commit path | 12 |
| Operations | Packaging, metrics | 5 |
| Total |  | 102 |

| Milestone | Reached when | About |
| --- | --- | --- |
| First slice | A connector captures a PDF, an extractor from the upper layer inserts its text, and an agent writes a cited page with a block map through MCP, reads it back through `query` plus `read` and through its directory path, and edits it as a file without losing its citations. W2 and W3 pass for these interfaces | 37 to 42 person-weeks: a little over three months for three engineers |
| Version 1 | The version 1 parts of W1 to W8 pass on the single binary with every checker clean | 102 person-weeks: eight months for three engineers |

**Order.** The [build steps](06%20TuskDB%20internal%20interfaces%20and%20interactions.md#9-scaffold-order) lead to the first slice before anything else. Steps 1 to 7 are built, and [system tests](../crates/tuskdb-sim/tests/system/main.rs) run them together as one story. The command `tuskdb-server operator-key` calls what step 5 built and comes with the server in step 8.

**Measurements at the first slice.** Run these eight checks to decide which areas need further work.

1. How often `cite` succeeds on real PDFs, with the text the upper layer’s extractor inserts.
2. How often commits conflict on shared pages, which decides put-block.
3. Tokens per ingested source, against a plain-markdown wiki.
4. How many citations a revised source marks fuzzy or orphaned that a person judges unchanged.
5. Commit latency while a bulk import shares SQLite’s single writer with other tenants’ commits, cursor acknowledgements, session opens and blob records. Measure range validation and hashing separately from time waiting for the writer.
6. Hold the current entry count and page size fixed while increasing historical versions and tenants separately. Record cold start, first point read, historical page latency, resident memory and pooled connections in use. Inspect each driver’s query plan and separate driver caches from application allocations.
7. Give agents an unfamiliar schema and the same permissions. Ask them to open a topic, discover a field, narrow a result, open a related page and edit a cited entry that appears under two parents. Ask for companies developing LFP, then for all technologies those companies develop. Record wrong result types and repeated edits of the same ID separately. Compare filesystem calls (`ls`, `read_file`, `write_file`) with structured `query`, `read` and `commit`, then test ranked search separately. Record task success, calls, tokens and elapsed time for each interface on the same corpus and snapshot. For search, hold the indexed commit fixed.
8. Replay the [namespace experiment](research_notes/namespace.md) against the real codec and query service as part of W6. Compare grouped listings, full membership, direct opens and the actions offered before and after each hop. Include repeated filters at the limit and the c53–c54 relationship change. Verify a partner outside the topic never contributes a target, then exercise changed access, stale saves and editor replacement. Measure page cost and traversal fan-out independently.

## Risks

| Risk | Mitigation | Early signal |
| --- | --- | --- |
| A flaw in the commit, collection or erasure protocol is found after code depends on it | Invariant checkers, property tests and a seeded simulation of the commit path | A failing seed that replays |
| The head lock is held long enough to make interactive commits slow | Lock hold time measured at the first slice; limits of 1,000 updates and 256 MiB; group commit stays designed but deferred | Measurement 5 above its budget |
| Quotes are hard to find in real PDFs | Measurements 1 and 4 on real documents; the matcher version is recorded on every anchor status | `cite` fails on text a person can see |
| Metadata drivers drift apart | One implementation, whose conformance suite runs on every driver on every change | A test that passes on one driver only |
| Applications push their data model into TuskDB | Check every design change against the boundary in the design overview | A change names an application's concept as a core table or field |

## When a part is done

Progress is measured in finished parts and passing workflow tests, never in estimates of percent done. A part is done when:

1. Its code sits where the components document says, and CI confirms the dependency rules.
2. Its tests pass, a provider passes its trait's conformance suite, and every workflow it touches passes.
3. The invariant checkers stay clean on the state its tests leave.
4. Any behaviour that differs from the design was first changed in the design documents, in place.

## Open decisions

| Decision | Needed by |
| --- | --- |
| Choose the public product name and check the corresponding package names. TuskDB is a working name shared with an [existing PostgreSQL client](https://tuskdb.app/) | Before publishing packages |
| Latency targets | The measurements at the first slice |
| Which text and vector index each database driver uses, and how query steps and permission filters reach it before the top-k cut | Step 12 |
| Atomic multi-file writes over a mount | Step 13 |
| The published SQL surface of kb\_v1 and sys\_v1 | Step 14 |
| Which cloud key stores the optional KeyManager supports | Step 14 |
| Valid time and partitioning of versioned tables | When a tenant's history calls for it |
