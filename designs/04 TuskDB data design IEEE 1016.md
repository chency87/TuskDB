# TuskDB: data design (IEEE 1016)

Dec 21, 2026 · @Boss · Version 4.1, draft

**Scope.** This document describes the full data design. Version 1 creates the tables its features use (design overview, Version 1 and later); ops.raw\_blob\_keys, the rejected-submission table, `changed_blocks`, ops.blob\_inline, the `reference` capture mode and `hist.outbox.xact_id` arrive with the features that need them.

## 1. Document control

This software design description follows IEEE 1016-2009. Proposed revision 4.1 updates the 4.0 draft under section 13. The document revision is independent of the first product release and its planned API, `tuskdb.v1`.

| Field | Value |
| --- | --- |
| Document | TuskDB: data design |
| Standard | IEEE 1016-2009, Software Design Descriptions |
| Version | 4.1, draft |
| Status | Draft |
| Companion documents | [Design overview](01%20TuskDB%20design%20overview.md) (requirements R1–R5, concepts); [System architecture](02%20TuskDB%20system%20architecture.md) (components, invariants I1–I9); [Components and modules](03%20TuskDB%20components%20and%20modules.md) (modules, contracts, extension points) |

### Change history

| Version | Date | Change | Approved by |
| --- | --- | --- | --- |
| 0.1 | 2026-12-19 | First draft: conceptual, logical and physical models; lifecycles; traceability | Not yet approved |
| 0.2 | 2026-12-20 | Alignment review: Entry replaces object; processor registrations; tenant settings in two levels; named feed cursors with the pull-based feed; quotas; one key per raw blob; sessions that commit several times; outbox retention independent of consumers; matcher version on anchor statuses; sessions as snapshot transactions whose write conflicts the commit engine detects, replacing stored session reads; one history per tenant, with proposal refs removed; erasure reported as an event; commits record their base and catalog version; feed cursors keep the commit ID of their seq; rejected submissions kept outside history until they expire | Not yet approved |
| 0.3 | 2026-12-20 | Architecture review: write conflicts checked per conflict key; merged entries are redirected and their relations, aliases and slug move to the surviving entry; block IDs come from ^id markers; blobs record their holders and are retired explicitly, then deleted after the backup retention delay; derived blobs share their raw blob’s data key; erasure redacts anchors instead of deleting them; the outbox records transaction IDs for the relay; commits record a request hash; anchor statuses are kept per representation and matcher version; grants on tenants and kinds only; reference-only revisions keep their representations, not their bytes | Not yet approved |
| 0.4 | 2026-12-21 | Design review: derivation edges record a block hash and a state (current, stale, dropped); put-block and remove-block with block-level conflict keys; access labels on entry versions and grants on labels; redaction of entry versions; indexes for reads at a base or a past commit; inline blobs; the key table; merges close relations that would repeat or join an entry to itself; SQLite as the default provider, with its mapping in section 7.7; no processors, jobs or processor registry, because representations are inserted by the upper layer; no quotas; embedding spaces and embeddings inserted by the upper layer; candidate passages on fuzzy anchor statuses; per-blob keys optional and off by default; inline bodies deferred; redaction may name the live version | Not yet approved |
| 1.0 | 2026-12-21 | Final version: the eight design documents aligned with one another; figures redrawn from the final text | Document owner |
| 2.0 | 2026-12-21 | Replace marker-derived IDs with a block map on each entry version. Update the commit, read and file contracts, figures and tests for R1 and I4. | Pending review |
| 3.0 | 2026-12-21 | Define structured views, field and value navigation, and the snapshot and visibility rules for grouping. Existing tables supply all filters. | Pending review |
| 4.0 | 2026-12-21 | Separate application names from system fields, qualify representation lookups by revision, and preserve provenance on erasure. | Pending review |
| 4.1 | 2026-12-21 | Preserve retry results across concurrent calls and unchanged captures. | Pending review |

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

The commit engine is the only writer of knowledge, source, history and control data; the control plane validates each control change and has the commit engine write it through CommitCatalog. Each operations table has one owner (section 6.6). All other components only read. Every change to knowledge is made at one commit: versioned rows record the commit at which they became and stopped being current, append-only rows record the commit that wrote them, and so any past state can be read.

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
| Operators | What can be deleted, when, and how a backup is restored | Section 9 |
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
2. **One history per tenant.** Every commit lands on the tenant’s single history, whose latest commit the head row records; there are no branches. Workstreams share that history, as a semantic file system keeps one store: sessions isolate work in progress, and views give each workstream its own slice. Review before changes land is an upper-layer workflow on commits with checks (rationale in section 12).
3. **Versioned rows, never updates in place.** A change to a knowledge entity closes the current row (`to_seq` set to the commit) and inserts a new one (`from_seq` = the commit). A read at commit c sees rows with `from_seq ≤ c` and (`to_seq` empty or `> c`).
4. **Sessions read a snapshot plus their own writes.** A session reads rows that were written at or before its base, or by its own commits, and not closed by either. The base moves only when the client refreshes the session, as a database transaction keeps one snapshot.
5. **Immutable identity.** Entry, relation, anchor and source IDs are assigned once and never reused.
6. **Blobs by hash.** Any large content is a blob reference (`sha256`), never stored in the database.
7. **Write conflicts by conflict key.** A commit conflicts when a row carrying one of its conflict keys was written after the session’s base by a commit of another session. The keys are an entry (its versions), a relation (its versions), a relation type with its two ends (for add-relation), a name (a slug or an alias), and one block of an entry (its text and its derivation edges). A citation update checks its block key against any replacement of the body or map by another session since the base, including a map-only edit. A relation, alias or citation is not a change to the entries it names, so adds with distinct relation keys can share an endpoint without conflicting. A put-block or remove-block (later) carries the key of its block, not of the entry, and its entry version lists the blocks it changed; it conflicts with another session’s change to the same block or to the entry as a whole, never with a change to a different block. Every other update that writes an entry version carries the entry’s key and conflicts with any later version of that entry.
8. **A block belongs to an entry version.** A writer gives each addressable range a stable ID within the entry. The pair `(entry_id, block_id)` identifies the block across edits. The version’s `block_map` locates it in that version’s body. Two versions can share a blob and have different maps.

**Block map.** Each element has `id`, `start`, `end` and a server-computed `text_hash`. A writer supplies only the first three. The empty array is valid and is the only map allowed without a body.

- IDs are nonempty, case-sensitive strings, unique in the map. Writers keep the ID when moving a block and choose a new ID for unrelated text.
- Ranges are ordered by start and do not overlap. They can touch or leave gaps. Integer offsets count bytes in the original UTF-8 body, starting at zero. Both ends must fall on character boundaries and satisfy `0 ≤ start < end ≤ body length`. The end is exclusive.
- The commit engine slices the original bytes first, then hashes the normalized text of each slice using SHA-256 and the fixed block normalization in document 03, section 3. The hash is stored as lowercase hexadecimal in the map. Offsets and IDs do not enter the hash.
- A full `put` replaces the map, even for an unchanged blob. Omission means an empty map. Metadata edits preserve it. Revert and historical reads use the map and body of the same version. A map change alone is an entry update and follows the same conflict and citation rules as a body change.

### 6.2 Control entities (validated by the control plane, written through CommitCatalog)

| Entity | Key | Main attributes | Constraints |
| --- | --- | --- | --- |
| Tenant | `tenant_id` | name, storage prefix, state (active, suspended), encryption key ID where per-blob keys are on | Name unique |
| Principal | `principal_id` | kind (account, system), display name, disabled at. People and agents are both accounts; TuskDB does not tell them apart | System principals are named `process:*` |
| Credential | `credential_id` | principal, scope (allowed operations and kinds), expires at, revoked at | Scope never exceeds the principal’s grants. A revoked credential is kept, because commits name it |
| Grant | `grant_id` | principal, permission, target (the tenant, one kind or one access label; tuskdb.v1 has no per-entry grants) | Evaluated by the policy library: an entry is readable with a grant on its kind and on its label; a read at any commit uses the entry’s current label, so relabelling applies to the entry’s whole history |
| Access label | name | description, retired at | Every entry version names a registered label; a label in use is never deleted. `default` exists in every tenant |
| Kind schema | `kind`, `version` | JSON schema of properties, interfaces implemented, mode (off, warn, enforce) | Versions are append-only |
| Relation type | `type`, `version` | forward name, optional inverse display name, allowed source and target kinds, strength (strong, weak), symmetric, retired at | Versions are append-only |
| Tenant setting | name | value, changed by, changed at | The name is declared by control.settings and the value fits its declared type. Deployment configuration is read by each deployment unit at start and is not stored here |

### 6.3 Knowledge entities (versioned; written by the commit engine)

| Entity | Key | Main attributes | Constraints |
| --- | --- | --- | --- |
| Entry | `entry_id` | created at commit | Identity only; never deleted, so history and redirects stay valid |
| Entry version | `entry_id`, `from_seq` | kind and kind version, slug, properties (JSON, validated by the tenant’s kind schema), body blob, `block_map` (ordered JSON array), changed blocks (`NULL` when the whole entry changed), access label, state (live, deleted, redirected), redacted at, `to_seq` | One live version per entry; slug unique among the tenant’s current versions in state live |
| Alias | `name`, `from_seq` | entry, `to_seq` | A live alias names exactly one entry. It cannot duplicate any live slug |
| Redirect | `from_entry`, `from_seq` | to entry, `to_seq` | Live redirect chains have no cycles; while a redirect is live, its source entry’s current version is in state redirected |
| Relation version | `relation_id`, `from_seq` | type and type version, from entry, to entry, properties, `to_seq` | Both ends exist and are in state live at `from_seq`; at most one live relation of a type joins the same two entries; a merge moves every end that names the merged entry to the surviving one, and closes instead any relation that would then repeat a live one or join the surviving entry to itself; a strong relation blocks deleting its target |

### 6.4 Source and citation entities (written by the commit engine; append-only, except derivation edges, which are versioned, and embeddings, which are replaced and deleted)

| Entity | Key | Main attributes | Constraints |
| --- | --- | --- | --- |
| Source | `entry_id` of an entry whose kind implements `Source` | origin (path, URL or connector reference), capture mode, `erased_seq` | One source per origin per tenant. An erased source keeps its ID and origin reserved |
| Source revision | `source_id`, `rev_no` | blob, media type, size, captured at, captured by, commit | `rev_no` increases by one; rows are never changed. For a reference-only source no bytes are stored: the row records the hash, size and media type the caller gives, and representations are inserted from the caller’s own copy |
| Representation | `representation_id` | blob it was made from; producer, producer version and config hash, all three given by the extractor that inserted it; output blob, layout blob, extracted properties (JSON), commit | Unique on (tenant, blob, producer, version, config hash); the content of a key never changes |
| Embedding space | name | dimension, distance (cosine, dot or euclidean) | Registered in the catalog by the tenant; every vector in a space has its dimension |
| Embedding | target, space, text hash | target (a block of an entry, a whole entry, or a span of a representation), the vector, the text hash (the mapped normalized hash for a block), commit | Inserted by the upper layer with put-embeddings; one per target, space and text hash, replaced if inserted again. Serve a vector only if the target exists and its current hash matches the stored hash. The `system/missing_embedding` view checks mapped blocks, or the whole body if the map is empty. Deleted with its source on erasure, and with its entry version on redaction |
| Anchor | `anchor_id` | source, revision, representation, matcher version, selectors (JSON: fragment, position, quote with prefix and suffix), quote hash, commit, redacted at | The quote occurred in the representation, under that matcher version, when the anchor was created (I4). Erasure clears the selectors, quote hash and representation reference together and records the redaction commit |
| Anchor status | `anchor_id`, `rev_no`, `representation_id`, `matcher_version` | status on that later revision (exact, fuzzy, orphaned), candidates (the passages the matcher found there, each with selectors and a score; empty unless fuzzy), commit | Keyed by anchor, revision, representation and matcher version; a new matcher version adds rows and never changes old ones |
| Derivation edge | `edge_id`, `from_seq` | entry, block, anchor, block hash (of the block’s normalized text when it was cited or confirmed), state (current, stale, dropped), `to_seq` | For unredacted versions, a current or stale edge has a mapped ID and a dropped edge has none. A different normalized hash makes the edge stale. Citing the same block and anchor again confirms the new hash. A commit that drops the block writes one in state dropped; if a later map restores the ID, the edge is current when the text hash matches and stale when it does not. No commit is refused for its effect on citations |

### 6.5 History entities (written by the commit engine; commits are append-only, the head and sessions are mutable, outbox events are pruned)

| Entity | Key | Main attributes | Constraints |
| --- | --- | --- | --- |
| Commit | `seq` | commit ID, principal, credential, session, base seq (the base its write-conflict check used), catalog version, idempotency key, requesting principal, request hash, result IDs, message, created at | `seq` gap-free per tenant, assigned at commit; idempotency key unique per tenant; refused requests leave the key free |
| Successful write without a change | idempotency key | requesting principal, request hash, ordered result IDs and flags | Retain with tenant history. Shares the commit key namespace. No new seq or outbox item |
| Head | none beyond `tenant_id` | head seq | One per tenant; every commit locks it and advances it |
| Session | `session_id` | principal, credential, base seq, state (open, closed, expired), opened at, expires at | May commit several times while open. The base moves only when the client refreshes the session |
| Outbox event | `seq` | commit ID, events (canonical feed events, encoded as contracts define them), created at; in PostgreSQL also the transaction ID, for the relay | Written in the commit transaction (I2) |

### 6.6 Operations entities (mutable; one owner each)

| Entity | Key | Main attributes | Owner |
| --- | --- | --- | --- |
| Blob record | `sha256` | size, location (backend or inline), state (pending, referenced, retired, deleting), held until (the latest expiry among the sessions and rejected submissions that hold it), key (the raw blob whose data key encrypts it, or the tenant key), retired at, created at | Commit engine (put\_blob and commits; commit.maintenance retires and collects) |
| Inline blob | `sha256` | the encrypted bytes of a blob under the inline size limit that uses the tenant’s key | Commit engine (put\_blob writes it; commit.maintenance deletes it with its blob record) |
| Raw blob key | `sha256` of a raw source blob | data key ID in the key store, destroyed at; the same key encrypts every blob derived from this raw blob | Commit engine (capture; commit.maintenance destroys the key after erasure) |
| Feed cursor | principal ID, consumer name | last acknowledged `seq` and that commit’s ID, updated at | Feed publisher (feed.cursors) |
| Rejected submission | rejection ID | principal, session, idempotency key, base seq, failure kind (write conflict or precondition), the entries and commits it conflicted with, the submitted updates as canonical protobuf, the blobs they name, created at, expires at | Commit engine (commit.rejections) |

## 7. Information view: physical model

This model is held by a metadata provider, and any database whose provider passes the store conformance suite can hold it (components and modules, section 6.1). The plan builds two providers: SQLite, the default, and PostgreSQL. Every provider has the same five groups of tables (`control`, `kb`, `src`, `hist`, `ops`) plus one object storage location. The DDL below is written for PostgreSQL, and section 7.7 maps it to SQLite. It is the reference for the history, knowledge and source tables whose constraints carry the design; sessions, control and operations tables follow the logical model directly, with tenant\_id leading every key.

### 7.1 History

```sql
CREATE TABLE hist.heads (
  tenant_id  uuid   PRIMARY KEY,
  head_seq   bigint NOT NULL         -- last committed seq; every commit locks this row
);

CREATE TABLE hist.commits (
  tenant_id       uuid        NOT NULL,
  seq             bigint      NOT NULL,
  commit_id       uuid        NOT NULL UNIQUE,
  principal_id    uuid        NOT NULL,
  credential_id   uuid        NOT NULL,
  session_id      uuid,
  base_seq        bigint,                 -- base the write-conflict check used
  catalog_version bigint NOT NULL,        -- catalog the commit was checked against
  idempotency_key text        NOT NULL,
  requester_id    uuid        NOT NULL,   -- caller, even when a process authors the commit
  result_ids      jsonb       NOT NULL,   -- ordered result IDs and flags only
  request_hash    bytea       NOT NULL,   -- digest of the canonical request: same key, other request → idempotency_mismatch
  message         text,
  created_at      timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (tenant_id, seq),
  UNIQUE (tenant_id, idempotency_key)
);
CREATE INDEX commits_by_session ON hist.commits (tenant_id, session_id, seq);   -- a session's own commits

CREATE TABLE hist.write_noops (
  tenant_id       uuid  NOT NULL,
  idempotency_key text  NOT NULL,
  requester_id    uuid  NOT NULL,
  request_hash    bytea NOT NULL,
  result_ids      jsonb NOT NULL,
  PRIMARY KEY (tenant_id, idempotency_key)
);

CREATE TABLE hist.outbox (
  tenant_id  uuid        NOT NULL,
  seq        bigint      NOT NULL,
  commit_id  uuid        NOT NULL,
  events     bytea       NOT NULL,   -- canonical feed events, Protocol Buffers as in contracts
  xact_id    xid8        NOT NULL DEFAULT pg_current_xact_id(),   -- the relay reads only finished transactions
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (tenant_id, seq),
  FOREIGN KEY (tenant_id, seq) REFERENCES hist.commits (tenant_id, seq)
);
CREATE INDEX outbox_relay ON hist.outbox (xact_id);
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
CREATE UNIQUE INDEX entry_live_slug ON kb.entry_versions (tenant_id, slug)
  WHERE to_seq IS NULL AND state = 'live';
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
CREATE UNIQUE INDEX alias_live ON kb.aliases (tenant_id, name) WHERE to_seq IS NULL;

CREATE TABLE kb.redirects (
  tenant_id   uuid   NOT NULL,
  from_entry uuid   NOT NULL,
  from_seq    bigint NOT NULL,
  to_seq      bigint,
  to_entry   uuid   NOT NULL,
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
CREATE INDEX relation_out_history ON kb.relation_versions (tenant_id, from_entry, type, from_seq);   -- views at a base or a past commit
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
CREATE INDEX derivation_stale ON src.derivation_edges (tenant_id, entry_id) WHERE to_seq IS NULL AND state <> 'current';   -- /views/system/citation_state/stale/ and /views/system/citation_state/dropped/

CREATE TABLE kb.embeddings (
  tenant_id   uuid   NOT NULL,
  space       text COLLATE "C" NOT NULL,              -- a registered embedding space: dimension and distance
  target_kind text   NOT NULL CHECK (target_kind IN ('entry', 'block', 'span')),
  target_id   uuid   NOT NULL,              -- the entry, or the representation for a span
  target_part text COLLATE "C" NOT NULL DEFAULT '',   -- the block ID, or the text position range of a span
  text_hash   bytea  NOT NULL CHECK (octet_length(text_hash) = 32),   -- the text the vector was computed from
  vector      bytea  NOT NULL,              -- float32 values, as many as the space's dimension; computed by the upper layer
  seq         bigint NOT NULL,
  PRIMARY KEY (tenant_id, space, target_kind, target_id, target_part, text_hash)
);
```

### 7.4 How a commit writes these tables

Every commit runs as one transaction that first locks the tenant’s `head` row. The lock orders all commits of a tenant, so `seq` is gap-free and assigned in commit order (I2). In SQLite the transaction starts with `BEGIN IMMEDIATE` on the tenant’s file, which takes its only write lock, so the `FOR UPDATE` is not needed.

```sql
BEGIN;
SELECT head_seq FROM hist.heads WHERE tenant_id = $t FOR UPDATE;   -- c40
-- Check hist.commits and hist.write_noops under the lock before validating conflicts.
-- write conflict: a row carrying one of this commit's conflict keys was written after the session's base
-- by a commit of another session; then check preconditions; any failure → ROLLBACK and 409,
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

**Retry results.** Serialize key claims under the tenant head lock. Check both tables after acquiring the lock, using a fresh statement snapshot. A capture with no new revision or a commit containing only identical representation uploads inserts only a row in `hist.write_noops`. A mixed batch stores all results in the one commit. Store IDs and creation flags in request order, omitting text, selectors and request bodies. Reconstruct response details under current authorization. A restore preserves only the keys in the restored history.

Rules that the database cannot express alone are checked by the commit engine inside this transaction: a live alias must not equal any live slug, redirect chains must stay acyclic, strong relations must not lose their target, `properties` must match the kind schema when its mode is enforce, an anchor’s representation must have been made from its revision’s blob, at most one live relation of a type joins the same ordered pair (for symmetric types, sort endpoint IDs before computing the conflict key and checking uniqueness), both ends of a new relation are live, an access label is registered, and a vector has the dimension of its space. The engine validates the block map against the immutable body before taking the head lock. In the transaction it binds citations and block embeddings to the resulting entry version.

### 7.5 Object storage layout

```
t/{tenant_id}/b/{sha256[0:2]}/{sha256[2:4]}/{sha256}
```

One object per blob, named by its hash, whatever it holds (raw bytes, page body, representation output). When a deployment configures a KeyManager, which is optional (components and modules, section 6.1), each raw source blob is encrypted with a data key of its own (ops.raw\_blob\_keys), and every blob derived from it (representation outputs and layouts) is encrypted with the same key, so destroying that one key makes the raw bytes and everything extracted from them unreadable, in storage and in every backup. Data keys live in the key store, wrapped by the tenant’s key, never in the metadata database, so restoring a database backup cannot bring one back. The key store is a replicated key table that keeps no backups and no old versions (components and modules, section 6.1). Later, a blob under the inline size limit that uses the tenant’s key, in practice an entry body, may be kept in ops.blob\_inline instead of the bucket, with the same hash and the same blob record. Entry bodies and all other blobs use the tenant’s key. Nothing about meaning is stored in blob metadata, so any store with get, put, delete and list serves.

### 7.6 Access paths

The partial indexes on `to_seq IS NULL` serve reads at the head. A session reads at its base, which is usually behind the head, and history reads name a past commit; both use the `*_history` indexes, which cover closed rows too.

| Operation | Served by |
| --- | --- |
| Resolve a slug | `entry_live_slug` |
| Resolve an alias | `alias_live`, then `redirect_live` until no redirect remains |
| Read an entry at commit c | Primary key range: `from_seq ≤ c` and (`to_seq` empty or `> c`) |
| `/views/outgoing/develops/solid-state-battery/` | `relation_in` on tenant, target and type returns the developers |
| `/views/incoming/develops/quantumscape/` | `relation_out` on tenant, source and type returns the technologies |
| Resolve a slug at a session’s base or a past commit | `entry_slug_history`, then the visibility rule |
| A view at a session’s base or a past commit | `relation_in_history`, `relation_out_history`, then the visibility rule |
| What did we write from this source? | `anchors_by_source` then `derived_from_anchor` |
| Where does block `b7` come from? | `derivation_of_block` then the anchor’s primary key |
| Serve subscribe for a tenant | `hist.outbox` primary key, from the consumer’s seq |
| Resume a named consumer | ops.feed\_cursors primary key |
| Relay into a log system | outbox\_relay: rows whose transaction ID is below the oldest running transaction |
| Garbage collection | `ops.blobs` by state, held until and retired at |

**Name comparisons.** Use UTF-8 byte order for identifier equality, ordering and paging across providers. Use `COLLATE "C"` on PostgreSQL UTF-8 text keys and `BINARY` on SQLite UTF-8 text keys. Keep these comparisons independent of the host locale. Live slugs and aliases share a conflict key. A duplicate across those two tables must fail under the head lock.

**View membership and counts.** A [view query](05%20TuskDB%20interface%20specification.md#view-queries) reads versions visible at one snapshot. Current access and redactions apply before enumerating any field, value or entry. Group by the selected value and count distinct entry IDs. Multiple matching edges or representations cannot duplicate a file or inflate a count.

- Use the same visible relation version for the type and endpoint. Check both entries, reversing the lookup for `incoming`. For a symmetric type check either endpoint and count each matching entry once.
- Join `cited_source_id`, `citation_state` and `anchor_status` through one open derivation edge. Match the source’s latest visible revision. When it is the cited revision, use the anchor’s original exact match. Otherwise use only `src.anchor_status` rows visible for that revision and matcher. An unchecked revision contributes no status.
- Evaluate extracted fields on one visible representation of that latest revision. A different producer’s output cannot supply another field of the same match.

### 7.7 SQLite mapping

The SQLite provider preserves the logical rows, keys and constraints. Each tenant has its own local database file in WAL mode. A separate file lists the tenants. Use a build with JSONB and the [SQLite WAL reset fix](https://www.sqlite.org/wal.html#the_wal_reset_bug), such as SQLite 3.51.3 or later. When moving JSON values between providers, decode and encode them again because their [binary JSON formats differ](https://www.sqlite.org/json1.html#jsonb).

| PostgreSQL | SQLite |
| --- | --- |
| Schemas `kb`, `src`, `hist`, `ops`, `control` | Table name prefixes, such as `kb_entry_versions` and `hist_commits` |
| `uuid`, `bytea` | `BLOB`, with the same length checks |
| `jsonb` | `BLOB` holding SQLite JSONB. Bind JSON via `jsonb(?)` and export with `json(column)`. |
| `bigint`, `int` | `INTEGER` |
| `text[]` (`changed_blocks`) | A JSON array encoded as SQLite JSONB in a `BLOB` |
| `timestamptz` | Text in ISO 8601, UTC |
| Partial and unique indexes | The same; SQLite supports both |
| `FOR UPDATE` on `hist.heads` | `BEGIN IMMEDIATE`: the tenant’s file has one writer |
| `hist.outbox.xact_id` and the `outbox_relay` index | Left out: with one writer, rows become visible in `seq` order |
| `tenant_id` leading every key | Kept, although constant within a file, so rows and queries stay the same |
| Replicas for reads | Read transactions on the same file; in WAL mode a reader never blocks the writer |

Each table uses `STRICT` with explicit length and value checks. The SQLite definition of the map on `kb_entry_versions` uses the following column constraint.

```sql
block_map BLOB NOT NULL DEFAULT (jsonb('[]'))
  CHECK (json_valid(block_map, 8) AND json_type(block_map) = 'array')
  CHECK (body_blob IS NOT NULL OR json_array_length(block_map) = 0)
```

The engine validates the ranges and computes hashes before `BEGIN IMMEDIATE`. The transaction records the body reference, map, citation changes, head and outbox together. Readers use the version’s map even when another version shares the same blob.

**Other providers.** A provider for another database, such as DuckDB, writes a mapping like this one. Where the database lacks a feature the DDL uses, the provider meets the same rule another way, and the conformance suite checks the rule, not the means: without partial unique indexes, for example, the uniqueness of live names is checked inside the commit transaction.

## 8. State dynamics view

Five entities have states. Every transition of knowledge is caused by a commit, so each one is recorded in history; session expiry and blob collection are maintenance, recorded in their own rows; nothing moves backward except through a revert, which is a new commit.

![Stateful entities move forward; reverts are new commits, not rollbacks](images/04-state-dynamics.png)

*state dynamics · sessions, blobs, anchor statuses, derivation edges and entries*

| Entity | Transition | Caused by | Recorded in |
| --- | --- | --- | --- |
| Session | open → closed | The client closes it; it may commit any number of times before | Session row; `hist.commits.session_id` for each commit |
| Session | open → expired | No call before its expiry time | Session row; its pending blobs become collectable |
| Session | open, base refreshed | The client refreshes it, usually after a commit was rolled back for a write conflict | Session row (base seq) |
| Blob | pending → referenced | The first commit that references it | `ops.blobs.state` |
| Blob | referenced → retired → deleting → removed | Retired by erasure or redaction; collection deletes it once the backup retention delay has passed | `ops.blobs`, then the record is dropped |
| Blob | pending → deleting → removed | Every holder expired without a commit naming it | `ops.blobs`, then the record is dropped |
| Anchor status | exact, fuzzy or orphaned for a given representation and matcher version | Re-anchoring when a later revision gets a representation | A new `src.anchor_status` row for that comparison. The derivation edge and entry version remain unchanged. |
| Derivation edge | current or dropped → stale | The map contains the ID with a different normalized text hash from the cited hash | New edge version |
| Derivation edge | stale or dropped → current | A writer cites again, or the map restores the ID with the original cited hash | New edge version and `citation.current` |
| Derivation edge | current or stale → dropped | A put omits the ID from the map or a later remove-block deletes it | New edge version |
| Entry | live → deleted | A commit sets state `deleted` | New entry version |
| Entry | live → redirected | A merge commit | New redirect row; a new version in state redirected; its relations, aliases and slug move to the surviving entry |
| Entry | deleted or redirected → live | Revert of that commit | New entry version in state live; redirect closed; the moved relations, aliases and slug move back |

## 9. Data lifecycle

Knowledge and history are kept for as long as the tenant exists, so any past state stays readable; only three things are ever removed: garbage blobs, expired operational rows, and data reached by an erasure order. Retention periods below are settings, not fixed values: outbox and backup retention are deployment configuration; conflicts.retention and session retention are tenant settings.

| Data | Created by | Kept | Removed by | Erasure of a source |
| --- | --- | --- | --- | --- |
| Entry versions, aliases, redirects, relation versions | Commits | For the life of the tenant | Never; deletion is a new version `in state deleted` | Not removed; the erasure’s source.erased event names every entry and block that cited the source. A redaction order then redacts the versions it names: body blob retired, properties and block map emptied |
| Sources, revisions | `capture` | For the life of the tenant | Erasure only | Raw blobs retired at once and deleted after the backup retention delay (with per-blob keys on: their keys destroyed), except for bytes another live source also holds; rows kept, and the erased bytes can no longer be read |
| Representations, extracted properties | External extractors through `put-representation` | While any unerased source revision holds the input blob | Erasure only | On last use, delete the row and its span vectors. Retire unshared outputs |
| Embeddings | Upper-layer embedders, through put-embeddings | For the life of their target | Replacement by put-embeddings; retiring their space; erasure and redaction | Delete representation vectors on last use and entry vectors on redaction |
| Anchors, anchor statuses, derivation edges | `cite`; re-anchoring | For the life of the tenant | Erasure only | Redacted: selectors, quote hash, representation reference and comparison candidates removed; IDs, revision, statuses and derivation edges kept, so provenance stays readable without the erased text |
| Commits, heads and unchanged write results | Commit engine | For the life of the tenant | Never | Kept; a commit’s message never holds source text |
| Outbox events | Commit engine | Until the relay, if one runs, has passed them, plus a retention period; never held back for a consumer | Outbox pruning | Events never carry source text, so nothing to remove |
| Sessions | Commit engine | Until closed or expired, plus a retention period | Expiry job | Not affected; sessions hold no source text |
| Blob records and blobs | `put_blob`, `capture` | Pending: until every holder (session, rejected submission) has expired. Referenced: until retired, then for the backup retention delay | Garbage collection | See sources and representations |
| Feed cursors | Feed publisher | Until their consumer removes them or leaves them unused for a retention period | Expiry | Not affected |
| Rejected submissions | Commit engine | Until expiry, set by the tenant setting conflicts.retention (default 30 days); never part of history | Expiry job | Deleted if they cite the source or name its blobs |
| Control data | Control plane, written through CommitCatalog | Schema versions for the life of the tenant; principals and credentials after revocation, because commits name them | Grants and settings are replaced in place; credentials are revoked, never deleted | Not affected |

**Outbox retention never waits for a consumer.** A PostgreSQL replication slot holds back the log for a subscriber that has stopped reading, until the disk fills. The outbox does not: a named consumer whose cursor is older than the oldest kept event is told so and resynchronizes, by reading a snapshot at some commit c and then subscribing from c. Events older than the outbox can be regenerated from `hist.commits` and the versioned rows, which record what each commit changed.

### 9.1 Garbage collection

A pending blob may be deleted once its held-until time has passed. Every `put_blob` and rejected submission that names the blob extends that time to its own expiry, so a blob that two sessions uploaded survives until both are done. A referenced blob is never found unreachable by a scan, because history keeps every committed row: it is deleted only after it was retired (by erasure or redaction) and the backup retention delay has passed since, so every retained backup can be restored with its blobs present. Collection moves a blob to `deleting` with a conditional update from `pending` or `retired`, so it never races a commit that marks the same record `referenced`; it then deletes the bytes from storage and finally the record, so a crash in between never leaves a referenced blob missing (I1).

### 9.2 Erasure

The commit by `process:erasure` records the order and performs these steps atomically.

1. Set `src.sources.erased_seq`. Deny capture at this reserved origin and all reads of raw bytes, extracted fields, representations and vectors through that source, even at earlier commits. A shared blob hash cannot bypass this check.
2. Set `redacted_seq` on the source’s anchors and clear `selectors`, `quote_hash` and `representation_id` together. This releases the foreign keys before deleting representation rows. Clear candidate passages. Retain anchor IDs, cited revisions, derivation edges and comparison statuses. The representation ID on a historical comparison is an opaque audit value with no content lookup after erasure.
3. For each affected input blob, keep its representation rows and span vectors while any revision of another unerased source holds that input. Otherwise delete them. Retire raw and output blobs only after checking all remaining holders.
4. Emit `source.erased` with the citing entries and blocks. Readers enforce erasure immediately, including while projections are catching up. Projections remove the erased source while retaining data still reachable through another authorized source.

Collection deletes retired bytes after the backup retention delay. A restored copy must apply erasure and redaction orders issued since its snapshot before serving reads. The operator keeps those orders independently of the backup. If the required orders cannot be recovered, the copy stays offline.

**With per-blob keys (optional).** Where a deployment has configured a KeyManager, the erasure commit writes a key-destruction row for each raw blob that no other live source holds, instead of retiring it. After the commit, `commit.maintenance` destroys those keys in the key store, which makes the raw bytes and every blob derived from them unreadable at once, in storage and in backups alike.

**Redacting derived text.** Erasing a source does not touch the pages written from it, and their old versions stay readable at past commits. A redaction is a commit by `process:erasure` that names entry versions. It may name any version, the live one included; a redacted live entry reads as redacted until a writer commits a new body. For each it retires the body blob, unless a version that is not redacted uses the same bytes, empties `properties` and `block_map`, and sets `redacted_seq`. Identity, slug, relations and derivation edges with their block IDs stay, so history and provenance keep their shape; a read of a redacted version says so and returns no text, and projections drop the version when they apply the entry.redacted event. Which versions to redact is decided outside TuskDB, because what counts as derived from a source is a judgment: `source.erased` names every entry and block that cited the source, a writer commits new text for the live pages, and the redaction order then names the earlier versions that must go, including any that used the source without citing it, which TuskDB cannot find. The whole version is redacted, not one block, because a body is one blob and TuskDB never writes body text itself. A retired body blob is deleted after the backup retention delay like any other, and backup retention is never longer than the erasure deadline, so no retained backup holds the text past that deadline. Redaction clears the map without emitting dropped citations. No new citation can target a redacted body.

### 9.3 Backup and restore

Before reopening a restored copy, apply section 9.2’s outstanding orders. A backup is a consistent snapshot of the metadata database at some `seq`, plus the guarantee that every blob it references survives for the backup’s retention period. Blobs need no snapshot of their own because they never change. Restoring a backup restores the database; projections are rebuilt from a snapshot of the restored database and then follow the feed. Backup retention is never longer than the erasure deadline (section 9.2), and collection waits that long after retiring a blob, so every retained backup finds its blobs. In a SQLite deployment a backup is a copy made by the `backup` operation, which the operator schedules; its retention follows the same rule, and keeping to it is the operator’s responsibility.

## 10. Schema evolution

Three kinds of schema change, each with its own versioning. None of them may rewrite history: a past commit must still read the way it read when it was made. Erasure is the one exception, and it is not a schema change (section 9.2).

**Proposed revision 4.1 (R2, I2, I3).** Record the requester and result IDs for committed requests and retain successful writes with no changes separately. This additive change applies to the initial schema on both providers. There is no deployed data to migrate. Documents 03, 05 and 06 specify replay and document 07 covers races and recovery in W1 and W3.

**Revision 4.0 change request (R1, R3, R5, I4, I5, I9).** Names bind within a tenant and namespace. The feed cursor key includes its owning principal. Anchors retain their source and revision independently of a shared representation. Add `erased_seq` to sources and allow a null anchor representation reference only for a redacted anchor. The initial DDL includes these changes and explicit bytewise collation for name comparisons. There is no deployed database to migrate. The read and write contracts, restore procedure and W2, W5, W6 and W8 checks use the same rules.

**Revision 3.0 change request (R3–R5, I5, I9).** View clients can discover fields and enumerate readable values as directories. The query service binds the structured request at a snapshot. Sections 6 and 7 already supply the required IDs and versions. No persisted path, new table or data migration is needed. Documents 01–03 and 05–08 cover the interface, execution, tests and rollout.

**Revision 2.0 change request (R1, I4).** Clients need to address text without embedding a file format in the body. The initial schema uses `block_map` in place of the proposed `block_ids` column. The earlier schema has no deployed data to migrate. The first release uses the revised contract throughout, including fixtures and provider tests. No legacy marker reader is needed in the engine.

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
| R2 Safe concurrent writing | `hist.heads`, `hist.commits`, versioned rows | Lock on the `head` row; write-conflict check against the session’s base; preconditions; unique idempotency key | Commit engine |
| R3 Stable identity | `kb.entries`, `kb.aliases`, `kb.redirects` | Immutable entry IDs; `alias_live`; `redirect_live`; acyclic-redirect rule | Commit engine |
| R4 Versioned sources and impact | `src.revisions`, `src.anchor_status`, `hist.outbox` | Append-only revisions; anchor status per revision; `upstream_changed` events | Commit engine; re-anchoring worker |
| R5 History, audit and erasure | `from_seq` and `to_seq` on all knowledge rows; `hist.commits`; `ops.blobs` (retired state); `redacted_seq` on anchors and entry versions; `ops.raw_blob_keys` where per-blob keys are on | No updates in place; commit records name principal and credential; erasure and redaction commits by `process:erasure` | Commit engine; commit.maintenance |

### 11.2 Invariants

| Invariant | Data | Enforced by | Checked by |
| --- | --- | --- | --- |
| I1 Referenced blobs exist | `ops.blobs`; every blob column, except revision blobs of reference-only sources, whose bytes are not stored | Blob put before commit; held-until times for pending blobs; retirement plus the backup retention delay for referenced ones; collection order `deleting` → delete → drop record | TLA+ model; fault injection |
| I2 Change feed complete and ordered | `hist.outbox`, `hist.commits` | Outbox row in the commit transaction; `seq` from the locked head row; the relay reads only finished transactions | TLA+ model; deterministic simulation |
| I3 The head moves only through valid commits | `hist.heads` | Write-conflict check on conflict keys and preconditions under the head lock | History checking (Jepsen, Elle) |
| I4 Citations true when made | `kb.entry_versions`, `src.derivation_edges`, `src.anchors` | Validate the map against the body, compare block hashes and verify the source quote | W2, W3, W4, W6, W8 and block map properties |
| I5 Names unambiguous | `kb.entry_versions`, `kb.aliases`, `kb.redirects` | `entry_live_slug`, `alias_live`, `redirect_live`; alias-versus-slug and cycle checks in the commit | Property-based tests |
| I6 No dangling strong relations | `kb.relation_versions`, relation types | Commit engine refuses deleting a target that a live strong relation points to; a merge moves relation ends to the surviving entry | Property-based tests |
| I7 Revisions append-only | `src.revisions` | No update or delete path except erasure; `rev_no` increments | TLA+ model |
| I8 Projections equal a replay | `hist.outbox`, versioned rows | Projections built only from a snapshot at a commit, the feed events after it, and blobs | Projection equivalence tests |
| I9 No unauthorized disclosure | All tenant-scoped tables | `tenant_id` in every key; permission filters in every read | History checking; access tests |

## 12. Design rationale

| Decision | Chosen | Rejected | Why |
| --- | --- | --- | --- |
| How history is stored | Versioned rows with `from_seq` and `to_seq` | Snapshots per commit; an event log replayed on read; database-native temporal tables | Reads at any commit use ordinary indexes; storage grows with changes, not with commits; works on any relational database |
| Branching | One history per tenant, no branches; review before changes land is an upper-layer workflow on commits with checks | Branches with their own versioned rows; proposal refs holding changesets | Branch-aware reads need commit ancestry in every query; merges still serialize on the one history, so branches add no write throughput; staging, showing and committing reviewed changes needs nothing beyond commits, preconditions and views |
| Commit order | Lock on the `head` row; `seq` = head + 1 | Database sequences; timestamps | Sequences leave gaps on rollback and can be read out of commit order; timestamps collide. The lock also sets the tenant’s write ceiling, roughly one commit per lock hold (about 50 to 200 per second); group commit raises it if a tenant ever nears it |
| Entry identity | Immutable UUID in `kb.entries`, separate from versions | Slug as the key | Slugs change on rename and merge; history and redirects need an identity that never changes |
| Deletion | A new version `in state deleted` | Removing rows | Past states stay readable and redirects stay valid; only erasure removes data |
| Large content | Blobs referenced by SHA-256 | Text columns in the database | Bodies and files can be large; blobs deduplicate and never change, so backups need no copy of them |
| Representation key | (input blob, producer, version, config hash), all given by the extractor | (source revision, producer) | The same bytes extracted the same way give the same output wherever they came from; the config hash captures model and prompt changes |
| Who extracts | The upper layer inserts representations; TuskDB opens no raw file | Processors, a job queue and a processor registry inside TuskDB | Choosing and running extractors is management of content, not storage of it. Without them TuskDB holds no untrusted parser and no job machinery |
| Embeddings | Computed by the upper layer, committed, and indexed by TuskDB for similarity | Computed inside TuskDB by the vector projection | Choosing and running an embedding model is management of content; storing vectors and computing distances is storage and query, which is TuskDB’s |
| Anchor status | One row per anchor, later revision, representation and matcher version | A single mutable status on the anchor | The history shows where the matcher found the quoted passage. Applications judge whether the passage supports a claim and can record that judgment in entry properties. |
| Constraints the database cannot express | Checked by the commit engine inside the transaction | Database triggers | Triggers hide logic from the component that owns it and are hard to test; the commit engine is the single writer anyway |
| Erasure of shared bytes | A blob is retired only when no live source holds its bytes. Where per-blob keys are on: one key per raw blob, destroyed on the same condition | One key per source | Identical bytes from two sources share one blob; with a key per source, erasing one source would destroy the other’s copy or leave its own readable |
| Outbox retention | A retention period after the relay has passed an event; a lagging consumer resynchronizes from a snapshot | Keeping events until every named consumer has read them | An abandoned consumer would hold back pruning forever, as an inactive PostgreSQL replication slot holds back the log |
| Default concurrency | Snapshot isolation in the commit engine over conflict keys (entries, relations, relation ends, names, blocks): a commit rolls back if another session wrote one of its keys after the session’s base; the session’s own commits never conflict | Storing every read of a session; versions carried by the client | A database detects write conflicts itself and rolls the transaction back; clients carry nothing, and reads stay on replicas with nothing written per read. Serializable behavior stays opt-in, through checks on entries only read |
| Merge | A redirect for the merged entry’s ID; its relations, aliases and slug move to the surviving entry in the same commit | A redirect alone, with relations still naming the merged entry | Relations left on the merged entry would be missing from views of the surviving one and would point strong relations at an entry no longer live; moving them is a versioned change, so a revert restores them exactly |
| Relay order | The transaction ID recorded in each outbox row; the relay reads below the oldest running transaction | An identity column read below a watermark | Identity values are taken at insert, not at commit, so a transaction that commits late with a smaller value would be skipped forever |
| Blob deletion | Holders with expiry for pending blobs; explicit retirement, then the backup retention delay, for referenced ones | Scanning for blobs that no committed row references; one owning session per blob | History keeps every committed row, so a scan finds almost nothing and cannot see what a retained backup references; one owner per blob lets a second uploader lose its blob |
| Keys of derived blobs | Where per-blob keys are on: representation outputs share their raw blob’s data key | The tenant’s key | Destroying one key must also make the extracted text unreadable, including in backups |
| Block addresses | Each version stores an optional map of IDs to UTF-8 byte ranges | Parse paragraph markers in the commit engine | Clients can identify text independently of their editor. The file codec translates Markdown markers. A map also lets two versions assign different addresses to identical bytes. |
| Citation and block text | Compare the cited hash with the normalized text at the mapped ID | Bind citations to offsets or IDs alone | Moving a block preserves its citation. Changing the text or removing the ID remains visible to the writer. |
| Block-level writes (later) | put-block and remove-block with the block’s conflict key; the entry version lists the blocks it changed | Whole-body puts only | Many sources update the same hub page; with whole-body conflicts each collision costs the writer a re-read and a re-merge of the page |
| Access control granularity | One access label per entry version, from a small registered set; grants on tenants, kinds and labels | Grants on kinds only; grants on single entries | Kinds cannot say that one Entity is confidential or let the upper layer label a page like its source; per-entry grants make every permission class unique, so nothing can be cached by class |
| Erasure of derived text | Redaction of the entry versions an order names, the live one included if named | An erasure that redacts every citing version by itself; leaving history untouched | What derives from a source is a judgment and TuskDB never writes bodies, so it supplies the list of citing entries and the mechanism. Without the mechanism a writer could fix the live page but never its history |
| Encryption for erasure | Optional per-blob keys; by default blobs are retired at once and deleted after the backup retention delay | Per-blob keys in every deployment | Backup retention is already bounded by the erasure deadline, so deletion meets it. Keys add a store that must be durable yet keep no copies, and a restored backup without its keys opens no source |
| Reads behind the head | Full indexes on (key, `from_seq`) beside the partial live indexes | Partial live indexes only | A session reads at its base, so its lookups by slug and by relation would otherwise scan |
| Small bodies (later) | Kept inline in the metadata database when under the size limit and under the tenant’s key | Every blob in object storage | One storage request per page read dominates read latency; raw files and representations stay out of the database so its backups never hold erasable bytes |
| Metadata database | A provider interface with one conformance suite; SQLite as the default provider, PostgreSQL for the distributed deployment, and any other database, such as DuckDB, as a further provider | One fixed database; an interface without a suite | A tenant’s commits run one at a time under the head lock, which is SQLite’s single writer, so the default needs no database server. PostgreSQL adds a standby and replicas. The suite is what makes the choice safe: a database is a provider when it passes, whoever wrote the provider |

## 13. Change control

This document is the baseline for the data design: a change to any table, constraint or lifecycle rule is made here first, reviewed, and only then implemented.

1. **Propose.** Open a change request that states the change, the requirement or invariant it serves (section 11), its migration plan (section 10.1), and its effect on companion documents.
2. **Review.** At least one owner of the affected component and one reviewer from another component review it. Changes to sections 7.4, 9 or 11 also need the owner of the correctness tests.
3. **Approve.** On approval, the version number rises (minor for additive changes, major for anything a reader must adapt to) and a row is added to the change history in section 1.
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
| Valid time on relations | Add `valid_from` and `valid_to` columns; or keep valid time as ordinary relation properties | `kb.relation_versions`, views, history queries |
| Partitioning large tenants | Partition versioned tables by tenant; or by tenant and `from_seq` range | Physical model, backups |
| Content hashes after erasure | Keep the hash of an erased blob in `src.revisions`, as now; or replace it with a random value at erasure, if a hash of guessable content counts as personal data | `src.revisions`, I7, deduplication |
