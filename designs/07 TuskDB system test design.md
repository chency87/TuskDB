# TuskDB: system test design

Dec 22, 2026 · @Boss · Version 5.0, draft

**Scope.** This document covers the full design. Version 1 is released on the invariant checkers, the property tests and the workflow scenarios in simulation and on the single binary; TLA+ models, Jepsen runs and the staging environment belong to [Several servers](09%20TuskDB%20later%20several%20servers.md). Steps and cases marked (later) are not part of the version 1 gate.

TuskDB is correct when every requirement (R1–R5) and every invariant (I1–I9) holds after any mix of concurrent writes, crashes and upgrades; this document says how that is shown. It also walks through the system’s eight end-to-end workflows, because each system test follows one of them.

## 1. Document control

| Field | Value |
| --- | --- |
| Document | TuskDB: system test design |
| Standard | ISO/IEC/IEEE 29119-3, test documentation (test plan, test design and test case content) |
| Version | 5.0, draft |
| Companion documents | [Design overview](01%20TuskDB%20design%20overview.md) (R1–R5), [System architecture](02%20TuskDB%20system%20architecture.md) (I1–I9, verification methods), [Components and modules](03%20TuskDB%20components%20and%20modules.md) (test seams, conformance suites), [Data design](04%20TuskDB%20data%20design%20IEEE%201016.md) (tables, constraints, lifecycles) |

A change to any requirement, invariant, table or contract in a companion document adds or changes a test here in the same review; section 10 lists which test covers what.

## 2. Scope and approach

A system test passes only when its expected result holds and all nine invariant checkers (section 5) pass on the state it leaves behind. Expected results prove the feature; the checkers catch side effects nobody thought to assert.

| Level | What it proves | Runs against | Main tools |
| --- | --- | --- | --- |
| L1 Unit and property | Pure logic gives the same answer everywhere: anchoring, preconditions, entry queries, path encoding, policy | common-\* and security-policy crates | Property-based tests |
| L2 Component and conformance | Each service is right on SQLite and local blobs; each backend and driver meets its trait | One service; one backend | Conformance suites, anchoring corpus |
| L3 Contract | Core API, feed events and published SQL schemas stay compatible | contracts/ | Protocol Buffers breaking-change check, SQL schema diff |
| L4 System workflow | Each end-to-end workflow (section 3) gives its expected result and keeps I1–I9 | Whole data plane, in simulation and on the single binary | Workflow scenarios (section 6), invariant checkers |
| L5 Consistency under faults | I1–I3 and I7 hold under crashes, delays, reordering and concurrency | Simulation; the single binary with process kills | Deterministic simulation and Elle |
| L6 Non-functional | Throughput ceiling, latency, isolation between tenants, safe upgrades | The single binary | Load generator, migration drills |

Principles:

- **Invariants are the oracles.** Each invariant has an executable checker that reads only the stores, so it runs after any test, any fault run and against a live deployment.
- **Determinism first.** The data plane runs in one process with a simulated clock, network and storage; a failing seed replays exactly, so every bug found becomes a permanent regression test.
- **One scenario, every environment.** Each workflow scenario runs in simulation (fast, with faults), on the single binary (SQLite, DuckDB and PostgreSQL) and as a history check against a live deployment.
- **Black box at the edge.** System tests drive TuskDB only through the core API and access protocols, as an upper layer would; they never write to the metadata database directly.

Out of scope: the quality of upper-layer content, ranking quality of search (only I8 equivalence is tested), and upper-layer interfaces.

## 3. System workflows under test

TuskDB has eight end-to-end workflows; together they pass through every component and every store, so testing each one end to end covers the whole data plane.

![Eight workflows drive every component; the checkers judge the stores](images/07-system-workflows.png)

*system workflows · which component each workflow test exercises*

Read the figure top down: the test driver acts as the upper layer, writes go through the commit engine, reads through the query service, and everything asynchronous is driven by the change feed. Each box names the workflows that exercise it.

| Workflow | What happens | Components exercised |
| --- | --- | --- |
| W1 Capture and representation | Raw bytes become a source revision; an extractor in the upper layer inserts the text it extracted | Commit engine, storage, feed, query service |
| W2 Write and cite | An agent writes a page and cites a checked span of a source | Query service (lookup\_quote), commit engine, projections |
| W3 Concurrent writers | Sessions race on the same entries; conflicts roll back; retries are idempotent | Commit engine, metadata DB |
| W4 Source update and impact | A new revision re-anchors citations and flags blocks whose anchors no longer match exactly | Re-anchoring worker, feed, commit engine |
| W5 Identity | Aliases, merge as redirect, revert, cycle and strong-relation rules | Commit engine |
| W6 Read paths agree | File paths and entry queries agree at one snapshot. History uses the requested commit and search reports index progress. All enforce current access. File saves use the commit engine | Query service, policy, projections, file adapters, commit engine |
| W7 Change feed consumers | Consumers subscribe, resume, fall behind and resynchronize | Feed publisher, outbox |
| W8 Erasure and collection | Erasing sources, collecting garbage blobs | Commit engine, storage, projections; keys where turned on |

## 4. Test environment, harness and fixture corpus

Every system test runs in two environments built from the same application code; only the providers differ. A third row, the live check, only observes.

| Environment | Stores and transports | Faults | Used for |
| --- | --- | --- | --- |
| Simulation | The SQLite metadata store and local blobs in a temporary directory, wrapped to delay and fail; simulated clock and network; one process | Crashes, delays, reordering, lost messages, partial writes, all driven by a seed | L4 and L5 on every change (1,000 seeds per workflow); 100,000 seeds a night |
| Single binary | The default deployment: one `tuskdb-server` process with SQLite and the local file system blob store | Process kills, a full disk | L4 and L5 on every change, on real storage |
| Live check | A production deployment, one canary tenant | None injected | History checking (Elle) and the invariant checkers, continuously |

The harness has five parts, all outside TuskDB and all using client-rs, as an upper layer would:

1. **Workload driver.** Plays personas: extractor, embedder, ingest agent, gardener agent, reviewer, an administrator, and a restricted principal that must see nothing it is not granted.
2. **History recorder.** Logs every call with its invocation and completion time, arguments, result and the commit it returned, in the format the Elle checker reads.
3. **Fault controller.** In simulation, a seeded scheduler; on the single binary, scripts that kill the process or fill the disk.
4. **Invariant runner.** Runs the nine checkers of section 5 after each scenario, after each fault run, and on a timer against the live check.
5. **Fixture loader.** Builds the Northwind corpus below through the core API, so fixtures are themselves a test of the write path.

**Northwind fixture corpus (tenant acme).**

| Kind of data | Fixture | Why it is there |
| --- | --- | --- |
| Kind schemas | Entity v1 (properties country and domain), Concept v1 (property domain), Summary v1 (including optional text property `develops`) and Source v1, mode enforce | Schema validation and kind-version tests |
| Relation types | works\_with (symmetric), develops (weak); about (strong); mentions and in_topic (weak) | Strong-relation and namespace tests |
| Principals | extractor-agent (may read sources and write representations, nothing else), embedder-agent (may read entries and write embeddings), ingest-agent, gardener-agent, alice (person), bob (no grant on the access label confidential), the process:\* system principals | Authorship, delegation and permission tests |
| Source src\_9f | northwind-battery-2026.pdf; r1 page 4 reads “target 450 Wh/kg cells by 2028”; r2 page 4 reads “target 500 Wh/kg cells by 2029” | Citation, re-anchoring and erasure tests |
| Source src\_b7 | Same bytes as src\_9f r1, captured from a different origin | Shared-blob erasure test |
| Representations | The text and layout of each revision as pre-extracted fixtures, inserted by extractor-agent | TuskDB extracts nothing, so the tests supply the text |
| Embedding space | test-space: 8 dimensions, cosine; the vectors are fixtures inserted by embedder-agent | TuskDB computes no embedding, so the tests supply the vectors |
| Entries | northwind-energy (ent\_nw), northwind-bank (ent\_nb), solid-state-battery and lfp-battery (Concept), factorial-energy and quantumscape (Entity with country values), plus one entry labelled confidential | Identity, entry queries and permission tests |
| Relations | factorial-energy and quantumscape works\_with northwind-energy; both develop solid-state-battery; factorial-energy develops lfp-battery | Entry query and graph tests |
| Short field names | Pin the [Acme file options](05%20TuskDB%20interface%20specification.md#entry-namespace) including `domain`, `topic`, `works_with`, `develops` and `developed_by` | Same bindings for every reader |
| Namespace layout | `property.domain` then `outgoing.in_topic`. Give Northwind Energy, both partners, both technologies and the concepts `batteries` and `transport` domain `energy`. Link both partners and technologies to `batteries` with `in_topic`. Link QuantumScape also to `transport`. Leave `notes` (Summary) unclassified and give it the scalar `properties.develops` = `lfp-battery` | Mixed kinds, repeated membership, fallback files and field discovery |
| Access labels | default, internal and confidential | Permission tests |

Schemas, relation types, principals, labels, the embedding space, entries, relations and src\_b7 are loaded at commits c1–c40, so the scenarios in section 6 start at c40, as in the design overview’s running example. The src\_9f files, their pre-extracted text and the vectors are fixture files that the scenarios capture and insert.

## 5. Correctness oracles: one checker per invariant

Each invariant has a checker that reads the stores and returns violations; an empty result is a pass. Seven are queries or scans over the metadata database and storage; I3 and I9 also use the recorded call history.

| Invariant | Checker | Fails when |
| --- | --- | --- |
| I1 Referenced blobs exist | Collect every blob hash a committed row names (entry bodies, snapshot revisions, representation inputs, outputs and layouts), except blobs retired by an erasure, body blobs of redacted versions, and raw blobs of reference-only revisions, which are never stored, and check each object exists in storage, (later: or in ops.blob\_inline for an inline blob) | Any named blob is missing |
| I2 Change feed complete and ordered | Verify a continuous sequence from 1 to the tenant head and one outbox row per retained commit. Replay with retries and compare applied commit IDs after deduplication | Gap, missing logical item, duplicate effect or out-of-order application |
| I3 Head moves only through valid commits | Elle on the recorded history; plus the write-conflict query below | A lost update, or a commit that changed an entry another session changed after its base |
| I4 Citations true when made | Recheck each unredacted anchor against its representation with the recorded matcher. For each unredacted entry version, independently validate its map, slice the body and recompute normalized hashes. Compare each edge against the map at the same commit. | Quote mismatch, invalid range or hash, current edge without a matching block, stale edge without a differing hash or dropped edge with a mapped ID |
| I5 Names unambiguous | Live slugs and aliases are unique in their shared namespace. Redirect chains are acyclic | Any query below returns a row |
| I6 No dangling strong relations | Live strong relations from a live entry whose target’s current version is not in state live | Any row |
| I7 Revisions append-only | Each revision row and its blob hash compared with the previous checkpoint’s copy; erasure may retire and later delete a revision’s blobs, or destroy their keys where keys are on; the revision row and its hash stay | A revision changed or disappeared |
| I8 Projections equal a replay | Rebuild each projection into a scratch instance from a snapshot at commit c plus the feed; run a fixed query set on both | Exact answers differ; for vector search, the top-k sets differ beyond the tolerance set per projection |
| I9 No unauthorized disclosure | Every principal × access protocol × query in a fixed matrix; compare results with the set computed directly from grants, applying the both-ends rule to relations, counts and hits | Any result outside the computed set |

Three of the checkers, as they run on the reference schema:

```sql
-- I2: gaps in a tenant's commit sequence, and heads that disagree with it
SELECT c.tenant_id, c.seq FROM hist.commits c
WHERE c.seq > 1 AND NOT EXISTS (
  SELECT 1 FROM hist.commits p WHERE p.tenant_id = c.tenant_id AND p.seq = c.seq - 1);
SELECT h.tenant_id FROM hist.heads h
WHERE h.head_seq <> COALESCE((SELECT max(seq) FROM hist.commits c WHERE c.tenant_id = h.tenant_id), 0);

-- I3: a commit replaced an entry version that another session wrote after this commit's base
SELECT c.tenant_id, c.seq, v.entry_id
FROM hist.commits c
JOIN kb.entry_versions v ON v.tenant_id = c.tenant_id AND v.to_seq = c.seq
JOIN hist.commits w     ON w.tenant_id = v.tenant_id AND w.seq = v.from_seq
WHERE v.from_seq > c.base_seq AND NOT (w.seq = ANY (c.seen_own));

-- I5: duplicate live names, including a slug and alias of the same entry
WITH names AS (
  SELECT tenant_id, slug AS name FROM kb.entry_versions WHERE to_seq IS NULL AND state = 'live'
  UNION ALL
  SELECT tenant_id, name FROM kb.aliases WHERE to_seq IS NULL)
SELECT tenant_id, name FROM names GROUP BY tenant_id, name HAVING count(*) > 1;

-- I5: UNION stops when all reachable pairs have been seen, even on a cycle.
WITH RECURSIVE walk(tenant_id, origin, cur) AS (
  SELECT tenant_id, from_entry, to_entry FROM kb.redirects WHERE to_seq IS NULL
  UNION
  SELECT w.tenant_id, w.origin, r.to_entry
  FROM walk w JOIN kb.redirects r
    ON r.tenant_id = w.tenant_id AND r.from_entry = w.cur AND r.to_seq IS NULL)
SELECT * FROM walk WHERE cur = origin;

```

The I3 example checks whole-entry replacements. Apply the same base and session test to the relevant relation, block and name keys, including name reuse across the slug and alias tables. For later block writes, compare overlapping keys only. It relies on each commit recording the base its check used, in `hist.commits.base_seq`.

## 6. End-to-end workflow test cases

Before the workflows, decode the interface specification’s JSON examples with the generated Rust types. Check core, file and admin HTTP bindings, the exclusion of private RPCs, both stream directions and the update cases. Compare the wire query from each spelling of the partner path with the structured example. These checks cover the contracts and path translation only.

**What runs today.** The [system tests](../crates/tuskdb-sim/tests/system/main.rs) run this story on SQLite, DuckDB and PostgreSQL with real files: setup by the operator and an administrator, W1, W2 and W3, the capture half of W4, the entry queries, grouped listings, snapshots and history of W6, permissions and a second tenant. Every step is the JSON body that a client would post, with a real API key, and no agent, model or network is involved. All parts are closed and opened again between chapters, and a checker looks for violations of I1, I2, I4, I5 and I7. It calls none of the services, but it reads through the same store and uses the same functions for block hashes and text normalization, so a wrong rule in those would escape it. It checks the state at the head, with the hash of every stored blob, and slugs but not aliases. The story fails if an operation, update or administrative change that is built was never used in it. It numbers commits as they come instead of starting at c40.

The workflow tests run in order as one script on the Northwind corpus: W1 starts at c40, and each later workflow starts where the previous one ended. Commit numbers below are the ones the scenario expects; a different number is itself a failure, because it means a commit was added or lost. Every scenario ends with the checkers it names.

### W1 Capture and representation (ST-W1)

| Step | Call | Expected |
| --- | --- | --- |
| 1 | capture(origin raw/reports/northwind-battery-2026.pdf, bytes sha256:a1b2…) by a connector | c41 by the connector; src\_9f created with revision r1, blob a1b2; blob state referenced; outbox event source.revised at seq 41 |
| 2 | Feed delivers c41 to extractor-agent, which reads the raw bytes of r1 through the core API | The bytes as captured; TuskDB has created no job and parsed nothing |
| 3 | extractor-agent uploads the text and layout with put\_blob and commits put-representation(src\_9f/r1, pdf-text@3, config 7e1c) | c42 by extractor-agent; one representation row with that key; outbox event representation.ready at seq 42 |
| 4 | capture of the same bytes from the same origin | No commit; the response names r1 with created: false |

Negative cases:

- extractor-agent fails after step 2: nothing is committed and the revision has no representation, so lookup\_quote on it finds nothing; a later run of the extractor inserts it.
- The key (a1b2, pdf-text, 3, 7e1c) inserted again with the same content: accepted, no new commit. With different content: 409 representation\_exists, nothing committed.
- (Later) A web page captured in reference mode: no bytes are stored; a representation inserted from the caller’s own copy commits; citing it works, and reading the raw file returns “not stored”.
- A principal without the grant to write representations commits put-representation: refused. A principal without read on the source reads its raw bytes: refused.
- A put-representation whose text blob is not valid UTF-8, or whose layout map breaks the contract: refused, nothing committed.

On a separate copy, capture the existing bytes under a fresh key. Lose the reply, advance the origin to r2 with another key, then retry the first call. Expect r1 and `created: false`, no new revision, no outbox item and no head movement. Repeat for a duplicate representation upload. A batch with duplicate origins fails with `invalid_update` before changing anything.

Checkers: I1, I2, I7.

### W2 Write and cite (ST-W2)

| Step | Call | Expected |
| --- | --- | --- |
| 1 | ingest-agent: open\_session() | Session s-17, base c42 |
| 2 | lookup\_quote(src\_9f, r1, “target 450 Wh/kg cells by 2028”) | A proposal naming `src_9f`, r1, `rep_42` and the quote’s selectors on page 4 |
| 3 | put\_blob(body); commit: put northwind-battery-roadmap (Summary) with `b7` at `[0, 42)`, about → northwind-energy, cite b7 with the proposal | c43; one entry version from\_seq 43; anchor A1 exact on r1; derivation edge (roadmap, b7, A1); outbox seq 43 |
| 4 | Read the entry via the core API, /entries/northwind-battery-roadmap.md and /entries/outgoing:about=northwind-energy/ with min\_commit c43 | The core read returns the sentence and map. The file shows `^b7` with its citation; the directory lists the roadmap |

Run each variation on a separate copy of the fixture. Start rejected creations at c42 and edits at c43. The stored sentence is `Northwind targets 450 Wh/kg cells by 2028.` with no marker or trailing newline.

**Block map cases**

- A missing quote returns `quote_not_found`. Citing an absent ID returns `block_not_found`, even if the literal text `^b7` occurs in the body. Each returns 422 with no committed rows and head still c42.
- Reject empty or duplicate IDs, negative or fractional offsets, empty, reversed, overlapping, unsorted or out-of-bounds ranges, a nonempty map without a body, invalid UTF-8 and offsets inside a multibyte character. Expect 422 `invalid_update`, no head advance and no feed item. Try inline and uploaded bodies where applicable.
- Use the interface example `Café\n\nPilot lines start in 2027.`. Accept `[0, 5)` and `[7, 33)`, reject an end at byte 4. Accept adjacent ranges. Confirm offsets refer to the bytes before whitespace normalization.
- Insert a heading before `b7`, update the offsets and keep the same text. The citation stays current with no stale event. A metadata edit preserves the map. A read at c43, a snapshot there and a revert to that version all recover the original body and map together.
- Retry the original request with the same key but a different map. Expect `idempotency_mismatch`. With a fresh key and current base, changing the range alone writes a new version and emits `entry.updated`. A range that selects different normalized text makes the citation stale.
- Keep the normalized text equal while changing the amount of whitespace. Offsets follow the new bytes and the citation stays current.
- Properties break the Summary schema in enforce mode: 422 schema\_violation naming the field.
- A later put changes the normalized text of `b7` and keeps the ID: the commit lands, the edge to A1 is stale, and a citation.stale event names the block; /entries/system:citation_state=stale/ lists the roadmap; citing A1 for b7 again makes the edge current and empties that selection.
- Omit `blocks` or send `[]` on a full put with the same blob. The citation becomes dropped, emits `citation.dropped` and appears in `/entries/system:citation_state=dropped/`. Restore the ID with the original hash for `citation.current`, or with different text for `citation.stale`. Separately, uncite the dropped edge while the map is empty. Whole-entry search and embeddings continue to work.
- The quote differs from the representation only by a ligature, a line-end hyphen or white space: found, anchor exact.
- A cite with source, revision and quote instead of a proposal, and a put with its body inline: one commit, the same rows as the two-step form.
- An entry labelled internal cites a source labelled confidential: the commit lands; bob, who may not read the source, sees the paragraph without its citation.

With an open stale citation, confirm it by its existing anchor ID. Expect the same anchor, the updated block hash and one `citation.current`. Using another entry’s anchor, an absent block or an erased source must fail without creating an edge.

**Removal cases**

- In one commit put new text for `b7`, cite another passage and uncite A1. Expect `citation.removed` for A1, `citation.current` for the new anchor and no `citation.stale`. Anchor A1 stays readable at c43 and as a row.
- Uncite an edge that is current, stale and dropped. Uncite it again, or confirm it after the `uncite` in the same commit: `not_found`.
- Remove a relation and add one with the same type and ends in one commit: one live relation, with the new properties. In the other order: `relation_exists`. Another writer who adds it from the old base gets `write_conflict`.
- Remove a symmetric relation as a writer of either end, and any other relation as a writer of `to` only: the second is `permission_denied`. When the other end, or the cited source, is hidden, the answer equals the one for an ID that never existed.
- Erase the source, then uncite its anchor and remove a relation to it: both succeed.

Checkers: I1, I2, I4, I8.

### W3 Concurrent writers (ST-W3)

| Step | Call | Expected |
| --- | --- | --- |
| 1 | ingest-agent refreshes s-17 and gardener-agent opens s-21, both at base c43 | Two sessions, same base |
| 2 | s-21 commits a property change on northwind-energy | c44 |
| 3 | s-17 commits a change to northwind-energy | 409 write conflict naming northwind-energy and c44; nothing written to history; head still c44. (Later: the refused updates kept as a rejected submission, readable with rejections and under /history/northwind-energy/rejected/, with no seq and no outbox row) |
| 4 | s-17 refreshes (base c44), re-reads, commits again | c45 |
| 5 | s-17 commits a second batch that changes northwind-energy again, sending the snapshot returned with c45 | c46: c45 is in the writer’s snapshot, so it is not a conflict |
| 6 | s-17 retries step 5 with the same idempotency key | The response names c46; no c47 |

On a separate copy at c43, one session changes the range of `b7` without changing the body blob. A second session at the same base attempts to cite `b7`. Expect 409 `write_conflict` with no new edge or outbox row.

On another copy, remove two different `works_with` relations in concurrent sessions, each checking `entry-at` on the other endpoint. Both commits can succeed because neither changes an entry version. Repeat with both sessions removing the same relation. The second commit must return `409 write_conflict`. Separately, change an entry checked by `entry-at` without touching the second writer’s update keys. The second commit must return `409 precondition_failed`.

Force two requests with the same key to miss the first lookup. Let one commit before the other acquires the head lock. Identical requests return the same IDs with one outbox item. Change the second map and expect `idempotency_mismatch` without the winner’s IDs. The same key from another principal is a new request. Two agents share one session at base c43: the first commits a change to northwind-energy; the second, sending a snapshot without that commit, gets 409 `write_conflict`. Retry after session expiry and check that current authorization still applies. Race refresh against a new write staged at the old base. A refresh that wins must cause `precondition_failed`. A write with an explicit base must detect intervening writes even when both session IDs are null.

Block-level writes (later): two sessions at one base each change a different block of northwind-energy with put-block, and both commit; when they change the same block, or one of them puts the whole body, the second gets 409.

Checkers: I2, I3 (Elle and the write-conflict query), I4 and a check that every 409 left nothing in hist.commits or the outbox (later: and exactly one rejected submission).

### W4 Source update and impact (ST-W4)

| Step | Call | Expected |
| --- | --- | --- |
| 1 | capture new bytes c3d4 at the same origin | c47: revision r2 of src\_9f; r1 unchanged |
| 2 | extractor-agent inserts the representation of c3d4, labelled pdf-text@3 | c48: representation of c3d4 |
| 3 | Re-anchoring checks A1 against r2 | c49: anchor status (A1, r2, fuzzy, matcher version recorded), with the candidate passage on page 4 saved with its score and A1 itself still on r1; events anchor.status\_changed and upstream\_changed(northwind-battery-roadmap b7) |
| 4 | Before the gardener acts, read the roadmap and its provenance at c49. List `/@c49/entries/system:cited_source_id=src_9f/system:anchor_status=fuzzy/` | The roadmap appears once. Its c43 body, block map and properties are unchanged. The citation to A1 on r1 remains `current`. The c49 feed item contains no `entry.updated`, `citation.stale` or `citation.dropped` for the roadmap. |
| 5 | gardener-agent, subscribed to upstream\_changed, puts the sentence “Northwind targets 500 Wh/kg cells by 2029.” with `b7` at `[0, 42)`, cites r2 and uncites A1 | c50; anchor A7 exact on r2; the edge to A1 is closed, so /entries/system:citation_state=stale/ does not list the roadmap |
| 6 | Read /@c43/entries/northwind-battery-roadmap.md | The text and citation exactly as committed at c43 |

On a separate copy at c46, capture a revision that changes the surrounding text but keeps A1’s quote intact. Insert its representation and let re-anchoring finish. Expect `source.revised`, an exact match and no `upstream_changed` for `b7`. With no application write, the roadmap and its citation stay unchanged.

On another copy, create the first anchor on r1 after r2 and its representation are committed. Deliver `anchor.created` twice, crash after the first status commit and resume. Expect one comparison per anchor, revision, representation and matcher version, with one logical impact event for each non-exact result. Repeat after truncation with a full scan. Erase the source between reading inputs and committing results. No saved candidate or event may restore the erased passage.

Checkers: I2, I4, I7.

### W5 Identity: aliases, merge and revert (ST-W5)

| Step | Call | Expected |
| --- | --- | --- |
| 1 | add-alias “Northwind” → northwind-energy | c51; resolve(“Northwind”) returns ent\_nw |
| 2 | merge northwind-bank into northwind-energy | c52: a live redirect ent\_nb → ent\_nw; ent\_nb’s version in state redirected; its relations and aliases now on ent\_nw, and northwind-bank is an alias of ent\_nw, so links to northwind-bank resolve to ent\_nw; I6 still holds |
| 3 | A second session, base before c52, merges northwind-bank into another entry | 409 write conflict on ent\_nb |
| 4 | revert c52 | c53: redirect closed; ent\_nb live again with its relations, aliases and slug; the response lists the commits after c52 that touched ent\_nw |

Negative cases:

- An alias equal to any live slug, including the same entry’s slug, gives 409. A name resembling an ID resolves only through `name`. A request with `entry_id` follows the ID independently.
- Merging northwind-energy into ent\_nb while the redirect from step 2 is live: 409 (would form a cycle).
- Deleting northwind-energy while the roadmap’s about relation (strong) points at it: 409.
- A revert of c52 after a later commit removed one of the moved relations: 409 write\_conflict naming that commit, unless the request lists it in over.
- Merging two entries that both have works\_with to the same entry, or to each other: one live relation remains and none joins the surviving entry to itself; the revert restores every relation.
- After c52, add a relation to ent\_nw and remove one moved relation; unmerge ent\_nb: ent\_nb is live with its other recorded rows back, and the result lists the removed relation as unmoved and the new one as added.

On a separate copy add an alias, delete its owner and check that the name is free. Reuse the alias and try to revert the deletion. The revert must respect the new owner and historical resolution must still find the original owner at the earlier commit.

Checkers: I5, I6.

### W6 Read paths agree (ST-W6)

| Step | Call | Expected |
| --- | --- | --- |
| 1 | At c53 list `/entries/energy/batteries/works_with=northwind-energy/develops/` through FUSE, MCP and HTTP. Compare with structured `query` and `explain`. Later compare the S3 gateway and equivalent PostgreSQL query | The two files `lfp-battery.md` and `solid-state-battery.md` agree with the structured follow result. The corresponding `.fields/develops/` listing in the partner directory reports condition counts 1 and 2. Only LFP narrows the result. Each page uses one compiled statement. Mounted names contain no counts |
| 2 | /@c43/entries/northwind-battery-roadmap.md after c53 | With unchanged visibility, byte-identical to the file read at c43 |
| 3 | At c54 remove only QuantumScape’s `develops` link to solid-state. Run `search` for “solid state cells” with `min_commit` c54. Repeat with `k` 1 and steps whose selection leaves out the first hit | The search waits for its indexes up to the deadline and reports `indexed_through` at least c54 on success. The repeated search returns the best hit in the selection, not an empty answer |
| 4 | bob lists `/entries/kind=Entity/` and requests the corresponding structured entry query. Later, repeat in SQL | Neither the confidential entry nor any count or relation that includes it appears |
| 5 | Compare `/history/northwind-energy/` with `history` at c52 and after c54 through FUSE (later also the S3 gateway) | At c52 include earlier bank commits. After the revert the bank has separate history. The API returns newest first. Compare filenames by commit, independent of shell sort order. Each visible file matches its historical rendering under current access, erasure and redaction rules |
| 6 | ls “/search/solid state cells/” through FUSE, and search with the same text through MCP | The same entries in the same order, named by rank; bob’s listing holds nothing he may not read; the folder is read-only, and refused under /@c43/ |
| 7 | Through a mount, append a paragraph ending ^b8 with a footnote definition that quotes page 4 of src\_9f r2, and save | One commit by the mount’s session with put and cite; the anchor is exact; the map includes `b8` and the stored body contains neither the marker nor the citation markup; the file read back shows the citation as a rendered footnote. A definition whose quote is not in r2 fails the close with quote\_not\_found and writes nothing. Saving the file without the cited ^b8 paragraph lands and records the citation as dropped |
| 8 | (Later) A pinned mount lists /entries/kind=Entity/ before and after another session commits a new entity, then writes to /.tuskdb/refresh | The two listings are identical; after the refresh the new entity appears. A follow mount shows it at the next listing |
| 9 | Through a mount, read northwind-energy.md; another session commits a change to it; list a directory, so the mount’s session moves on; then save the file | The close fails with a conflict that names the other commit: the save carried entry-at on the version that was read |
| 10 | Save an entry from an editor that writes a temporary file and renames it over the original, and from one that writes the file twice | One commit with put in each case; no new entry, no move, no empty commit |
| 11 | Steps 6, 7 and 9 again through MCP and HTTP ls, read\_file and write\_file, with no mount | The same results |
| 12 | embedder-agent commits put-embeddings for the blocks of the roadmap in test-space; search with a query vector in that space | The nearest blocks in order of distance, filtered by the reader’s grants inside the search; a vector of the wrong dimension is refused |
| 13 | A put changes the normalized text of `b7` | The old vector of b7 is no longer returned by search, and /entries/system:missing_embedding=test-space/ lists the roadmap until a new vector is inserted |
| 14 | Start again after step 12. Save the file unchanged, then remove only the `^b7` marker and save again | First save makes no commit. The second changes the map and drops that ID’s citations even if the body blob is identical. Its block vector is no longer served. |
| 15 | Store a range inside a sentence via the core API and attempt to edit through each file interface | The file is read-only. A write returns `read_only` without changing the map. Direct calls preserve and can edit the range. |
| 16 | Write the same two paragraphs via a direct map and via Markdown markers in separate fixtures | Body bytes, map, computed hashes and citation targets agree. Include multibyte text, front matter and rendered footnotes. |
| 17 | Capture a file larger than `query.max_bytes` through `put_blob`, download it with `read_blob`, then break off a download and continue it with a range at the same snapshot | `read` answers `too_large`. The bytes and the hash agree with the original in both cases. The server’s memory does not grow with the file. A caller without access to the source gets `not_found` |

Steps 7 to 17 run on a copy of the tenant taken at c54, so W7 and W8 continue from c54.

**W6 namespace cases.** Run each case on a fresh copy at c53. Compare the file codec and the [structured contract](05%20TuskDB%20interface%20specification.md#entry-queries) against expected IDs and counts computed from the fixture. Exercise the mount and the MCP and HTTP file calls.

| Case | Action and expected result |
| --- | --- |
| Layout and coverage | Compare `/entries/energy/batteries/` with `/entries/property:domain=energy/outgoing:in_topic=batteries/` and the same filters reordered. Each lists Factorial, QuantumScape and the two technology files. Verify `batteries.md` beside `batteries/`, the same QuantumScape ID under transport and `notes.md` at the root. Empty layout lists all members. Hiding the batteries concept removes both its page and the topic name from the energy listing. Members without any visible grouping value remain files |
| Walk the tree | From the battery topic, enter `works_with=northwind-energy/`. List `.fields/develops/`. Try `develops=lfp-battery/` and `develops/` separately. LFP lists only Factorial (count 1, `narrows: true`). Solid-state lists both partners (count 2, `narrows: false`). Open `develops/lfp-battery.md` and verify its concept ID. `develops/developed_by=quantumscape/` lists only `solid-state-battery.md`. `..` returns via the entered path. Recursive enumeration terminates even with cycles |
| Correct a relation | Replay the [partner walkthrough](01%20TuskDB%20design%20overview.md#change-one-relationship). Apply the c54 correction from step 3. The solid-state filter now selects only Factorial (count 1, `narrows: true`). Both partners and both followed technologies remain visible. The same filter at c53 still selects both partners |
| Preserve scope | Add a Northwind partner outside the topic with a third technology. Global traversal finds it. Topic traversal excludes it. Filtering Entity before following develops returns technologies, filtering Entity after that hop returns none in this fixture. Reuse the same relation after a hop. A reverse hop may expand the set |
| Open a member | Under the LFP result, Factorial’s bytes match `/@c53/entries/factorial-energy.md` at c53. Opening QuantumScape there gives `not_found` even to a reader of the entry. The historical path refuses writes |
| Replace via two paths | Open QuantumScape under both topics. Replace through one path with a temporary rename. Expect one version and intact block IDs. Saving the other draft conflicts. Repeat via `read_file` and `write_file`. Missing or mismatched binding gives `invalid_update` |
| Membership changes | Remove the develops relation after opening a company through that filter. A fresh lookup fails there. An authorized edit on the unchanged original ID still succeeds and leaves the edge absent. Repeat with revocation, deletion, redirect and slug reuse. No save reaches a new owner. Patch a grouping property and verify the new listing |
| Explicit intent | Create with matching supplied kind and properties in a property group. An inconsistent description gives `invalid_update`. Creation requiring a relation or hop, filtered delete or move, links and edits to descriptors give `read_only`. Verify explicit rename and delete by ID in the unfiltered selection. No path alone asserts a fact |
| Gateway (later) | Check prefix pagination with the same layout and snapshot, then change access. Refuse stale ETags after a changed rendering or slug reuse. A successful conditional replacement changes only the original ID |
| Direction and binding | `/entries/incoming:develops=quantumscape/` lists only `solid-state-battery.md`. Equivalent orders of filters and the alias `Northwind` bind to the same result as the corresponding slug at c53. At c43 that alias has yet to be added. For either order, `..` follows the path as entered |
| Short names | At the root, `develops=lfp-battery/` selects Factorial. `property:develops=lfp-battery/` selects only `notes.md`. Hiding all targets never switches `develops` to the property. A group named `develops` lists as `%64evelops/`. A relation target named `topic` gives the condition `develops=topic` and the file `develops/topic.md`. A scalar value matching a slug creates no link. Reject duplicate mappings and a changed continuation map |
| Discovery scope | At `works_with=northwind-energy/`, `.fields/domain/` lists only `domain=energy` (count 2, `narrows: false`). After adding that condition, omit `domain`. Keep `works_with` eligible. After `develops/`, offer `domain` on the technologies again. Ordinary listings omit `.fields` and recursive discovery stops at descriptor files |
| Conjunction | Both orders of `topic=batteries/topic=transport/` list only QuantumScape. The first condition alone lists all four battery members without regrouping by domain. Repeat an identical condition and verify unchanged membership. Hide one topic and expect no intersection. Test aliases binding to one target before deduplication |
| Traversal boundary | `develops=lfp-battery/develops/` returns both technologies. Swapping the two steps tests the technologies for LFP development and returns none. `domain/` cannot traverse a scalar. Reject `develops/lfp-battery/` as an unbound positional value after traversal |
| Relation paging | With page size one, enumerate the traversal descriptor then both conditions without gaps. Compare each action to a typed query. Exhaust hops or filters separately and check remaining actions. After both, omit the field. A guessed unrelated or hidden target file gives `not_found` |
| Many parents | Register `parent_of` and link 100 parent entities to one child entity. Read through every parent and the direct path. Verify one child ID, one history, count 100 and one target before paging. Save once and verify one new child version across paths. Remove one link, then hide another parent. Check the two paths separately, surviving paths, historical visibility and distinct export. Remove every remaining parent link and verify direct access to the same child. No membership change copies or deletes the child |
| Field isolation | Give a property and a relation the same name, and add a property called `access_label`. Check `property`, `outgoing` and `system` independently. Reverse the endpoints of `works_with` in a second insert and verify it cannot duplicate the symmetric edge. Check that both traversal directions still find it. Two extracted conditions matching different representations of one revision yield no entry |
| Citation scope | Give one page an exact citation of A and a fuzzy comparison for B. `/entries/system:cited_source_id=src_9f/system:anchor_status=fuzzy/` (A is `src_9f`) excludes it. Add two fuzzy citations of A and count the page once. Capture a newer revision of A. While unchecked and then when exact, the earlier fuzzy comparisons no longer qualify. A historical query before capture still finds them |
| Visibility | Relabel Factorial confidential. For bob, the solid-state count becomes 1 and LFP disappears from the partner value listing, including in historical listings. Check field discovery, direct opens, alias resolution, counts and `explain` for disclosures. Unknown and unreadable relation targets both give empty listings |
| Paging | With page size 1, add a new matching entry between pages. The original listing stays fixed and the next listing sees the change. Page across a group/file boundary. Changing steps, selection, layout or ordering, or restoring, invalidates the old cursor. After revoking a grant or relabelling an entry the listing goes on without what the caller may no longer read. Recheck after warming a cache when available |
| File namespaces | Round-trip properties named `kind`, `outgoing`, `about` and `citations` alongside an `about` relation. Patch `properties.about` and verify the relation survives. Reject duplicate YAML keys and edits to the computed relation list. Test field names containing dots, slashes, `.fields` and `system`. A property named `.fields` must be listed as `property:%2Efields`, separate from the discovery directory. A group value `report.md` appears as `report%2Emd/` beside `report.md`. Escape a colon inside a field name as `%3A`. Case and Unicode variants must stay distinct or fail explicitly on an incompatible mount |
| Representation names | For one input, insert outputs under the same producer and version with different configuration hashes. Both files and IDs must remain distinct. Test a producer containing `@` or `/`. A quote shared by both outputs gives `ambiguous_quote` until a unique proposal is chosen. Reject a proposal pointing to an unrelated revision |
| Encoding and limits | Round-trip `R/D`, `%2F`, `a=b`, Unicode, empty string, dots, booleans and the distinct values `"2026"` and `2026`. Reject malformed escapes, multiple raw equals signs, unknown namespaces and conflicting non-relation values within one run with `invalid_query`. A literal equals sign in data uses `%3D`. Compare one `domain=energy` condition with eight copies. Membership agrees, but only the first listing groups by topic. Reject cursor reuse between them with `invalid_cursor`, including after caching. A ninth filter or layout field, fifth hop or page size 101 gives `too_large`. At each bound test that the other action remains available within its own budget. A timeout returns no partial counts |
| Ranking | Change the index between a search listing and a new lookup. A changed rank and slug pairing fails instead of opening a different entry. An already opened file retains its version subject to current visibility |

Insert a vector and replace it in a later commit without changing the target text. Read and export at each commit and replay the two projection events after the replacement. Each must receive its own vector. Redact one entry version that shares its bytes and target hash with another version and verify only authorized, unredacted uses remain.

Freeze a session listing, then commit and refresh that session. Pass the original snapshot to a separate member read after refresh and verify that it uses the original overlay. Continue paging the original snapshot with its original overlay. Revoke a grant while a listing is open. The next page, open, search or feed batch must enforce the revocation. Repeat for a relabel and redaction. Hold one search index below `min_commit` while the other catches up. Expect `not_yet_applied` on timeout.

Checkers: I3, I4, I5, I8, I9.

### W7 Change feed consumers (ST-W7)

| Step | Call | Expected |
| --- | --- | --- |
| 1 | Consumer analytics subscribes from seq 1 and acknowledges every 10 commits | Apply seqs 1–54 in order, once per commit |
| 2 | In a separate replay kill the consumer after applying 34 with ack 30. Resume as analytics | Delivery resumes at 31; redelivered commits are ignored by commit ID |
| 3 | Prune the outbox below seq 40; a consumer whose cursor is 20 subscribes | Error feed\_truncated, naming the oldest kept seq; it resynchronizes from a snapshot at c54 and subscribes from 55 |

With the oldest retained sequence at 40, resume after c39 using its ID from history. The first item must be c40. Deliver c42 before c41 and verify that the projection waits for the missing item. Crash after applying c41 before acknowledgement. Replaying c41 leaves the index unchanged. Restore a different c41 under the same sequence. Keep the old index offline until a pinned rebuild and verify that the next subscription starts at the successor of the rebuilt commit.

Checkers: I2, I8.

On a separate copy, have two principals use the name `analytics`. Acknowledging c30 as one must leave the other’s cursor unchanged. Restore to c29 and create a different c30. Replaying the original acknowledgement must return `feed_truncated` and leave the cursor unchanged.

### W8 Erasure and collection (ST-W8)

| Step | Call | Expected |
| --- | --- | --- |
| 1 | Erase src\_b7 (its bytes a1b2 are shared with src\_9f r1) | Commit by process:erasure; src\_b7’s anchors redacted (no quote or selectors; IDs and edges kept); a1b2 and `rep_42` remain readable through `src_9f` r1 only. Even historical reads through `src_b7` return `not_found` |
| 2 | Erase src\_9f | The blobs a1b2 and c3d4 and their text and layout outputs are retired in the erasure commit, so no read returns them, and are deleted by the next collection; anchor references cleared before deleting the last unshared representation rows with foreign keys enabled. Anchors A1 and A7 remain redacted; the source.erased event names northwind-battery-roadmap b7; reading r1 or r2 at any commit returns `not_found`, and the provenance of b7 no longer lists them |
| 3 | Session s-30 uploads a blob, never commits, and expires | The blob is collected once its session has expired and no other holder (another session’s put\_blob of the same bytes) is still open |
| 4 | gardener-agent commits a new body for northwind-battery-roadmap without the cited text; then redact its earlier versions | Commit by process:erasure; those versions read as redacted at every commit, with no body, properties or block map; identity, relations and derivation edges stay; entry.redacted is emitted and search no longer returns the old text; the body blobs are retired, and deleted by the next collection |
| 5 | (Later) Steps 1 and 2 again on a deployment with a KeyManager | The key of a1b2 is kept in step 1; both keys are destroyed in step 2, so the bytes and their text outputs are unreadable at once |

On a separate copy, truncate history before c50, then reopen the tenant. Reads and reverts before c50 return `history_truncated`, and so does redacting a version that the cut removed. Redacting a page written before c50 and still live succeeds. Reads at c50 and later, provenance of every anchor and an unmerge of a merge before the cut still work; commit identities before c50 are listed as truncated; all checkers pass on the retained history.

Attempt to revert both the erasure and the redaction and to restore a redacted version through a revert of a later edit. Each fails with `invalid_update` and leaves history unchanged.

Attempt a new capture at an erased origin and a citation using an old proposal. Both must fail.

Checkers: I1, I4, I7, I8, I9.

## 7. Concurrency, fault and recovery tests

The workflows of section 6 run again with faults injected at every step; a run passes when clients see only the documented outcomes (a commit number, a 409, a retryable error) and all checkers pass afterwards.

| Fault | Injected at | Expected outcome | Checkers |
| --- | --- | --- | --- |
| Commit engine dies after the database commit, before replying | Between COMMIT and the response | Client times out; the retry with the same idempotency key returns the original commit | I2, I3 |
| Commit engine dies after put\_blob, before commit | After the blob write | No commit; the blob is collected after its session expires | I1 |
| Object storage unavailable | Storage provider | Metadata reads, queries and SQL work; captures and new bodies fail cleanly; no row names a missing blob | I1 |
| A stored blob is changed or cut short | In the blob directory | A read of the whole blob gives `internal`, never the damaged bytes; the log names the blob | I1 |
| A feed stream breaks | Mid-stream | Consumers resume from their cursors | I2 |
| Projection builder dies or is wiped | Mid-apply | It resumes from its verified sequence and commit ID, or rebuilds; answers match a fresh rebuild | I8 |
| The re-anchoring worker dies or falls behind | Mid-run | Anchors keep their last status; the worker resumes from its feed cursor and each status commits once; commits and reads continue | I2 |
| Connection to PostgreSQL lost | During a transaction | Requests fail within their deadline; no partial commit | I2, I3 |
| Duplicate and reordered messages | Simulated network | Effects applied once per seq | I2, I8 |
| The process dies while it creates a tenant | After the tenant is listed, before its first account | A retry opens the account and returns its key. If the tenant was deleted meanwhile, the retry is refused and the tenant gets no commit | — |
| A grant is revoked while a copy of a finished request waits | Before the copy takes the head lock | The copy gets permission\_denied and learns nothing of the result | — |
| PostgreSQL ends every pooled connection | Between two requests | The next read and the next commit succeed on new connections | — |
| A request stops waiting for a PostgreSQL statement | While the statement runs | The connection is free again at once, even if the first cancel request is lost, and no other request receives the late cancellation | — |
| Many writers of one tenant wait for its head lock | On PostgreSQL, more writers than connections | A commit of another tenant and every read proceed without waiting | — |
| Single binary killed during a commit | Inside the SQLite transaction | After the restart that commit landed once or not at all; seq has no gap | I2, I3 |
| The database is restored to an earlier point | The whole node | Commits after that point are gone. A consumer whose last commit is gone gets feed\_truncated and rebuilds | I2 |

**Isolation, checked with Elle.** The workload driver records many concurrent sessions over a few hot entries, treating each property as a register and each entry’s set of relations as a list. Under the default rule Elle must find no lost update, no dirty or aborted read and no read older than min\_commit; write skew may appear unless the writers listed the entries they read, in which case the history must be serializable.

**Simulation budget.** Every change runs 1,000 seeds of each workflow with random faults; the nightly run uses 100,000. A failing seed is saved with its trace and added to the regression set.

## 8. Component, conformance and contract tests

These run on every change, before any system test, and catch most faults where they are cheapest to fix. Built so far: the blob and metadata suites, embedded recovery and history access without the measurements, the Protocol Buffers check, seeded random tests of the commit path, and one SQLite test that no read scans a table. The anchoring corpus, the plan corpus on three drivers, the generated common-library properties and the composition-root tests are planned.

| Suite | What every case asserts | Catches |
| --- | --- | --- |
| Common-library properties | For random inputs: a quote lookup\_quote finds is accepted by the commit’s re-check; preconditions combine as specified; each listed value round-trips through lookup, equivalent filter orders yield one normalized query; policy hides a relation or count unless both ends are visible; the same body and map yield identical slices and hashes in the commit engine, query service and projections | Disagreement between the query service, commit engine and re-anchoring; leaks through derived data |
| BlobStore conformance | Read after acknowledged write; bytes returned exactly as put; no partially written blob ever visible; delete then get fails cleanly | A blob store that shows a partial write |
| Metadata store conformance | Every driver (SQLite, DuckDB and PostgreSQL) gives the same result for every method of the store traits: a serial order of a tenant’s commits, snapshot reads at a commit and at a session’s base, unique names, versioned block maps on shared blobs, the outbox in commit order | A driver that shows half a commit, or orders two commits differently |
| Embedded recovery | Run the [same metadata suite](../crates/tuskdb-store/src/conformance/metadata.rs) on fresh SQLite and DuckDB files. Reopen after acknowledged writes and after erasure. Force a second SQL insert to fail and check both writes rolled back | Partial commits, lost cursors or recovered content after redaction |
| Embedded history access | Reopen a database whose tenant holds an unreadable historical payload. A lookup for a different version must succeed. Confirm the bad payload fails when explicitly selected. Vary retained versions independently of live rows and measure first read, peak memory and page latency | Replaying every change on open or decoding unrelated history |
| Projection conformance (step 12) | Replay a map-only edit with a shared blob. Check that moved or removed block hits and vectors match a snapshot rebuild. Applying a commit twice equals applying it once; incremental apply equals a rebuild at the same commit | Drift between a live index and a rebuild (I8) |
| KeyManager conformance (where keys are turned on) | A destroyed key can never decrypt again, including from cached handles; the key table is replicated and keeps no old copies | Erasure that leaves data readable |
| Anchoring corpus | A fixed corpus of representations and revised representations runs through the matcher twice; statuses and candidates are identical both times, and equal to the approved ones for that matcher version | A matcher change that alters a status without a new version |
| Entry query plan regression | The generated SQL and the database plan for a fixed corpus of structured entry queries and equivalent directory requests match the approved ones, for SQLite, DuckDB and PostgreSQL; every scan carries the permission predicate | A compiled query that drops the permission predicate; a plan that stops using the relation index |
| Contract compatibility | Protocol Buffers breaking-change check on the core API and feed events; schema diff on kb\_v1 and sys\_v1 | A field removed or retyped within a major version |
| Composition roots | The server starts with SQLite and the local file system, and with disposable PostgreSQL and an S3-compatible server | Wiring and configuration errors before release |


## 9. Security, performance and upgrade tests

### Security

| Case | Expected |
| --- | --- |
| PostgreSQL with `sslmode=require` does not encrypt, or shows a certificate for another name or from an authority that is not trusted | The store does not open, and the log says why |
| A request without a valid credential, on each protocol (API key, OAuth token, S3 SigV4, database login) | Refused by the gate, with the same error on every protocol, whatever the body holds: a malformed one is never read |
| A tenant sends malformed requests with a valid credential | Each counts against its rate |
| An adapter claims another caller or a wider scope than the credential carries | No effect: the guard takes the caller and the scope from the credential alone |
| An agent’s delegated credential asks for more than its person’s grants | Refused; the scope stays within the person’s grants |
| An id from tenant globex used in tenant acme, on every read and write | Not found; nothing about globex is revealed |
| A writer who knows the hash of a page it cannot read commits a page that names the hash | `blob_missing`, as for a hash of nothing |
| A reader is granted Summary pages, and Entity pages labelled confidential | Confidential entities and ordinary summaries appear in reads, listings and counts, and confidential summaries do not |
| SQL endpoint: an INSERT, or a SELECT on hist or ops tables | Refused; only kb\_v1 and sys\_v1 are readable |
| A principal whose credential allows only writing representations commits a put, a relation or a cite | Refused |
| A tenant is suspended, or a key revoked, after a request passed the gate | `open_session` and `refresh_session` are refused with permission\_denied, like a commit |
| An account gets 1,000 keys | Issuing the last one writes one row, and checking a key takes as long as with one |
| A revoked credential, mid-session | The next call is refused; earlier commits still name it |
| A reader without a grant on a source’s label asks for the provenance of a block that cites it | That citation is not shown: no quote, no source and no count |
| An entry is relabelled from internal to confidential; bob reads it at an earlier commit and under /history/ | Refused: every read uses the entry’s current label |
| An entry moves to a kind that bob has no grant on; bob reads a version from before the move | Refused: every read uses the entry’s current kind |
| An entry is relabelled from confidential to internal; bob reads a version written while it was confidential | Allowed: relabelling applies to the whole history, and what it opens is the relabeller’s decision |

### Performance and capacity

| Measure | Method | Pass mark |
| --- | --- | --- |
| Namespace pages | Measure first-page, direct member open and full walk separately on uneven and multi-valued layouts. Compare short paths and explicit steps under identical snapshots and grants | Equal membership and counts, bounded traversal, one selection statement per page. Report latency and duplicate appearances separately |
| Commit ceiling per tenant | Concurrency 1 to 512 on one tenant and spread over many tenants, on SQLite, whose single writer serves every tenant, and on PostgreSQL; lock hold time p50 and p99; the measurements that decide whether group commit is ever needed | Measured and recorded; the sizing’s 4 commits per second sustained with 500 open sessions |
| Pooling | 500 sessions on one server | No more connections in use than the pool’s size; reads keep their latency while writers queue |
| Rate limit | One tenant exceeds the deployment’s rate limit while another reads | The first gets rate\_limited with a retry-after hint; the second’s latency stays within its target |
| Bulk import | 100,000 captures in batches of 1,000 while agents commit on the same tenant | 100 capture commits; the test’s extractor inserts representations 100 per commit, about 1,000 more. The agents’ commit latency during the import is measured and recorded; pacing a bulk load is the importer’s job |
| Read latency per protocol, projection lag | Fixed read mix at rising load | Targets still open in the architecture |

### Upgrade and schema evolution

1. **Expand, migrate, contract drill.** Each step is deployed while the workflow scenarios run, with the old and the new version in turn; the checkers run between steps, and a failed step is rolled back without data loss.
2. **Kind schema change.** Entity v2 adds a required property; entries written under v1 keep kind\_version 1 and read as before; the next commit to such an entry is validated against v2 in the mode v2 sets.
3. **Contract versions.** A new major version of feed events runs beside the old one; consumers of both see the same seqs.

## 10. Traceability, criteria and open issues

Every requirement and invariant is covered by at least one workflow test and one test below the system level.

| Item | Workflow tests | Other tests |
| --- | --- | --- |
| R1 Traceable claims | W2, W3, W4, W6, W8 | Common-library properties; I4 checker |
| R2 Safe concurrent writing | W3, W5 step 3, W6 member saves | Elle; fault matrix |
| R3 Stable identity | W5, W6 namespace cases | I5 checker; merge-then-revert property test |
| R4 Versioned sources and impact | W1, W4 | I7 checker |
| R5 History, audit and erasure | W4 step 6, W6 steps 2 and 5, W8 | BlobStore conformance (delete); later: KeyManager conformance |
| I1 Referenced blobs exist | W1, W8 | I1 checker; BlobStore conformance; fault matrix |
| I2 Change feed complete and ordered | W1–W4, W7 | Metadata store conformance (the outbox in commit order) |
| I3 Head moves only through valid commits | W3, W5 step 3, W6 member saves | Elle; write-conflict query |
| I4 Citations true when made | W2, W3, W4, W6, W8 | Common-library properties |
| I5 Names unambiguous | W5, W6 namespace cases | I5 checker |
| I6 No dangling strong relations | W5 | I6 checker |
| I7 Revisions append-only | W1, W4, W8 | I7 checker |
| I8 Projections equal a replay | W2, W6, W7, W8 | Projection conformance |
| I9 No unauthorized disclosure | W6 step 4 and visibility cases | Security cases; permission matrix; entry query plan regression |

**Entry criteria for system tests.** Levels L1–L3 pass; the Northwind corpus loads through the core API with all checkers clean.

**Exit criteria for a release.**

- Every workflow scenario passes on the single binary and on 1,000 simulation seeds; the nightly 100,000-seed run shows no new failure.
- Elle finds no anomaly outside what the default rule allows.
- The checkers stay clean on the canary tenant through the release candidate’s soak period.
- The performance pass marks in section 9 are met, and no critical defect is open.

Each run records its seed, trace, checker output and environment, so any failure can be replayed.

**Testability requirements on the design.**

- Each commit records the base and the own commits its write-conflict check used (`hist.commits.base_seq` and `seen_own`), so the I3 checker can verify every commit after the fact.
- Every provider takes its clock and id generator from the composition root, so simulation can control both.
- Faults are injected only through providers; the services carry no test-only code paths.

**Open issues.**

- Latency and projection-lag targets are still open in the architecture; section 9 records measurements until they are set.
- The tolerance for I8 on vector-search projections is set per projection, and still undecided.
- How often the checkers run against a live deployment, and whether they sample, depends on their cost at scale.
