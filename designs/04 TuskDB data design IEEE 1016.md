# TuskDB: data design (IEEE 1016)

Dec 22, 2026 · @Boss · Version 5.0, draft

**Scope.** This document describes the full data design. Version 1 creates the tables its features use (design overview, Version 1 and later); ops.raw\_blob\_keys, the rejected-submission table, `changed_blocks`, ops.blob\_inline, and the `reference` capture mode arrive with the features that need them.

## 1. Document control

This software design description follows IEEE 1016-2009. Maintain one current draft under [change control](#13-change-control). The document revision is independent of the first product release and its planned API, `tuskdb.v1`.

| Field | Value |
| --- | --- |
| Document | TuskDB: data design |
| Standard | IEEE 1016-2009, Software Design Descriptions |
| Version | 5.0, draft |
| Status | Draft |
| Companion documents | [Design overview](01%20TuskDB%20design%20overview.md) (requirements R1–R5, concepts); [System architecture](02%20TuskDB%20system%20architecture.md) (components, invariants I1–I9); [Components and modules](03%20TuskDB%20components%20and%20modules.md) (modules, contracts, extension points) |

## 2. Introduction

### 2.1 Purpose

This document defines every piece of persistent data TuskDB keeps: what it means, how it is keyed, which constraints hold, how it changes over time, and which requirement it serves. Implementers of the core services build the database and storage layout from it; reviewers use it to check that R1–R5 and I1–I9 are met.

### 2.2 Scope

| In scope | Out of scope |
| --- | --- |
| The metadata database: control, knowledge, source, history and operations data | Projection internals (search, vector and graph indexes), which are rebuildable |
| The object storage layout for blobs | Wire formats of the APIs (interface specification) |
| Lifecycles, retention, erasure and schema evolution | Deployment and capacity (system architecture) |

### 2.3 Context

The commit engine is the only writer of knowledge and source data, and the control plane of control data. Both write history the same way: as commits under the tenant’s head lock. Each operations table has one owner (section 6.6). All other components only read. Every change to knowledge is made at one commit: versioned rows record the commit at which they became and stopped being current, append-only rows record the commit that wrote them, and so any past state can be read.

### 2.4 Boundary with the upper layer

TuskDB’s data model contains only what every LLM wiki, memory or knowledge product needs from storage. The upper layer’s own data model (which kinds of pages exist, what their fields mean, which relations they use) is never a table or column here; it is tenant data, stored in generic containers and described by schemas the tenant registers.

| Belongs to TuskDB (fixed in this document) | Belongs to the upper layer (tenant data, opaque to us) |
| --- | --- |
| Entry identity, versions, slug, kind name as a reference, properties container, body blob, optional block map, state (live, deleted, redirected) | Which kinds exist (Entity, Concept, Summary, Person…) and what their properties mean |
| Relation identity, ends, type name as a reference, properties container | Which relation types exist (`works_with`, `develops`, `about`…) and what they mean |
| Aliases, redirects, merges as mechanisms | Deciding that two entries are the same |
| Sources, revisions, representations, anchors, anchor statuses, derivation edges | Summaries, trust levels, verification status, quality scores |
| Commits, the history head, sessions, outbox, blobs, feed cursors | Ingestion queues, extraction of raw files, agent memory, prompts, gardener state |
| Tenants, principals, grants, and the schema catalog as a mechanism | The schemas registered in it |

**Rules.**

1. No upper-layer concept appears as a table, column or enum value in sections 6 and 7.
2. Upper-layer fields live in `properties` (JSON validated against the tenant’s kind schema) or in the upper layer’s own storage.
3. The only built-in interface is `Source`, because mapping knowledge to raw files is a TuskDB capability. Every other kind and interface is registered by the tenant.
4. TuskDB never parses meaning out of a body. Reading link syntax such as `[[…]]` and committing `mentions` relations is an upper-layer writer’s work, committed like any other write; extracting text from raw files is upper-layer work too, and its result is inserted as a representation.

In the running example, `Entity`, `Summary`, `works_with` and `develops` are registered by the wiki product. TuskDB stores `kind = 'Entity'` as a name that points to a registered schema, and `{"country": "US"}` as properties it validates but does not interpret.

### 2.5 References

- IEEE 1016-2009, *IEEE Standard for Information Technology — Systems Design — Software Design Descriptions*.
- [TuskDB: a knowledge substrate for LLM wikis](01%20TuskDB%20design%20overview.md).
- [TuskDB: components and modules](03%20TuskDB%20components%20and%20modules.md).
- [TuskDB: system architecture](02%20TuskDB%20system%20architecture.md).
- W3C Web Annotation Data Model (selectors used by anchors).

### 2.6 Terms

Terms such as entry, kind, relation, source, revision, representation, anchor, commit and precondition are defined in the design overview. This document adds:

| Term | Meaning |
| --- | --- |
| Commit sequence (`seq`) | A 64-bit number per tenant, assigned at commit, that orders all commits of that tenant |
| Versioned row | A row that records the `seq` at which it became current (`from_seq`) and stopped being current (`to_seq`, empty while current) |
| Live | Current at the latest commit: `to_seq` is empty |
| Blob | Immutable bytes in object storage, named by the SHA-256 of their content |

## 3. Stakeholders and design concerns

| Stakeholder | Concerns this document must answer | Addressed in |
| --- | --- | --- |
| Core service developers | Which tables exist, their keys and constraints, and how a commit writes them | Sections 6, 7 |
| Upper-layer builders | What an entry, relation, anchor or revision holds, and how it can be queried | Sections 5, 6 |
| Operators | What can be deleted, and when | Section 9 |
| Auditors and compliance | How past states are read, who changed what, and how erasure reaches derived data | Sections 7, 9, 11 |
| Maintainers | How the schema changes without breaking readers or losing history | Sections 10, 13 |

## 4. Viewpoints used

IEEE 1016 lets a design description choose the viewpoints that matter for its concerns. This document uses two.

| Viewpoint | Covers | Sections |
| --- | --- | --- |
| Information | Persistent data: entities, attributes, relationships, constraints, access paths and data management | 5 conceptual, 6 logical, 7 physical, 9 lifecycle, 10 evolution |
| State dynamics | The states an entity moves through and the events that move it | 8 |

Composition, interfaces and interactions are covered by the system architecture and the interface specification, not repeated here.

## 5. Information view: conceptual model

Three ideas shape the model: identity is separate from content (an entry never changes; its versions do), citations are their own entities pointing to exact source revisions, and every committed change carries its sequence number.

![Identity, versions and citations are separate entities](images/04-conceptual-model.png)

*conceptual model · knowledge, sources and history entities*

| Relationship | Cardinality | Meaning |
| --- | --- | --- |
| Entry — Entry version | 1 to many | One live version at a time; older ones are history |
| Entry — Alias, Redirect | 1 to many | Other names, and merges, resolve to the entry |
| Entry — Relation version | 2 to many | Each relation connects a from entry and a to entry |
| Source — Entry | 1 to 1 | A source is an entry whose kind implements `Source` |
| Source — Source revision | 1 to many | Every captured version, never overwritten |
| Source revision — Representation | many to many, by blob | One inserted output per (blob, producer, version, config). A reader must name a readable source revision to reach it |
| Anchor — Source revision, Representation | many to 1 each | Each anchor names one source revision and references one representation until redaction |
| Anchor — Anchor status | 1 to many | One status per later revision, representation and matcher version checked |
| Derivation edge — Entry, Anchor | many to 1 each | A block of an entry cites an anchor |
| Commit — Outbox event | 1 to 1 | Written in the same transaction |
| Head — Commit | 1 to 1 | The head names the tenant’s latest commit |
| Session — Commit | 1 to many | A session may commit several times while it is open |

## 6. Information view: logical model

The model groups entities by owner. Knowledge entities are versioned rows on one linear history per tenant; source, representation and history entities are append-only; control and operations entities are ordinary mutable rows owned by one component each.

### 6.1 Modeling rules

1. **Every row belongs to one tenant.** `tenant_id` is the first part of every key, and no constraint or query crosses tenants. The keys listed in sections 6.2 to 6.6 leave it out.
2. **One history per tenant.** Every commit lands on the tenant’s single history, whose latest commit the head row records; there are no branches. Workstreams share that history, as a semantic file system keeps one store: sessions isolate work in progress, and queries give each workstream its own slice. Review before changes land is an upper-layer workflow on commits with checks (rationale in section 12).
3. **Versioned rows, never updates in place.** A change to a knowledge entity closes the current row (`to_seq` set to the commit) and inserts a new one (`from_seq` = the commit). A read at commit c sees rows with `from_seq ≤ c` and (`to_seq` empty or `> c`).
4. **Sessions read a snapshot plus their own writes.** A session reads rows that were written at or before its base, or by its own commits, and not closed by either. The base moves only when the client refreshes the session, as a database transaction keeps one snapshot.
5. **Immutable identity.** Entry, relation, anchor and source IDs are assigned once and never reused.
6. **Blobs by hash.** Any large content is a blob reference (`sha256`), never stored in the database.
7. **Write conflicts by conflict key.** A commit conflicts when a row carrying one of its conflict keys was written after its base by a commit outside the snapshot the writer read. Only the own commits named in that snapshot are excluded; another own commit counts like any other writer’s. The keys are an entry (its versions), a relation (its versions), a relation type with its two ends (for add-relation), a name (a slug or an alias), and one block of an entry (its text and its derivation edges). A citation update checks its block key against any replacement of the body or map by another session since the base, including a map-only edit. A relation, alias or citation is not a change to the entries it names, so adds with distinct relation keys can share an endpoint without conflicting. A put-block or remove-block (later) carries the key of its block, not of the entry, and its entry version lists the blocks it changed; it conflicts with another session’s change to the same block or to the entry as a whole, never with a change to a different block. Every other update that writes an entry version carries the entry’s key and conflicts with any later version of that entry.
8. **A block belongs to an entry version.** A writer gives each addressable range a stable ID within the entry. The pair `(entry_id, block_id)` identifies the block across edits. The version’s `block_map` locates it in that version’s body. Two versions can share a blob and have different maps.

**Block map.** Each element has `id`, `start`, `end` and a server-computed `text_hash`. A writer supplies only the first three. The empty array is valid and is the only map allowed without a body.

- IDs are nonempty, case-sensitive strings, unique in the map. Writers keep the ID when moving a block and choose a new ID for unrelated text.
- Ranges are ordered by start and do not overlap. They can touch or leave gaps. Integer offsets count bytes in the original UTF-8 body, starting at zero. Both ends must fall on character boundaries and satisfy `0 ≤ start < end ≤ body length`. The end is exclusive.
- The commit engine slices the original bytes first, then hashes the normalized text of each slice using SHA-256 and the fixed block normalization in document 03, section 3. The hash is stored as lowercase hexadecimal in the map. Offsets and IDs do not enter the hash.
- A full `put` replaces the map, even for an unchanged blob. Omission means an empty map. Metadata edits preserve it. Revert and historical reads use the map and body of the same version. A map change alone is an entry update and follows the same conflict and citation rules as a body change.

### 6.2 Control entities (written by the control plane)

| Entity | Key | Main attributes | Constraints |
| --- | --- | --- | --- |
| Tenant | `tenant_id` | name, state (active, suspended, deleting), encryption key ID where per-blob keys are on | Name unique among the tenants that are not being deleted. One reserved tenant holds the operator’s accounts and no entries. The rows of a deleting tenant go after its last blob is collected |
| Principal | `principal_id` | kind (account, system), display name, disabled. People and agents are both accounts; TuskDB does not tell them apart | System principals are named `process:*` and are created by the worker that uses them, never by a request |
| Credential | `credential_id` | principal, scope (each permission it may use, with the kinds it covers or every kind), expires at, revoked at, fingerprint of its API key (absent for an external issuer) | The scope only narrows the principal’s grants, and a permission it does not list is refused. A revoked credential is kept, because commits name it |
| Grant | `grant_id` | principal, permission (`read`, `write`, `represent`, `embed` or `admin`; none implies another), target (the tenant, or one kind or every kind with one access label; tuskdb.v1 has no per-entry grants) | Evaluated by the policy library: an entry is readable if one grant covers its kind and its label; a read at any commit uses the entry’s current kind and label, so changing either applies to the entry’s whole history |
| Access label | name | retired | Every entry version names a registered label; a label in use is never deleted. `default` exists in every tenant |
| Kind schema | `kind`, `version` | JSON schema of properties, interfaces implemented, mode (off, warn, enforce) | Versions are append-only |
| Relation type | `type`, `version` | forward name, optional inverse display name, allowed source and target kinds, strength (strong, weak), symmetric, retired at | Versions are append-only |
| Tenant setting | name | value; the commit that set it says who and when | The name is declared by control.settings and the value fits its declared type. Deployment configuration is read at start and is not stored here |

### 6.3 Knowledge entities (versioned; written by the commit engine)

| Entity | Key | Main attributes | Constraints |
| --- | --- | --- | --- |
| Entry | `entry_id` | created at commit | Identity only; never deleted, so history and redirects stay valid |
| Entry version | `entry_id`, `from_seq` | kind and kind version, slug, properties (JSON, validated by the tenant’s kind schema), body blob, `block_map` (ordered JSON array), changed blocks (`NULL` when the whole entry changed), access label, state (live, deleted, redirected), redacted at, `to_seq` | One live version per entry; slug unique among the tenant’s current versions in state live |
| Alias | `name`, `from_seq` | entry, `to_seq` | A live alias names exactly one entry. It cannot duplicate any live slug |
| Redirect | `from_entry`, `from_seq` | to entry, moved set (the relations the merge moved or closed, and the aliases and slug it moved), `to_seq` | Live redirect chains have no cycles; while a redirect is live, its source entry’s current version is in state redirected |
| Relation version | `relation_id`, `from_seq` | type and type version, from entry, to entry, properties, `to_seq` | Both ends exist and are in state live at `from_seq`; at most one live relation of a type joins the same two entries; a merge moves every end that names the merged entry to the surviving one, and closes instead any relation that would then repeat a live one or join the surviving entry to itself; a strong relation blocks deleting its target |

### 6.4 Source and citation entities (written by the commit engine; append-only, except versioned derivation edges and deletions for retirement, erasure and redaction)

| Entity | Key | Main attributes | Constraints |
| --- | --- | --- | --- |
| Source | `entry_id` of an entry whose kind implements `Source` | origin (path, URL or connector reference), capture mode, `erased_seq` | One source per origin per tenant. An erased source keeps its ID and origin reserved |
| Source revision | `source_id`, `rev_no` | blob, media type, size, captured at, captured by, commit | `rev_no` increases by one; rows are never changed. For a reference-only source no bytes are stored: the row records the hash, size and media type the caller gives, and representations are inserted from the caller’s own copy |
| Representation | `representation_id` | blob it was made from; producer, producer version and config hash, all three given by the extractor that inserted it; output blob, layout blob, extracted properties (JSON), commit | Unique on (tenant, blob, producer, version, config hash); the content of a key never changes |
| Embedding space | name | dimension, distance (cosine, dot or euclidean) | Registered in the catalog by the tenant; every vector in a space has its dimension |
| Embedding | target, space, text hash, commit | target (a block of an entry, a whole entry, or a span of a representation), the vector, the text hash (the mapped normalized hash for a block), commit | Inserted by the upper layer with put-embeddings; append a row for each replacement. For a target, space and text hash select the highest sequence visible in the snapshot, including the session’s own writes. Serve a vector only if the target exists and its current hash matches the stored hash. A condition such as `system:missing_embedding=test-space/` checks mapped blocks, or the whole body if the map is empty. Deleted with its source on erasure, and with its entry version on redaction |
| Anchor | `anchor_id` | source, revision, representation, matcher version, selectors (JSON: fragment, position, quote with prefix and suffix), quote hash, commit, redacted at | The quote occurred in the representation, under that matcher version, when the anchor was created (I4). Erasure clears the selectors, quote hash and representation reference together and records the redaction commit |
| Anchor status | `anchor_id`, `rev_no`, `representation_id`, `matcher_version` | status on that later revision (exact, fuzzy, orphaned), candidates (the passages the matcher found there, each with selectors and a score at or above the matcher version’s declared floor; empty unless fuzzy), commit | Keyed by anchor, revision, representation and matcher version; a new matcher version adds rows and never changes old ones |
| Derivation edge | `edge_id`, `from_seq` | entry, block, anchor, block hash (of the block’s normalized text when it was cited or confirmed), state (current, stale, dropped), `to_seq` | For unredacted versions, a current or stale edge has a mapped ID and a dropped edge has none. A different normalized hash makes the edge stale. Citing the same block and anchor again confirms the new hash. A commit that drops the block writes one in state dropped; if a later map restores the ID, the edge is current when the text hash matches and stale when it does not. No commit is refused for its effect on citations |

### 6.5 History entities (written by the commit engine; commits are append-only, the head and sessions are mutable, outbox events are pruned)

| Entity | Key | Main attributes | Constraints |
| --- | --- | --- | --- |
| Commit | `seq` | commit ID, principal, credential, session, base seq and seen own commits (what its write-conflict check excluded), catalog version, idempotency key, requesting principal, request hash, result IDs, message, created at | `seq` gap-free per tenant, assigned at commit; idempotency key unique per tenant and requesting principal; refused requests leave the key free |
| Successful write without a change | requesting principal, idempotency key | request hash, ordered result IDs and flags, head seq when recorded | Retain with tenant history. Shares the commit key namespace. No new seq or outbox item |
| Head | none beyond `tenant_id` | head seq | One per tenant; every commit locks it and advances it |
| Session | `session_id` | principal, credential, base seq, expires at | The row exists until the session is closed, or expired and removed. May commit several times while open. The base moves only when the client refreshes the session |
| Outbox event | `seq` | commit ID, events (canonical feed events, encoded as contracts define them), created at | Written in the commit transaction (I2) |

### 6.6 Operations entities (mutable; one owner each)

| Entity | Key | Main attributes | Owner |
| --- | --- | --- | --- |
| Blob record | `sha256` | upload ID (unique in the tenant; absent for bytes that only came inside a request), location (backend or inline), state (pending, referenced, retired, deleting with a claim lease), held until (the latest expiry among the sessions, and later the rejected submissions, that hold it), key (the raw blob whose data key encrypts it, or the tenant key), retired at, created at | Commit engine (put\_blob and commits; commit.maintenance retires and collects) |
| Inline blob | `sha256` | the encrypted bytes of a blob under the inline size limit that uses the tenant’s key | Commit engine (put\_blob writes it; commit.maintenance deletes it with its blob record) |
| Raw blob key | `sha256` of a raw source blob | data key ID in the key store, destroyed at; the same key encrypts every blob derived from this raw blob | Commit engine (capture; commit.maintenance destroys the key after erasure) |
| Feed cursor | principal ID, consumer name | last acknowledged `seq` and that commit’s ID, updated at | Feed publisher (feed.cursors) |
| Rejected submission (later) | rejection ID | principal, session, idempotency key, base seq, failure kind (write conflict or precondition), the entries and commits it conflicted with, the submitted updates as canonical protobuf, the blobs they name, created at, expires at | Commit engine (commit.rejections) |

## 7. Information view: physical model

This model is held by the one metadata implementation on any driver that passes the store conformance suite (components and modules, section 6.1): SQLite, the default, DuckDB and PostgreSQL. One database holds every tenant. The DDL in sections 7.1 to 7.3 is the reference model, written for PostgreSQL: it states the rows, keys and constraints the design relies on. The implementation holds the same information in one shared schema that every driver runs unchanged (section 7.7); a driver qualifies by passing the conformance suite, not by matching this DDL. It is the reference for the history, knowledge and source tables whose constraints carry the design; sessions, control and operations tables follow the logical model directly, with tenant\_id leading every key.

### 7.1 History

```sql
CREATE TABLE hist.heads (
  tenant_id  uuid   PRIMARY KEY,
  head_seq   bigint NOT NULL,        -- last committed seq; every commit locks this row
  truncated_before bigint NOT NULL DEFAULT 1   -- history cut (section 9.3); reads before it fail
);

CREATE TABLE hist.commits (
  tenant_id       uuid        NOT NULL,
  seq             bigint      NOT NULL,
  commit_id       uuid        NOT NULL,
  principal_id    uuid        NOT NULL,
  credential_id   uuid        NOT NULL,
  session_id      uuid,
  base_seq        bigint,                 -- base the write-conflict check used
  seen_own        bigint[] NOT NULL DEFAULT '{}',   -- own commits after the base the check excluded
  catalog_version bigint NOT NULL,        -- catalog the commit was checked against
  idempotency_key text,                   -- NULL once history truncation passes this commit
  requester_id    uuid        NOT NULL,   -- caller, even when a process authors the commit
  result_ids      jsonb,                  -- ordered result IDs and flags only
  request_hash    bytea,   -- digest of the canonical request: same key, other request → idempotency_mismatch
  message         text,
  created_at      timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (tenant_id, seq),
  UNIQUE (tenant_id, requester_id, idempotency_key)
);
CREATE INDEX commits_by_session ON hist.commits (tenant_id, session_id, seq);   -- a session's own commits

CREATE TABLE hist.write_noops (
  tenant_id       uuid  NOT NULL,
  idempotency_key text  NOT NULL,
  requester_id    uuid  NOT NULL,
  request_hash    bytea NOT NULL,
  result_ids      jsonb NOT NULL,
  at_seq          bigint NOT NULL,   -- head when recorded
  PRIMARY KEY (tenant_id, requester_id, idempotency_key)
);

CREATE TABLE hist.outbox (
  tenant_id  uuid        NOT NULL,
  seq        bigint      NOT NULL,
  commit_id  uuid        NOT NULL,
  events     bytea       NOT NULL,   -- canonical feed events, Protocol Buffers as in contracts
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (tenant_id, seq),
  FOREIGN KEY (tenant_id, seq) REFERENCES hist.commits (tenant_id, seq)
);
```

### 7.2 Knowledge

```sql
CREATE TABLE kb.entries (
  tenant_id   uuid   NOT NULL,
  entry_id   uuid   NOT NULL,
  created_seq bigint NOT NULL,
  PRIMARY KEY (tenant_id, entry_id)
);

CREATE TABLE kb.entry_versions (
  tenant_id    uuid    NOT NULL,
  entry_id    uuid    NOT NULL,
  from_seq     bigint  NOT NULL,
  to_seq       bigint,
  kind         text COLLATE "C" NOT NULL,
  kind_version int     NOT NULL,
  slug         text COLLATE "C" NOT NULL,
  properties   jsonb   NOT NULL DEFAULT '{}',
  body_blob    bytea   CHECK (octet_length(body_blob) = 32),   -- sha256
  block_map    jsonb   NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(block_map) = 'array'),
  changed_blocks text[],                                       -- NULL: the whole entry changed; else the blocks a put-block or remove-block changed
  access_label text COLLATE "C" NOT NULL DEFAULT 'default',
  redacted_seq bigint,                                         -- the redaction commit; body_blob is then NULL, properties and block_map empty
  state        text    NOT NULL DEFAULT 'live' CHECK (state IN ('live', 'deleted', 'redirected')),
  PRIMARY KEY (tenant_id, entry_id, from_seq),
  FOREIGN KEY (tenant_id, entry_id) REFERENCES kb.entries,
  CHECK (body_blob IS NOT NULL OR block_map = '[]'::jsonb),
  CHECK (to_seq IS NULL OR to_seq > from_seq)
);
CREATE UNIQUE INDEX entry_one_live  ON kb.entry_versions (tenant_id, entry_id) WHERE to_seq IS NULL;
CREATE INDEX entry_slug_history ON kb.entry_versions (tenant_id, slug, from_seq);   -- a slug at a session's base or a past commit

CREATE TABLE kb.aliases (
  tenant_id uuid   NOT NULL,
  name      text COLLATE "C" NOT NULL,
  from_seq  bigint NOT NULL,
  to_seq    bigint,
  entry_id uuid   NOT NULL,
  PRIMARY KEY (tenant_id, name, from_seq),
  CHECK (to_seq IS NULL OR to_seq > from_seq),
  FOREIGN KEY (tenant_id, entry_id) REFERENCES kb.entries
);

CREATE TABLE kb.live_names (          -- one row per live slug or alias, written in the commit transaction (I5)
  tenant_id uuid NOT NULL,
  name      text COLLATE "C" NOT NULL,
  entry_id  uuid NOT NULL,
  PRIMARY KEY (tenant_id, name),
  FOREIGN KEY (tenant_id, entry_id) REFERENCES kb.entries
);

CREATE TABLE kb.redirects (
  tenant_id   uuid   NOT NULL,
  from_entry uuid   NOT NULL,
  from_seq    bigint NOT NULL,
  to_seq      bigint,
  to_entry   uuid   NOT NULL,
  moved       jsonb  NOT NULL,   -- relation IDs moved and closed, alias names and slug moved; read by unmerge
  PRIMARY KEY (tenant_id, from_entry, from_seq),
  CHECK (to_seq IS NULL OR to_seq > from_seq),
  FOREIGN KEY (tenant_id, from_entry) REFERENCES kb.entries,
  FOREIGN KEY (tenant_id, to_entry)   REFERENCES kb.entries,
  CHECK (from_entry <> to_entry)
);
CREATE UNIQUE INDEX redirect_live ON kb.redirects (tenant_id, from_entry) WHERE to_seq IS NULL;

CREATE TABLE kb.relation_versions (
  tenant_id    uuid   NOT NULL,
  relation_id  uuid   NOT NULL,
  from_seq     bigint NOT NULL,
  to_seq       bigint,
  type         text COLLATE "C" NOT NULL,
  type_version int    NOT NULL,
  from_entry  uuid   NOT NULL,
  to_entry    uuid   NOT NULL,
  properties   jsonb  NOT NULL DEFAULT '{}',
  PRIMARY KEY (tenant_id, relation_id, from_seq),
  CHECK (to_seq IS NULL OR to_seq > from_seq),
  FOREIGN KEY (tenant_id, from_entry) REFERENCES kb.entries,
  FOREIGN KEY (tenant_id, to_entry)   REFERENCES kb.entries
);
CREATE UNIQUE INDEX relation_one_live ON kb.relation_versions (tenant_id, relation_id) WHERE to_seq IS NULL;
CREATE INDEX relation_out ON kb.relation_versions (tenant_id, from_entry, type) WHERE to_seq IS NULL;
CREATE INDEX relation_in  ON kb.relation_versions (tenant_id, to_entry, type)   WHERE to_seq IS NULL;
CREATE INDEX relation_out_history ON kb.relation_versions (tenant_id, from_entry, type, from_seq);   -- queries at a base or a past commit
CREATE INDEX relation_in_history  ON kb.relation_versions (tenant_id, to_entry, type, from_seq);
```

### 7.3 Sources and citations

```sql
CREATE TABLE src.sources (
  tenant_id    uuid NOT NULL,
  source_id    uuid NOT NULL,          -- the entry_id of the Source entry
  origin       text COLLATE "C" NOT NULL,
  erased_seq   bigint,                 -- erasure applies even to reads of earlier revisions
  capture_mode text NOT NULL CHECK (capture_mode IN ('snapshot', 'reference')),
  PRIMARY KEY (tenant_id, source_id),
  UNIQUE (tenant_id, origin),
  FOREIGN KEY (tenant_id, source_id) REFERENCES kb.entries
);

CREATE TABLE src.revisions (
  tenant_id   uuid        NOT NULL,
  source_id   uuid        NOT NULL,
  rev_no      int         NOT NULL CHECK (rev_no >= 1),
  blob        bytea       NOT NULL CHECK (octet_length(blob) = 32),   -- sha256; the bytes are in storage only for snapshot sources
  media_type  text        NOT NULL,
  size_bytes  bigint      NOT NULL,
  captured_at timestamptz NOT NULL,
  captured_by uuid        NOT NULL,
  seq         bigint      NOT NULL,
  PRIMARY KEY (tenant_id, source_id, rev_no),
  FOREIGN KEY (tenant_id, source_id) REFERENCES src.sources
);

CREATE TABLE src.representations (
  tenant_id         uuid   NOT NULL,
  representation_id uuid   NOT NULL,
  input_blob        bytea  NOT NULL,
  producer          text COLLATE "C" NOT NULL,              -- a label the inserting extractor gives itself
  producer_version  text COLLATE "C" NOT NULL,
  config_hash       bytea  NOT NULL,
  output_blob       bytea  NOT NULL,
  layout_blob       bytea,
  extracted         jsonb  NOT NULL DEFAULT '{}',
  seq               bigint NOT NULL,
  PRIMARY KEY (tenant_id, representation_id),
  UNIQUE (tenant_id, input_blob, producer, producer_version, config_hash)
);

CREATE TABLE src.anchors (
  tenant_id         uuid   NOT NULL,
  anchor_id         uuid   NOT NULL,
  source_id         uuid   NOT NULL,
  rev_no            int    NOT NULL,
  representation_id uuid,                        -- cleared when this anchor is redacted
  matcher_version   text COLLATE "C" NOT NULL,              -- version of common.anchoring that checked the quote
  selectors         jsonb,                        -- NULL once erasure redacted the anchor
  quote_hash        bytea,
  seq               bigint NOT NULL,
  redacted_seq      bigint,                       -- the erasure commit
  CHECK ((selectors IS NULL) = (redacted_seq IS NOT NULL)),
  CHECK ((quote_hash IS NULL) = (redacted_seq IS NOT NULL)),
  CHECK ((representation_id IS NULL) = (redacted_seq IS NOT NULL)),
  PRIMARY KEY (tenant_id, anchor_id),
  FOREIGN KEY (tenant_id, source_id, rev_no)     REFERENCES src.revisions,
  FOREIGN KEY (tenant_id, representation_id)     REFERENCES src.representations
);
CREATE INDEX anchors_by_source ON src.anchors (tenant_id, source_id, rev_no);

CREATE TABLE src.anchor_status (
  tenant_id         uuid   NOT NULL,
  anchor_id         uuid   NOT NULL,
  rev_no            int    NOT NULL,
  status            text   NOT NULL CHECK (status IN ('exact', 'fuzzy', 'orphaned')),
  candidates        jsonb  NOT NULL DEFAULT '[]', -- fuzzy only: up to five passages with selectors and scores, for the upper layer to choose from
  matcher_version   text COLLATE "C" NOT NULL,              -- version of common.anchoring that judged it
  representation_id uuid   NOT NULL,
  seq               bigint NOT NULL,
  PRIMARY KEY (tenant_id, anchor_id, rev_no, representation_id, matcher_version),
  FOREIGN KEY (tenant_id, anchor_id) REFERENCES src.anchors
);

CREATE TABLE src.derivation_edges (
  tenant_id uuid   NOT NULL,
  edge_id   uuid   NOT NULL,
  from_seq  bigint NOT NULL,
  to_seq    bigint,
  entry_id uuid   NOT NULL,
  block_id  text COLLATE "C" NOT NULL,
  block_hash bytea NOT NULL CHECK (octet_length(block_hash) = 32),   -- the block's text when cited or confirmed
  state     text   NOT NULL DEFAULT 'current' CHECK (state IN ('current', 'stale', 'dropped')),
  anchor_id uuid   NOT NULL,
  PRIMARY KEY (tenant_id, edge_id, from_seq),
  CHECK (to_seq IS NULL OR to_seq > from_seq),
  FOREIGN KEY (tenant_id, entry_id) REFERENCES kb.entries,
  FOREIGN KEY (tenant_id, anchor_id) REFERENCES src.anchors
);
CREATE INDEX derived_from_anchor ON src.derivation_edges (tenant_id, anchor_id) WHERE to_seq IS NULL;
CREATE INDEX derivation_of_block ON src.derivation_edges (tenant_id, entry_id, block_id) WHERE to_seq IS NULL;
CREATE INDEX derived_from_anchor_history ON src.derivation_edges (tenant_id, anchor_id, from_seq);
CREATE INDEX derivation_of_block_history ON src.derivation_edges (tenant_id, entry_id, block_id, from_seq);
CREATE INDEX derivation_stale ON src.derivation_edges (tenant_id, entry_id) WHERE to_seq IS NULL AND state <> 'current';   -- /entries/system:citation_state=stale/ and /entries/system:citation_state=dropped/

CREATE TABLE kb.embeddings (
  tenant_id   uuid   NOT NULL,
  space       text COLLATE "C" NOT NULL,              -- a registered embedding space: dimension and distance
  target_kind text   NOT NULL CHECK (target_kind IN ('entry', 'block', 'span')),
  target_id   uuid   NOT NULL,              -- the entry, or the representation for a span
  target_part text COLLATE "C" NOT NULL DEFAULT '',   -- the block ID, or the text position range of a span
  text_hash   bytea  NOT NULL CHECK (octet_length(text_hash) = 32),   -- the text the vector was computed from
  vector      bytea  NOT NULL,              -- float32 values, as many as the space's dimension; computed by the upper layer
  seq         bigint NOT NULL,
  PRIMARY KEY (tenant_id, space, target_kind, target_id, target_part, text_hash, seq)
);
```

### 7.4 How a commit writes these tables

Every commit runs as one transaction that first takes the tenant’s head lock. The lock orders all commits of a tenant, so `seq` is gap-free and assigned in commit order (I2). Section 7.7 gives each driver’s lock: SQLite and DuckDB have one writer for all tenants, and PostgreSQL locks only the tenant.

```sql
BEGIN;
SELECT head_seq FROM hist.heads WHERE tenant_id = $t FOR UPDATE;   -- c40
-- Check hist.commits and hist.write_noops under the lock before validating conflicts.
-- write conflict: a row carrying one of this commit's conflict keys was written after the base
-- by a commit outside the writer's snapshot (base plus its seen own commits); then check preconditions; any failure → ROLLBACK and 409,
-- (later: the refused updates are saved as a rejected submission in a separate transaction)
INSERT INTO hist.commits (tenant_id, seq, …) VALUES ($t, 41, …);
UPDATE kb.entry_versions SET to_seq = 41
  WHERE tenant_id = $t AND entry_id = $e AND to_seq IS NULL;                 -- close the old version
INSERT INTO kb.entry_versions (tenant_id, entry_id, from_seq, …) VALUES ($t, $e, 41, …);
INSERT INTO src.anchors (…) VALUES (…);   INSERT INTO src.derivation_edges (…) VALUES (…);
UPDATE ops.blobs SET state = 'referenced' WHERE tenant_id = $t AND sha256 = $body;
INSERT INTO hist.outbox (tenant_id, seq, commit_id, events) VALUES ($t, 41, $c, $events);
UPDATE hist.heads SET head_seq = 41 WHERE tenant_id = $t;
COMMIT;
```

The metadata store itself refuses a second live relation of one type between the same ends, as it refuses a second owner of a live name, so a handler that forgot to look cannot create one.

**Retry results.** Serialize key claims under the tenant head lock. Check both tables after acquiring the lock, using a fresh statement snapshot. A capture with no new revision or a commit containing only identical representation uploads inserts only a row in `hist.write_noops`. A mixed batch stores all results in the one commit. Store IDs and creation flags in request order, omitting text, selectors and request bodies. Reconstruct response details under current authorization. A restore preserves only the keys in the restored history.

Rules that the database cannot express alone are checked by the commit engine inside this transaction: redirect chains must stay acyclic, strong relations must not lose their target, `properties` must match the kind schema when its mode is enforce, an anchor’s representation must have been made from its revision’s blob, for a symmetric relation type the endpoint IDs are sorted before the conflict key and uniqueness are checked, both ends of a new relation are live, an access label is registered, and a vector has the dimension of its space. The engine validates the block map against the immutable body before taking the head lock. In the transaction it binds citations and block embeddings to the resulting entry version.

### 7.5 Object storage layout

```
t/{tenant_id}/b/{sha256[0:2]}/{sha256[2:4]}/{sha256}
```

One object per blob, named by its hash, whatever it holds (raw bytes, page body, representation output). When a deployment configures a KeyManager, which is optional (components and modules, section 6.1), each raw source blob is encrypted with a data key of its own (ops.raw\_blob\_keys), and every blob derived from it (representation outputs and layouts) is encrypted with the same key, so destroying that one key makes the raw bytes and everything extracted from them unreadable, in storage and in every backup. Data keys live in the key store, wrapped by the tenant’s key, never in the metadata database, so restoring a database backup cannot bring one back. The key store is a replicated key table that keeps no backups and no old versions (components and modules, section 6.1). Later, a blob under the inline size limit that uses the tenant’s key, in practice an entry body, may be kept in ops.blob\_inline instead of the bucket, with the same hash and the same blob record. Entry bodies and all other blobs use the tenant’s key. Nothing about meaning is stored in blob metadata, so any store with get, put, delete and list serves.

### 7.6 Access paths

The partial indexes on `to_seq IS NULL` serve reads at the head. A session reads at its base, which is usually behind the head, and history reads name a past commit; both use the `*_history` indexes, which cover closed rows too.

| Operation | Served by |
| --- | --- |
| Resolve a slug or an alias | `kb.live_names`, then `redirect_live` until no redirect remains |
| Read an entry at commit c | Primary key range: `from_seq ≤ c` and (`to_seq` empty or `> c`) |
| `/entries/outgoing:develops=solid-state-battery/` | `relation_in` on tenant, target and type returns the developers |
| `/entries/incoming:develops=quantumscape/` | `relation_out` on tenant, source and type returns the technologies |
| Resolve a slug at a session’s base or a past commit | `entry_slug_history`, then the visibility rule |
| A selection at a session’s base or a past commit | `relation_in_history`, `relation_out_history`, then the visibility rule |
| What did we write from this source? | `anchors_by_source` then `derived_from_anchor` |
| Where does block `b7` come from? | `derivation_of_block` then the anchor’s primary key |
| Serve subscribe for a tenant | `hist.outbox` primary key, from the consumer’s seq |
| Resume a named consumer | ops.feed\_cursors primary key |
| Garbage collection | `ops.blobs` by state, held until and retired at |

**Name comparisons.** Use UTF-8 byte order for identifier equality, ordering and paging across providers. Use `COLLATE "C"` on PostgreSQL UTF-8 text keys and `BINARY` on SQLite UTF-8 text keys. Keep these comparisons independent of the host locale. Live slugs and aliases share a conflict key and one row each in `kb.live_names`, so a duplicate across the two fails under the head lock.

**Embedding lookup.** Resolve the visible target and its text hash first. Read the matching key in descending `seq` order and take the first visible insertion. A replacement at c44 cannot remove the vector needed for a c43 read, export or projection replay. Apply current erasure, retirement and redaction first. Fold repeated writes of one key in one commit into the final vector.

**Entry namespace.** A [query](05%20TuskDB%20interface%20specification.md#entry-queries) starts with live entry versions at a snapshot. There are no stored folder rows, membership copies or per-directory aliases. Layout and short field names are file client options. Each additional parent uses a relation to the same entry ID. Adding or removing that edge alone writes no child entry version, blob or citation. A relation traversal returns each visible target once. Field discovery separately counts the distinct members that link to each target. Keep tenant-wide slug and alias uniqueness. A path, an ID and a rendered filename have different lifetimes.

Within each filter run, evaluate conditions against the same entry. For two different targets of one relation, check existence separately for each target or group by entry and require every distinct target. A single edge cannot match both IDs. At a follow step use the current ID set as input, join authorized relation versions, project the opposite endpoint and deduplicate before resuming filtering. Outgoing traversal uses `relation_out`, incoming uses `relation_in`. A fixed target filter looks up the reverse index. Use historical indexes for past versions and check both directions for symmetric types.

**Membership and counts.** Enforce current access, erasure and redaction before computing membership, fields, values, groups, follow targets or files. For each visible value count distinct current IDs that satisfy the additional predicate. A positive count below the full selection size narrows it. Compute before pagination. At the filter limit, return member files directly. Otherwise a grouped children page combines distinct visible grouping values and an anti-join for entries with no visible value, never testing for absence against hidden rows.

- Use the same visible relation version for the type and endpoint. Check both entries, reversing the lookup for `incoming`. For a symmetric type check either endpoint and count each matching entry once.
- Join `cited_source_id`, `citation_state` and `anchor_status` through one open derivation edge. Match the source’s latest visible revision. When it is the cited revision, use the anchor’s original exact match. Otherwise use only `src.anchor_status` rows visible for that revision and matcher. An unchecked revision contributes no status.
- Evaluate extracted fields on one visible representation of that latest revision. A different producer’s output cannot supply another field of the same match.

### 7.7 Implementation schema and drivers

The tables above are the reference model. The schema that runs is smaller, and this section says where they differ. Core checks that an entry named by a relation, alias or citation exists; the schema has no foreign keys. A version’s kind version is the one in the catalog version of its commit. Edges are keyed by entry, block and anchor.

Every driver runs the same [schema](../crates/tuskdb-store/src/sql/schema.sql) and statements, with `tenant_id` leading every key. A tenant’s last committed sequence determines its head. A commit holds one pooled connection in a write transaction from the head lock through publication, and that transaction records the commit, retry outcome, ordered changes, affected lookup rows including `live_names`, `live_citations`, from which an edit loads its entry’s citations without searching their earlier versions, and `touches`, which lists the commits of each entry’s history, blob references and outbox event. An unchanged request records just its outcome. Nothing is stored twice for good: the retry outcome of a commit is part of the commit’s own payload and `outcomes` only points to it, and `row_changes` names a new row version or catalog image that `versions` or `catalogs` holds. Stored JSON writes hashes and event bytes as base64. What the later jobs need, such as finding collectable blobs and old outbox rows by time, has no column or index yet and comes with each job. A blob deletion claim is a lease, so a claim left by a stopped process lapses and opening the database recovers nothing. Opening never rebuilds indexes by replaying commits.

The implementation schema represents each logical interval by its opening sequence. A later version of the same key closes it implicitly. A deletion writes a tombstone. For each row or name, take the greatest visible sequence at the base or in the session overlay, then interpret the tombstone. Reading an older live version after a visible deletion would resurrect data. The current kind and label, which `entry_access` holds for each entry, and the current grants, revocations and erasure status govern even a historical read.

Sources, revisions and representations are rows of the same version table, written once. A source is keyed by its origin, a revision by its source and number, and a representation by its four-part key, so the primary key refuses a duplicate and answers each lookup. The store checks what one row owes another: a revision needs its source and the next number, and a representation needs a source that is not erased and still holds its raw bytes. An erasure keeps the source and revision rows, releases their bytes, and deletes the representations made from bytes that no other source holds, together with their entries in the change set.

Anchors and comparisons are rows of the same table, also written once. An anchor needs the text of its own revision, a comparison the text of a later one, and a citation an anchor in the source it names. An erasure clears an anchor’s selectors, quote hash and representation and a comparison’s candidates, and keeps the rest. No row says that a comparison is waiting to be made: `ListAnchorInputs` finds the missing ones by joining anchors, later revisions and representations.

Control data has two shapes, and one list. The list of tenants, with their names and states, is a table of the operator's own tenant. Every read of a caller's access checks there that the tenant is active, so closing a tenant closes authentication, reads and commits together. The rest belongs to each tenant. Kind schemas, relation types, access labels and tenant settings form one catalog image per catalog version, because a write is checked against a version. Each principal’s grants form one row, replaced in place, because access is always the current one, even for a read at an old commit. Each credential is a row of its own, so an account can have any number of keys, and issuing or revoking one writes only that key. A read therefore loads two rows, its caller’s grants and the presented credential, and a grant never rewrites other principals. A writer reads its caller’s rows again under the head lock, so a change of access takes effect on the next commit without a new catalog version. Only a change to the definitions advances the version and stores a new image, and only that makes a writer in progress check its work against the catalog again.

SQL columns hold the keys used for ordering, visibility, graph traversal and filtering. Payloads preserve the typed values needed to return a row or reverse a commit. Redaction scrubs the version, which its change set refers to, and removes the indexed properties in the same transaction. Pruning the outbox leaves commit identities and historical versions available. The database manages its page cache and query workspace. Application memory includes the connection pool, active requests, selected catalog revisions and result pages. Full exports use continuation keys.

Drivers differ only in how they open connections, take the head lock and begin a read.

|  | SQLite (default) | DuckDB | PostgreSQL |
| --- | --- | --- | --- |
| Database | One file in WAL mode | One file, opened by one process | One database with C collation and UTF-8 encoding, so text sorts in byte order as the keys require |
| Head lock | `BEGIN IMMEDIATE`: one writer for all tenants | The pool lets one writer through: one writer for all tenants | A transaction-scoped advisory lock on the tenant: tenants commit in parallel |
| A writer waiting longer than `metadata.writer_wait` | `Unavailable` | `Unavailable` | `Unavailable` |
| Erased text in the file | Overwritten at once (`secure_delete`); copies in the write-ahead log go when the log is reused or the last connection closes | Left to the engine | Left until `VACUUM` |
| Snapshot reads | A read transaction; in WAL mode readers never block the writer | A read transaction | `REPEATABLE READ READ ONLY` |
| Processes sharing the database | Several | One | Several |

**What a commit takes.** On SQLite, a commit that changes one property of an entry without blocks took 3.3 kB with its indexes, and one that creates an entry with a 2 kB body took 4.4 kB besides the body, each averaged over 500 commits. About 0.4 kB of that is the outbox row, which pruning removes. An edit stores the whole new version, so the properties and the block map of an entry add to each of its edits.

**What grows with the data.** A filter on a relation target or a cited source starts from the reverse index and costs what the target has, not what the tenant has. A filter on a property, a kind or a label walks the tenant's names in slug order until the page is full. A common value fills a page at once, but a rare one visits every name: about 0.1 s for 16,000 entries on SQLite in a debug build. An index on property values would hold a row for every version of every entry, so it waits for a measurement that calls for it.

A traversal starts from the entries that the steps before it select and follows their links, so it costs what those entries and their links are, whatever the size of the tenant: `partner/develops/` from 200 partners took about 4 ms on SQLite at 20,000 and at 300,000 entries, on an optimized build. The first run decides the rest. If it has no filter on a relation target or a cited source, it walks every name before the first hop, on each page. `develops/` alone took 0.2 s at 20,000 entries and 4 s at 300,000, so give it a starting point.

DuckDB does not use an index of several columns for a lookup, and every key here starts with the tenant. One key lookup took 1 ms at 1,000 versions and 4 ms at 400,000 on an optimized build, against 0.02 ms on SQLite. It suits reading and analysis. A commit of a thousand updates makes thousands of lookups, so bulk writing belongs on SQLite or PostgreSQL.

## 8. State dynamics view

Five entities have states. Every transition of knowledge is caused by a commit, so each one is recorded in history; the end of a session is not recorded, and blob collection is maintenance, recorded in its own rows; nothing moves backward except through a revert, which is a new commit.

![Stateful entities move forward; reverts are new commits, not rollbacks](images/04-state-dynamics.png)

*state dynamics · sessions, blobs, anchor statuses, derivation edges and entries*

| Entity | Transition | Caused by | Recorded in |
| --- | --- | --- | --- |
| Session | open → closed | The client closes it; it may commit any number of times before | The session row is deleted; `hist.commits.session_id` stays for each commit |
| Session | open → expired | Its expiry time passes; no call extends it | Nothing; the row is deleted when the tenant opens another session, and its pending blobs become collectable |
| Session | open, base refreshed | The client refreshes it, usually after a commit was rolled back for a write conflict | Session row (base seq) |
| Blob | pending → referenced | The first commit that references it | `ops.blobs.state` |
| Blob | referenced → retired → deleting → removed | Retired by erasure or redaction; collection deletes it. A deletion claim is a lease: once it lapses, any collector may claim the blob again and finish | `ops.blobs`, then the record is dropped |
| Blob | retired → pending | The same bytes are uploaded again before their deletion starts. Once deletion has started, the upload is refused and the client tries again | `ops.blobs.state` |
| Blob | pending → deleting → removed | Every holder expired without a commit naming it | `ops.blobs`, then the record is dropped |
| Anchor status | exact, fuzzy or orphaned for a given representation and matcher version | Re-anchoring when a later revision gets a representation | A new `src.anchor_status` row for that comparison. The derivation edge and entry version remain unchanged. |
| Derivation edge | current or dropped → stale | The map contains the ID with a different normalized text hash from the cited hash | New edge version |
| Derivation edge | stale or dropped → current | A writer cites again, or the map restores the ID with the original cited hash | New edge version and `citation.current` |
| Derivation edge | current or stale → dropped | A put omits the ID from the map or a later remove-block deletes it | New edge version |
| Entry | live → deleted | A commit sets state `deleted` | New entry version and closure of live aliases. Record the released names for conflict checks and revert |
| Entry | live → redirected | A merge commit | New redirect row; a new version in state redirected; its relations, aliases and slug move to the surviving entry |
| Entry | deleted or redirected → live | Revert of that commit; for redirected, also unmerge, which moves back only the recorded rows still as the merge left them | New entry version in state live; redirect closed; the moved relations, aliases and slug move back |

## 9. Data lifecycle

Knowledge and history are kept for as long as the tenant exists, so any past state stays readable; only four things are ever removed: garbage blobs, expired operational rows, data reached by an erasure order, and history before a cut the operator sets (section 9.3). Retention periods below are settings, not fixed values: outbox retention is deployment configuration; conflicts.retention (later, for rejected submissions) is a tenant setting.

| Data | Created by | Kept | Removed by | Erasure of a source |
| --- | --- | --- | --- | --- |
| Entry versions, aliases, redirects, relation versions | Commits | For the life of the tenant, except versions closed before a history cut | History truncation only; deletion is a new version `in state deleted` | Not removed; the erasure’s source.erased event names every entry and block that cited the source. A redaction order then redacts the versions it names: body blob retired, properties and block map emptied |
| Sources, revisions | `capture` | For the life of the tenant | Erasure only | Raw blobs retired at once, then deleted (with per-blob keys on: their keys destroyed), except for bytes another live source also holds; rows kept, and the erased bytes can no longer be read |
| Representations, extracted properties | External extractors through `put-representation` | While any unerased source revision holds the input blob | Erasure only | On last use, delete the row and its span vectors. Retire unshared outputs |
| Embeddings | Upper-layer embedders, through put-embeddings | For the life of their target | Space retirement, erasure or redaction | Delete representation vectors on last use. Remove entry vectors when no unredacted version still uses their target and hash |
| Anchors, anchor statuses, derivation edges | `cite`; re-anchoring | For the life of the tenant | Erasure only | Redacted: selectors, quote hash, representation reference and comparison candidates removed; IDs, revision, statuses and derivation edges kept as records. No read returns them, because an erased source is `not_found`; `source.erased` lists the entries and blocks that cited it |
| Commits, heads and unchanged write results | Commit engine | Commit identities for the life of the tenant; change sets and retry outcomes until a history cut passes them | History truncation, for change sets and retry outcomes | Kept; a commit’s message never holds source text |
| Outbox events | Commit engine | For a retention period; never held back for a consumer | Outbox pruning | Events never carry source text, so nothing to remove |
| Sessions | Commit engine | Until closed or expired | Closing deletes the row. Opening a session also deletes up to ten expired ones of the tenant, so they cannot pile up and need no job | Not affected; sessions hold no source text |
| Blob records and blobs | `put_blob`, `capture` | Pending: until every holder (a session; later also a rejected submission) has expired. Referenced: until retired | Garbage collection | See sources and representations |
| Feed cursors | Feed publisher | Until their consumer removes them or leaves them unused for a retention period | Expiry | Not affected |
| Rejected submissions (later) | Commit engine | Until expiry, set by the tenant setting conflicts.retention (default 30 days); never part of history | Expiry job | Deleted if they cite the source or name its blobs |
| Control data | Control plane | Schema versions for the life of the tenant; principals and credentials after revocation, because commits name them | Grants and settings are replaced in place; credentials are revoked, never deleted | Not affected |

**Outbox retention never waits for a consumer.** A PostgreSQL replication slot holds back the log for a subscriber that has stopped reading, until the disk fills. The outbox does not: a named consumer whose cursor is older than the oldest kept event is told so and resynchronizes, by reading a snapshot at some commit c and then subscribing from c. Events older than the outbox can be regenerated from `hist.commits` and the versioned rows, which record what each commit changed.

### 9.1 Garbage collection

An upload ID names a blob in requests. It is recorded with the hold, stays the same while the blob record exists and goes with it.

A pending blob may be deleted once its held-until time has passed. Every `put_blob`, and later every rejected submission, that names the blob extends that time to its own expiry, so a blob that two sessions uploaded survives until both are done. A referenced blob is never found unreachable by a scan, because history keeps every committed row: it is deleted only after it was retired, by erasure or redaction. Collection moves a blob to `deleting` with a conditional update from `pending` or `retired`, so it never races a commit that marks the same record `referenced`; it then deletes the bytes from storage and finally the record, so a crash in between never leaves a referenced blob missing (I1).

### 9.2 Erasure

The commit by `process:erasure` records the order and performs these steps atomically.

1. Set `src.sources.erased_seq`. Deny capture at this reserved origin and all reads of raw bytes, extracted fields, representations and vectors through that source, even at earlier commits. A shared blob hash cannot bypass this check.
2. Set `redacted_seq` on the source’s anchors and clear `selectors`, `quote_hash` and `representation_id` together. This releases the foreign keys before deleting representation rows. Clear candidate passages. Retain anchor IDs, cited revisions, derivation edges and comparison statuses. The representation ID on a historical comparison is an opaque audit value with no content lookup after erasure.
3. For each affected input blob, keep its representation rows and span vectors while any revision of another unerased source holds that input. Otherwise delete them. Retire raw and output blobs only after checking all remaining holders.
4. Emit `source.erased` with the citing entries and blocks. Readers enforce erasure immediately, including while projections are catching up. Projections remove the erased source while retaining data still reachable through another authorized source.

Collection then deletes the retired bytes. If the operator later restores a database from before an erasure, the erased source is back until the order is given again. Which orders to repeat is the operator's to know.

**With per-blob keys (optional).** Where a deployment has configured a KeyManager, the erasure commit writes a key-destruction row for each raw blob that no other live source holds, instead of retiring it. After the commit, `commit.maintenance` destroys those keys in the key store, which makes the raw bytes and every blob derived from them unreadable at once, wherever a copy is.

**Redacting derived text.** Erasing a source does not touch the pages written from it, and their old versions stay readable at past commits. A redaction is a commit by `process:erasure` that names entry versions. It may name any version, the live one included; a redacted live entry reads as redacted until a writer commits a new body. For each it retires the body blob only after checking remaining holders across entry versions, raw inputs and representation outputs, empties `properties` and `block_map`, and sets `redacted_seq`. Identity, slug, relations and derivation edges with their block IDs stay, so history and provenance keep their shape; a read of a redacted version says so and returns no text, and projections drop the version when they apply the entry.redacted event. Which versions to redact is decided outside TuskDB, because what counts as derived from a source is a judgment: `source.erased` names every entry and block that cited the source, a writer commits new text for the live pages, and the redaction order then names the earlier versions that must go, including any that used the source without citing it, which TuskDB cannot find. The whole version is redacted, not one block, because a body is one blob and TuskDB never writes body text itself. A retired body blob is deleted like any other. Redaction removes vectors for the redacted target and hash only after the last unredacted use. It clears the map without emitting dropped citations. No new citation can target a redacted body.

### 9.3 History truncation

The operator calls `truncate_history(before)`; TuskDB never schedules it. A commit by `process:truncation` under the head lock sets `hist.heads.truncated_before` and emits `history.truncated`. The cut only moves forward and never passes the head. From that commit on, any read, snapshot, session base, commit base or revert at a commit before the cut returns `history_truncated`. So does a redaction of a version that the cut removed. One that it kept can still be redacted.

`commit.maintenance` then removes, walking the commits before the cut in `seq` order, in transactions of at most `commit.max_updates` rows that do not take the head lock:

- versioned rows closed by those commits (`to_seq < before`): entry, alias, relation and derivation edge versions, closed redirects, and embedding rows that only removed versions used;
- their change sets and outbox rows, the commits’ idempotency key, request hash and result IDs, and `hist.write_noops` rows with `at_seq < before`.

It keeps every row visible at the cut or later, so every retained commit can still be reverted; each commit row’s `seq`, commit ID, principal, credential, session, message and time; all sources, revisions, representations, anchors and anchor statuses; and, while a redirect is live, the merged entry’s last version and the relation versions its merge closed, so unmerge still works. Body blobs that no retained row names are retired and collected as in section 9.1.

## 10. Schema evolution

The initial schema includes block maps, revision-pinned anchors, tenant-scoped names, principal-scoped feed cursors and retry records for both committed and unchanged writes. Every driver uses the same identity and visibility rules. The [entry namespace](05%20TuskDB%20interface%20specification.md#entry-namespace) derives membership from those records at a snapshot. It requires no stored paths or separate migration.

After deployment, schema changes preserve historical reads subject to current access, erasure and redaction. The following rules apply to three kinds of change.

| What changes | Versioned by | Example | Rule |
| --- | --- | --- | --- |
| Database schema (tables, columns, indexes) | Migration number, applied in order | Adding `valid_from` to relation versions | Expand, then migrate, then contract (below) |
| Kind schemas and relation types (tenant data) | `kind_version`, `type_version` in the control plane | Entity schema v3 adds a required `country` | Each version row stays; each entry version records the kind version it was written under |
| Contracts read by other components (feed events, SQL schemas, extracted-property names) | Semantic version per contract | Adding a field to `anchor.status_changed` events | Additive changes only within a major version; a new major version runs beside the old one until every reader has moved |

### 10.1 Expand, migrate, contract

1. **Expand.** Add the new column, table or index; keep the old one. Every component still runs.
2. **Migrate.** Deploy components that write both forms and read the new one; back-fill old rows in batches.
3. **Contract.** Once no deployed component reads the old form, drop it in a later migration.

Each step is its own release, so a failed step is rolled back without touching data.

### 10.2 Kind schema changes

A kind schema change never rewrites stored entries. Entries written under v2 keep `kind_version = 2` and are read as v2. When a writer next commits such an entry, the commit engine validates it against the current version, in the mode that version sets (off, warn or enforce). A tenant that wants every entry upgraded runs that as ordinary commits, which then appear in history like any other change.

## 11. Traceability matrix

Every requirement from the design overview and every invariant from the system architecture maps to the data that carries it, the constraint or rule that enforces it, and the component responsible. Every table that carries a requirement or an invariant has a row here.

### 11.1 Requirements

| Requirement | Data that carries it | Enforced by | Owner |
| --- | --- | --- | --- |
| R1 Traceable claims | `kb.entry_versions.block_map`, `src.anchors`, `src.derivation_edges`, `src.representations` | Block lookup and quote check; `anchors` foreign keys to a revision and a representation | Commit engine |
| R2 Safe concurrent writing | `hist.heads`, `hist.commits`, versioned rows | The tenant’s head lock; write-conflict check against the session’s base; preconditions; unique idempotency key | Commit engine |
| R3 Stable identity | `kb.entries`, `kb.aliases`, `kb.redirects` | Immutable entry IDs; `kb.live_names`; `redirect_live`; acyclic-redirect rule | Commit engine |
| R4 Versioned sources and impact | `src.revisions`, `src.anchor_status`, `hist.outbox` | Append-only revisions; anchor status per revision; `upstream_changed` events | Commit engine; re-anchoring worker |
| R5 History, audit and erasure | `from_seq` and `to_seq` on all knowledge rows; `hist.commits`; `ops.blobs` (retired state); `redacted_seq` on anchors and entry versions; `ops.raw_blob_keys` where per-blob keys are on | No updates in place; commit records name principal and credential; erasure and redaction commits by `process:erasure` | Commit engine; commit.maintenance |

### 11.2 Invariants

| Invariant | Data | Enforced by | Checked by |
| --- | --- | --- | --- |
| I1 Referenced blobs exist | `ops.blobs`; every blob column, except revision blobs of reference-only sources, whose bytes are not stored | Blob put before commit; held-until times for pending blobs; retirement for referenced ones; collection order `deleting` → delete → drop record | I1 checker; fault matrix in simulation |
| I2 Change feed complete and ordered | `hist.outbox`, `hist.commits` | Outbox row in the commit transaction; `seq` assigned under the head lock | I2 checker; deterministic simulation |
| I3 The head moves only through valid commits | `hist.heads` | Write-conflict check on conflict keys and preconditions under the head lock | Elle on recorded histories; the write-conflict query |
| I4 Citations true when made | `kb.entry_versions`, `src.derivation_edges`, `src.anchors` | Validate the map against the body, compare block hashes and verify the source quote | W2, W3, W4, W6, W8 and block map properties |
| I5 Names unambiguous | `kb.entry_versions`, `kb.aliases`, `kb.live_names`, `kb.redirects` | `kb.live_names`, `redirect_live`; cycle checks in the commit | Property-based tests; I5 checker |
| I6 No dangling strong relations | `kb.relation_versions`, relation types | Commit engine refuses deleting a target that a live strong relation from a live entry points to; a merge moves relation ends to the surviving entry | Property-based tests |
| I7 Revisions append-only | `src.revisions` | No update or delete path except erasure; `rev_no` increments | I7 checker |
| I8 Projections equal a replay | `hist.outbox`, versioned rows | Projections built only from a snapshot at a commit, the feed events after it, and blobs | Projection equivalence tests |
| I9 No unauthorized disclosure | All tenant-scoped tables | `tenant_id` in every key; permission filters in every read | History checking; access tests |

## 12. Design rationale

| Decision | Chosen | Rejected | Why |
| --- | --- | --- | --- |
| How history is stored | Versioned rows with `from_seq` and `to_seq` | Snapshots per commit; an event log replayed on read; database-native temporal tables | Reads at any commit use ordinary indexes; storage grows with changes, not with commits; works on any relational database |
| Branching | One history per tenant, no branches; review before changes land is an upper-layer workflow on commits with checks | Branches with their own versioned rows; proposal refs holding changesets | Branch-aware reads need commit ancestry in every query; merges still serialize on the one history, so branches add no write throughput; staging, showing and committing reviewed changes needs nothing beyond commits, preconditions and queries |
| Commit order | The tenant’s head lock; `seq` = head + 1 | Database sequences; timestamps | Sequences leave gaps on rollback and can be read out of commit order; timestamps collide. The lock also sets the tenant’s write ceiling, roughly one commit per lock hold (about 50 to 200 per second), and on SQLite, whose single write lock serves every tenant, the database’s; group commit raises it if a tenant ever nears it |
| Entry identity | Immutable UUID in `kb.entries`, separate from versions | Slug as the key | Slugs change on rename and merge; history and redirects need an identity that never changes |
| Deletion | A new version `in state deleted` | Removing rows | Past states stay readable and redirects stay valid; only erasure and an operator’s history truncation remove data |
| Large content | Blobs referenced by SHA-256 | Text columns in the database | Bodies and files can be large; blobs deduplicate and never change |
| Representation key | (input blob, producer, version, config hash), all given by the extractor | (source revision, producer) | The same bytes extracted the same way give the same output wherever they came from; the config hash captures model and prompt changes |
| Who extracts | The upper layer inserts representations; TuskDB opens no raw file | Processors, a job queue and a processor registry inside TuskDB | Choosing and running extractors is management of content, not storage of it. Without them TuskDB holds no untrusted parser and no job machinery |
| Embeddings | Computed by the upper layer, committed, and indexed by TuskDB for similarity | Computed inside TuskDB by the vector projection | Choosing and running an embedding model is management of content; storing vectors and computing distances is storage and query, which is TuskDB’s |
| Anchor status | One row per anchor, later revision, representation and matcher version | A single mutable status on the anchor | The history shows where the matcher found the quoted passage. Applications judge whether the passage supports a claim and can record that judgment in entry properties. |
| Constraints the database cannot express | Checked by the commit engine inside the transaction | Database triggers | Triggers hide logic from the component that owns it and are hard to test; the commit engine is the single writer anyway |
| Erasure of shared bytes | A blob is retired only when no live source holds its bytes. Where per-blob keys are on: one key per raw blob, destroyed on the same condition | One key per source | Identical bytes from two sources share one blob; with a key per source, erasing one source would destroy the other’s copy or leave its own readable |
| Outbox retention | A fixed retention period; a lagging consumer resynchronizes from a snapshot | Keeping events until every named consumer has read them | An abandoned consumer would hold back pruning forever, as an inactive PostgreSQL replication slot holds back the log |
| Default concurrency | Snapshot isolation in the commit engine over conflict keys (entries, relations, relation ends, names, blocks): a commit rolls back if a commit outside the snapshot the writer read wrote one of its keys after the base; only the own commits in that snapshot are excluded | Storing every read of a session; versions carried by the client | A database detects write conflicts itself and rolls the transaction back; clients carry nothing, and nothing is written per read. Serializable behavior stays opt-in, through checks on entries only read |
| Merge | A redirect for the merged entry’s ID; its relations, aliases and slug move to the surviving entry in the same commit | A redirect alone, with relations still naming the merged entry | Relations left on the merged entry would be missing from queries of the surviving one and would point strong relations at an entry no longer live; moving them is a versioned change, so a revert restores them exactly |
| Blob deletion | Holders with expiry for pending blobs; explicit retirement for referenced ones | Scanning for blobs that no committed row references; one owning session per blob | History keeps every committed row, so a scan finds almost nothing; one owner per blob lets a second uploader lose its blob |
| Keys of derived blobs | Where per-blob keys are on: representation outputs share their raw blob’s data key | The tenant’s key | Destroying one key must also make the extracted text unreadable |
| Block addresses | Each version stores an optional map of IDs to UTF-8 byte ranges | Parse paragraph markers in the commit engine | Clients can identify text independently of their editor. The file codec translates Markdown markers. A map also lets two versions assign different addresses to identical bytes. |
| Citation and block text | Compare the cited hash with the normalized text at the mapped ID | Bind citations to offsets or IDs alone | Moving a block preserves its citation. Changing the text or removing the ID remains visible to the writer. |
| Block-level writes (later) | put-block and remove-block with the block’s conflict key; the entry version lists the blocks it changed | Whole-body puts only | Many sources update the same hub page; with whole-body conflicts each collision costs the writer a re-read and a re-merge of the page |
| Access control granularity | One access label per entry version, from a small registered set; grants on tenants, and on kinds with a label | Grants on kinds only; separate grants on kinds and labels; grants on single entries | Kinds cannot say that one Entity is confidential or let the upper layer label a page like its source; separate grants open every combination of what they name; per-entry grants make every permission class unique, so nothing can be cached by class |
| Erasure of derived text | Redaction of the entry versions an order names, the live one included if named | An erasure that redacts every citing version by itself; leaving history untouched | What derives from a source is a judgment and TuskDB never writes bodies, so it supplies the list of citing entries and the mechanism. Without the mechanism a writer could fix the live page but never its history |
| Encryption for erasure | Optional per-blob keys; by default blobs are retired at once and then deleted | Per-blob keys in every deployment | Deletion is enough for the bytes TuskDB holds. Keys add a store that must be durable yet keep no copies |
| Reads behind the head | Full indexes on (key, `from_seq`) beside the partial live indexes | Partial live indexes only | A session reads at its base, so its lookups by slug and by relation would otherwise scan |
| Small bodies (later) | Kept inline in the metadata database when under the size limit and under the tenant’s key | Every blob in object storage | One storage request per page read dominates read latency; raw files and representations stay out of the database |
| Metadata database | One implementation with one conformance suite on SQLite (default), DuckDB and PostgreSQL drivers; one database holds every tenant | One fixed database; a separate provider per database; a database per tenant; an interface without a suite | The default needs no database server, and SQLite’s single writer, which serializes all tenants’ commits, covers the expected commit rate. PostgreSQL takes an advisory lock per tenant, so tenants commit in parallel. One implementation keeps one code path; the suite is what makes a driver safe, whoever wrote it |

## 13. Change control

This document is the baseline for the data design: a change to any table, constraint or lifecycle rule is made here first, reviewed, and only then implemented.

1. **Propose.** Open a change request that states the change, the requirement or invariant it serves (section 11), its migration plan (section 10.1), and its effect on companion documents.
2. **Review.** At least one owner of the affected component and one reviewer from another component review it. Changes to sections 7.4, 9 or 11 also need the owner of the correctness tests.
3. **Approve.** Record approval in the change request and update the current document in place. Use the version step below. Git preserves earlier revisions.
4. **Implement.** Migrations reference the version they implement; the reference DDL in section 7 is updated in the same change.
5. **Verify.** The tests listed in section 11.2 for the affected invariants run before the change is released.

| Change | Version step | Example |
| --- | --- | --- |
| Wording, examples, clarifications | Patch (0.1.1) | A clearer definition of `to_seq` |
| New table, column, index or entity | Minor (0.2) | Adding a `valid_from` column to relation versions |
| Changed meaning, removed field, new constraint on existing data | Major (1.0) | Making `block_map` non-empty on every entry version |

## 14. Open issues

| Issue | Options | Affects |
| --- | --- | --- |
| Valid time on relations | Add `valid_from` and `valid_to` columns; or keep valid time as ordinary relation properties | `kb.relation_versions`, entry queries, history queries |
| Partitioning large tenants | Partition versioned tables by tenant; or by tenant and `from_seq` range | Physical model |
| Content hashes after erasure | Keep the hash of an erased blob in `src.revisions`, as now; or replace it with a random value at erasure, if a hash of guessable content counts as personal data | `src.revisions`, I7, deduplication |
