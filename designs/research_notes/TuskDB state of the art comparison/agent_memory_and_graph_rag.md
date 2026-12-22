# Agent memory systems and graph-RAG systems (state as of December 2026)

Scope: Zep / Graphiti, Mem0, Letta (MemGPT, memory blocks, MemFS), Cognee, Microsoft GraphRAG, LightRAG, HippoRAG / HippoRAG 2, plus newer entrants (Anthropic memory tool and memory stores, LangMem, A-MEM, MemOS, and three 2026 research papers on provenance, cleanup and read consistency).

Reading notes for the report writer:

- All URLs were accessed on 2026-12-21. Where a source carries its own date, it is given inline.
- "Fetched" means the page itself was read through a fetch tool that returns a model-written extraction of the page, so quoted wording is as relayed by that tool. "Search summary" means the claim comes only from a search-result digest and the page was not opened; treat those as weaker.
- "Not documented" means the pages read do not state the capability. It does not prove the capability is absent in code.
- R1–R5 follow the [TuskDB requirements](../../01%20TuskDB%20design%20overview.md#requirements). R1 checks a quote against a pinned representation. R2 covers concurrent writers and atomic commits with explicit conflicts. R3 covers stable identities, aliases and reversible merges. R4 reports direct citation impact. R5 covers history, audit, source erasure and separately requested redaction of entry versions. Access filtering is compared separately.

## 1. Provenance granularity: does a stored fact link to a source, at what level, is it verified, is it pinned to a source version?

### Takeaway
Every system surveyed links derived facts to a source at the level of an ingestion unit (episode, message, chunk, passage or file), and none documents a machine-checked character-span quote pinned to a specific revision of the source. The nearest things are GraphRAG's optional claim `source_text` field, Cognee's per-(edge, chunk) evidence rows plus a content-hash ledger per data item, and a 2026 research prototype (PolyGraph) that attaches per-sentence "receipts" to derived artifacts.

### Cited Findings

Zep / Graphiti
- Graphiti's README states "Every entity and relationship traces back to the episodes (raw data) that produced it" and calls episodes "the ground truth stream"; it does not describe the link structure. Fetched. — [getzep/graphiti README](https://github.com/getzep/graphiti)
- The Zep paper (submitted 2025-01-20) says "Episodes and their derived semantic edges maintain bidirectional indices" so that semantic artifacts can "be traced to their sources for citation or quotation"; episodes are a non-lossy store of raw messages, text or JSON. The paper does not evaluate these links. Fetched. — [arXiv 2501.13956 HTML](https://arxiv.org/html/2501.13956)
- Zep's own provenance post (published 2026-07-14, modified 2026-07-24): "An edge carries an `episodes` list holding every episode that contributed to its fact"; "A node is associated with every episode that mentions its entity"; links are "written during construction rather than reconstructed from logs afterward." An episode is "a chat message, document chunk, a JSON record." The post does not describe span-level or quote-level tracing and does not say links are verified. Fetched. — [How Zep tracks provenance in agent memory](https://www.getzep.com/blog/how-zep-tracks-provenance-in-agent-memory/)
- An independent source review (first reviewed 2026-07-26, re-analyzed 2026-09-15) confirms episode-level granularity, finds no "trust state" (nothing is marked verified or rejected), and describes the design as "evidence-oriented rather than verification-oriented." Fetched; secondary. — [Agent Memory Atlas: Graphiti](https://neoneye.github.io/agent-memory-atlas/systems/graphiti/)
- Facts added directly with `graph.edge.add` have no episode behind them and are not removed by episode deletion. Fetched. — [Zep: Deleting data from the graph (v4)](https://help.getzep.com/v4/deleting-data-from-the-graph)

Mem0
- The Platform history endpoint returns, per history entry, an `input` array of `{role, content}` messages "that led to the change", plus `old_memory`, `new_memory` and `event`. This is message-level provenance for a change, not a span. Fetched. — [Mem0 Memory History API](https://docs.mem0.ai/api-reference/memory/history-memory)
- The Platform graph page defines a memory node only as "An individual memory (fact) stored for a user, agent, or session" and does not describe a link from memory to source messages. Fetched. — [Mem0 Platform Graph Memory](https://docs.mem0.ai/platform/features/graph-memory)

Letta
- The MemFS concept page does not mention any link from a memory file to the conversation or message it came from; conversation-history search is a separate facility. Fetched. — [Letta MemFS](https://docs.letta.com/concepts/memfs)
- A third-party source-level guide says the git commit log "records what the agent believed and when", that is, provenance is the commit history, not a source citation. Fetched; secondary. — [Doc Holiday: Letta memory blocks and the memory filesystem](https://doc.holiday/library/letta/memory-blocks-and-the-memory-filesystem/)

Cognee
- Cognee has three separate provenance mechanisms: `COGNEE_PROVENANCE_MODE` (default `lightweight`) stamps `source_*` fields on graph nodes recording which pipeline run and task wrote them; `EDGE_EVIDENCE_ENABLED` (default `true`) records one row per (edge, source chunk) pair in `provenance_edge_evidence`, only for edges extracted from document chunks; `PROVENANCE_TRACKING` (default `false`) turns on a hash-chained audit ledger. Fetched. — [Cognee setup configuration overview](https://docs.cognee.ai/setup-configuration/overview)
- Edge evidence is used for citations: with `include_references=True`, edges resolve to their source chunks, capped at 5 chunks per edge and 50 in total. Fetched. — [Cognee setup configuration overview](https://docs.cognee.ai/setup-configuration/overview)
- The ledger holds one row per data item with the item's content hash, acting user id and pipeline run; when the content hash changes the old row is archived and the live one versioned. Nodes and edges are not in the ledger; "Source refs link them to the data item." Fetched. — [Cognee memory versioning and history](https://docs.cognee.ai/core-concepts/further-concepts/memory-versioning)
- PR #3791 names node lineage fields `source_dataset_id`, `source_document_id`, `source_chunk_id`. Search summary. — [cognee PR #3791](https://github.com/topoteretes/cognee/pull/3791)

Microsoft GraphRAG
- Output schema: `entities.text_unit_ids` ("List of the text units containing the entity"), `relationships.text_unit_ids`, `text_units.document_id`, `documents.text_unit_ids`. Community reports carry no text-unit or document ids themselves; the link runs through the `communities` table. No table has character offsets, and there is no version field (`period` is an ingest date used for update merges). Fetched. — [GraphRAG outputs](https://microsoft.github.io/graphrag/index/outputs/)
- Optional claim extraction ("covariates") stores `source_text` ("short text containing the claim") and a single `text_unit_id`, with `status` of TRUE, FALSE or SUSPECTED. No offset and no stated verification that `source_text` occurs in the chunk. Fetched. — [GraphRAG outputs](https://microsoft.github.io/graphrag/index/outputs/)

LightRAG
- Citation support was added 2025-03 ("enabling proper source attribution and enhanced document traceability"). Entities and relations link to text chunks and file paths, capped by `MAX_SOURCE_IDS_PER_RELATION` and `MAX_FILE_PATHS` ("once this limit is exceeded, new file names are no longer written to the vector storage"). Fetched. — [HKUDS/LightRAG README](https://github.com/HKUDS/LightRAG)
- The project's own deletion design document says graph `source_id` is "only a truncated view" and that chunk tracking, not `source_id`, is authoritative; a document's contributions can only be identified through per-document write-ahead anchors (`full_entities` / `full_relations`). Fetched. — [LightRAG PurgeRecoveryContract.md](https://github.com/HKUDS/LightRAG/blob/main/docs/design/PurgeRecoveryContract.md)
- At query time "the reference list is rebuilt from the chunks that are kept." Fetched. — [LightRAG ProgramingWithCore.md](https://github.com/HKUDS/LightRAG/blob/main/docs/ProgramingWithCore.md)

HippoRAG 2
- Each passage is a passage node linked by a "contains" context edge to every phrase extracted from it; retrieval returns passages ranked by Personalized PageRank. Provenance is passage-level by construction. Fetched. — [arXiv 2502.14802 HTML](https://arxiv.org/html/2502.14802)
- The MCP `index` tool accepts objects with `text`, `source_id` and `metadata`. Fetched. — [OSU-NLP-Group/HippoRAG](https://github.com/OSU-NLP-Group/HippoRAG)

Newer entrants
- Anthropic's memory tool (`memory_20250818`) is a client-side file directory: "Claude requests file operations, and your application runs them." The doc describes no provenance feature. Fetched. — [Anthropic memory tool](https://platform.claude.com/docs/en/agents-and-tools/tool-use/memory-tool)
- Anthropic memory stores (Managed Agents, beta) attribute each write to a session ("writes to a `read_write` mount produce memory versions attributed to the session"); this is who-wrote-it provenance, not source citation. Fetched. — [Anthropic: Using agent memory](https://platform.claude.com/docs/en/managed-agents/memory)
- MemOS papers describe per-MemCube provenance fields (creation source, invocation lineage, mutation logs) and a Provenance API; the search results do not confirm how much is implemented in the open-source code. Search summary. — [arXiv 2507.03724](https://arxiv.org/abs/2507.03724)
- PolyGraph (single-author NeurIPS 2026 workshop paper, submitted 2026-10-13) has the constructor emit "receipts" with each artifact: alternative bundles of source evidence, each claimed sufficient. It reports that summary receipts stored as one flat list are wrong about two-thirds of the time, while one receipt per sentence is 100% and 88% faithful for its two layers. A re-derivation audit checks receipts by deleting the cited evidence and testing whether the artifact is still produced. Fetched (abstract page). — [arXiv 2610.17719](https://arxiv.org/abs/2610.17719)

### Inferences
- R1 as specified (exact quote span, machine-checked, pinned to an exact source revision, re-anchored on change) is not offered by any of the surveyed products according to their documentation. The common unit is a chunk or episode identifier.
- Zep's "citation or quotation" wording describes retrieving the whole episode behind a fact, not locating the supporting span inside it.
- Cognee is the only product surveyed that documents a content hash per source item version in a tamper-evident ledger; it still links edges to chunks, not to spans, and the ledger does not cover nodes and edges.
- PolyGraph's finding that flat evidence lists for summaries are mostly wrong, and per-sentence receipts mostly right, is independent support for claim-level (rather than page-level or summary-level) citation granularity.

### Gaps
- Whether any system validates that a cited chunk actually contains the claimed fact at write time was not found in any documentation read.
- "Agent Zero Memory: Provenance-Aware Long-Term Memory for LLM Agents" ([arXiv 2608.29606](https://arxiv.org/pdf/2608.29606)) surfaced in search with benchmark claims only; its provenance mechanism was not read.
- Cognee `AGENTS.md` (which the one-line `CLAUDE.md` points to) was not read, so the full provenance layer table is unconfirmed.

## 2. Concurrency: how are concurrent writers handled; any multi-entity atomic updates or conflict reporting?

### Takeaway
Most systems serialize ingestion per graph or per workspace, or accept last-write-wins; documented, tested multi-writer semantics with explicit conflict errors are rare. The only explicit compare-and-set primitive found is Anthropic memory stores' per-memory `content_sha256` precondition, and the only multi-file atomic unit is the git commit in Letta's MemFS, whose conflict behaviour is not documented.

### Cited Findings

Zep / Graphiti
- Default ingestion is sequential because "each episode must see the entities and the facts of the episodes before it." Fetched. — [getzep/graphiti README](https://github.com/getzep/graphiti)
- Opt-in concurrent ingestion runs extraction for up to `window` episodes speculatively (no writes), then "Each episode then commits in the order of its call", repairing only colliding items (duplicate nodes, duplicate facts, contradicted facts) at commit. "The mode does not guarantee an equal graph." It does not provide read-your-writes. Fetched. — [Graphiti concurrent ingestion](https://help.getzep.com/graphiti/core-concepts/concurrent-ingestion)
- `add_triplet`, `remove_episode`, `build_communities` and node/edge CRUD "do not use the sequence" and must be run only when no unit of the graph is in progress. Failure state `apply_failed` means part of the change set may be in the graph; recovery is `remove_episode` then re-ingest. Fetched. — [Graphiti concurrent ingestion](https://help.getzep.com/graphiti/core-concepts/concurrent-ingestion)
- The default state store is in-memory and single-process; `SQLiteIngestionStateStore` covers multiple processes on one machine; multiple machines need a custom store. With multiple processes on FalkorDB with `TIMEOUT_MAX` at 0, or on Neptune, "a late write can replace a newer stored fact value." The mode is "not tested on Neo4j or Amazon Neptune." Fetched. — [Graphiti concurrent ingestion](https://help.getzep.com/graphiti/core-concepts/concurrent-ingestion); [getzep/graphiti README](https://github.com/getzep/graphiti)
- Open bug (opened 2026-11-16, status open, graphiti-core 0.31.2 and main): `remove_episode` running at the same time as `add_episode` on one group silently loses the new episode's fact and entity; reproduced in 19 of 20 runs on Neo4j. Both calls return without error. No maintainer reply in the thread; fix PR #2177 still open and described by its author as narrowing but not closing the window on FalkorDB. Fetched. — [graphiti issue #2159](https://github.com/getzep/graphiti/issues/2159)
- Before 0.30.2, a concurrent call could swap the shared driver mid-ingestion and write episodes into another group's FalkorDB graph without an error (#1676); fixed by per-request driver scope. Fetched; secondary. — [Agent Memory Atlas: Graphiti](https://neoneye.github.io/agent-memory-atlas/systems/graphiti/)

Mem0
- Since the new algorithm, extraction is ADD-only in a single LLM call; when information changes "the new fact is stored alongside the old one". Exact duplicates are filtered by MD5 hash. No concurrency control is described. Fetched. — [Mem0 OSS migration guide](https://docs.mem0.ai/migration/api-changes)

Letta
- Legacy memory blocks: "Setting `value` completely replaces the entire block content"; when multiple processes modify a block concurrently, "the last write wins and overwrites all earlier changes." Fetched. — [Letta memory blocks (V1 SDK, legacy)](https://docs.letta.com/v1-sdk/memory/memory-blocks)
- An arXiv paper (2606.17182) reports that with four gpt-4o agents appending concurrently to one shared block on a self-hosted Letta server, 18 of 24 appends vanished silently over six rounds. Search summary. — [arXiv 2606.17182](https://arxiv.org/pdf/2606.17182)
- MemFS: "Every memory edit is committed to the MemFS git repository." Memory subagents (dreaming, memory doctor) "use git worktrees so they can update memory concurrently without blocking the main agent." Commits provide "version history, conflict resolution, and a clear boundary between saved memory and uncommitted changes." The page does not describe merges, conflicts or push rejection. Fetched. — [Letta MemFS](https://docs.letta.com/concepts/memfs)
- Shared memory repositories (organization-owned git repos in Letta Cloud): "The agent must commit and push its changes. Other agents can then pull those commits into their own checkouts"; "Later synchronization fast-forwards the local checkout from its remote." Concurrent-write handling is not described. Requires cloud-hosted agents. Fetched. — [Letta shared memory](https://docs.letta.com/concepts/shared-memory)

Cognee
- A 600-run study (arXiv 2611.19264, submitted 2026-11-14, revised 2026-12-02, accepted IEEE CCWC 2027) found that unprotected Cognee recall under default updates returned 199 conflicting responses out of 12,010 scheduled recalls with spaced writes and 284 of 12,010 with write bursts, where a response paired an assertion with source content from a different revision. A read/write lock or optimistic epoch validation removed all conflicts across 24,020 recalls. Fetched (abstract page). — [arXiv 2611.19264](https://arxiv.org/abs/2611.19264)
- The ledger records lineage rows in "one chained transaction per task invocation." Search summary. — [Cognee cognify() docs](https://docs.cognee.ai/python-api/cognify)

Microsoft GraphRAG
- GraphRAG is a batch indexer driven by `index` and `update` CLI commands writing output tables; no concurrent-writer model is described on the CLI page. Fetched. — [GraphRAG CLI](https://microsoft.github.io/graphrag/cli/)
- v3.1.0 (28 May 2026) added a native CosmosTableProvider with "transactional batch writes". Fetched. — [GraphRAG releases](https://github.com/microsoft/graphrag/releases)

LightRAG
- File-based default storages allow one process per workspace; a second process on the same `working_dir` and workspace gets `WorkingDirectoryInUseError`. Fetched. — [LightRAG ProgramingWithCore.md](https://github.com/HKUDS/LightRAG/blob/main/docs/ProgramingWithCore.md)
- The pipeline `busy` reservation allows "one process per workspace" for extract-cache writes; the cache commit fence is an `asyncio.Lock` that relies on "One `LightRAG` instance per workspace per process." Corpus-version writes "are last-writer-wins without compare-and-set." Fetched. — [LightRAG PurgeRecoveryContract.md](https://github.com/HKUDS/LightRAG/blob/main/docs/design/PurgeRecoveryContract.md)
- Whole-document purge is journaled and resumable in four ordered phases (`prepared`, `derived_committed`, `anchors_pending`, `completed`); it fails closed with HTTP 409 when attribution cannot be proved. Fetched. — [LightRAG PurgeRecoveryContract.md](https://github.com/HKUDS/LightRAG/blob/main/docs/design/PurgeRecoveryContract.md)

HippoRAG
- MCP tool calls "run one at a time on a dedicated worker thread"; multi-user access is not described. Fetched. — [OSU-NLP-Group/HippoRAG](https://github.com/OSU-NLP-Group/HippoRAG)

Newer entrants
- Anthropic memory stores: "To avoid overwriting a concurrent write, pass a `content_sha256` precondition. The update only applies if the stored content hash still matches the one you read; on mismatch, re-read the memory and retry against the fresh state." This is per-memory optimistic concurrency; the passages read do not describe a multi-memory atomic write. Fetched. — [Anthropic: Using agent memory](https://platform.claude.com/docs/en/managed-agents/memory)
- Anthropic memory tool (client-side): concurrency is whatever the application's handler implements; the doc specifies none. Fetched. — [Anthropic memory tool](https://platform.claude.com/docs/en/agents-and-tools/tool-use/memory-tool)
- LangMem: the stateful layer reduces to LangGraph store `put`, `get`, `search`, `delete`; the `manage_memory` tool is described by a third-party code analysis as little more than direct `store.put`/`delete` calls. No concurrency control surfaced. Search summary. — [LangMem conceptual guide](https://github.com/langchain-ai/langmem/blob/main/docs/docs/concepts/conceptual_guide.md)

### Inferences
- R2 (many concurrent agent writers, atomic multi-page commits, explicit conflicts) has no close equivalent among graph-memory products. Graphiti's ordered commit with collision repair resolves conflicts by further LLM calls rather than reporting them to the writer, and its own docs exclude deletes and direct edits from the ordering.
- Two independent 2026 results (the Graphiti #2159 race and the Cognee mixed-revision read study) show that silent anomalies under concurrent writes are a live, measured problem in current systems, not a theoretical one.
- Letta MemFS is the closest conceptual neighbour for multi-file atomic commits (a git commit spans files), but it is per-agent or per-organization git with undocumented conflict semantics, and it has no claim-to-source linkage.
- Anthropic's `content_sha256` precondition is the same optimistic-concurrency idea as R2 at single-document scope.

### Gaps
- Zep Cloud's internal concurrency model (as opposed to open-source Graphiti) is not documented in the pages read.
- Mem0 Platform and Cognee document no writer-conflict semantics; absence of documentation, not proof of absence.
- How Letta resolves a rejected push or merge conflict between two agents writing one shared repository was not found. The launch blog post returned HTTP 403: [Letta Context Repositories](https://www.letta.com/blog/context-repositories/).

## 3. Entity identity: deduplication, resolution, merging, undo, aliases

### Takeaway
Entity identity is decided by an LLM (Graphiti), by name or title string (GraphRAG, LightRAG), by embedding match (Mem0), or left unmerged and bridged by similarity edges (HippoRAG 2). No surveyed system documents merge-as-redirect, an alias table, or a reversible merge; LightRAG explicitly states that merged source entities disappear, and reviewers of Graphiti list un-merging as an open question.

### Cited Findings

Zep / Graphiti
- Resolution: each entity name is embedded and matched by cosine similarity plus a separate full-text search over names and summaries; candidates and episode context go to an LLM resolution prompt. "When the system identifies a duplicate entity, it generates an updated name and summary." The paper does not say whether a merge can be reversed. Fetched. — [arXiv 2501.13956 HTML](https://arxiv.org/html/2501.13956)
- Newer options: `identity_properties` matches entities by attributes extracted before node resolution (Neo4j and FalkorDB); dedupe can be routed to external decision models, in which case "Graphiti sends dedupe prompt content" to the third-party host. Fetched. — [getzep/graphiti README](https://github.com/getzep/graphiti)
- Independent review: reversibility is not described; splitting entities after a bad merge is listed as an open question; "LLM entity resolution can merge distinct real-world entities, and the error spreads to neighboring facts." Fetched; secondary. — [Agent Memory Atlas: Graphiti](https://neoneye.github.io/agent-memory-atlas/systems/graphiti/)
- "Merged entities keep the episode associations from both sides." Fetched. — [How Zep tracks provenance in agent memory](https://www.getzep.com/blog/how-zep-tracks-provenance-in-agent-memory/)

Mem0
- Platform graph: "Each distinct entity is stored once and embedded, so entities that refer to the same thing can be matched even when they are phrased differently." The matching method is not described. Relations are not typed: Graph Memory "does not assign typed, labeled relationships between entities"; connections are "inferred from co-occurrence rather than declared." Fetched. — [Mem0 Platform Graph Memory](https://docs.mem0.ai/platform/features/graph-memory)
- Open source: entity extraction feeds a parallel `{collection}_entities` collection used only as a ranking signal; without the spaCy extra there is no entity matching. Fetched. — [Mem0 OSS migration guide](https://docs.mem0.ai/migration/api-changes)

Microsoft GraphRAG
- During `update`, `_group_and_resolve_entities` does a group-by on `title` that resolves in favour of the existing entity id; a 2026-09-03 issue reports this leaves `update_communities` with dangling `entity_ids`/`relationship_ids`, compounding over repeated updates. Search summary. — [graphrag issue #2540](https://github.com/microsoft/graphrag/issues/2540)
- The entity table's identity fields are `id` (generated UUID), `human_readable_id` (per-run counter) and `title`. No alias field. Fetched. — [GraphRAG outputs](https://microsoft.github.io/graphrag/index/outputs/)

LightRAG
- Extraction output is keyed by entity name, and Neo4j/Memgraph enforce uniqueness on an `entity_id` property per workspace label. Fetched. — [LightRAG ProgramingWithCore.md](https://github.com/HKUDS/LightRAG/blob/main/docs/ProgramingWithCore.md)
- Manual `merge_entities` exists: after a merge the target holds every relationship the sources had "and the sources themselves disappear." `delete_by_entity`, merge sources and `edit_entity` renames match the exact stored name; a single normalization scheme covers extracted and created names. Search summary of the official doc. — [LightRAG ProgramingWithCore.md](https://github.com/HKUDS/LightRAG/blob/main/docs/ProgramingWithCore.md)
- After a rename or merge, deletion "does not guarantee exact per-document removal"; "Moved objects can keep a deleted document's text." Objects that no surviving record names are kept "because absence is also what renames and merges leave behind." Fetched. — [LightRAG PurgeRecoveryContract.md](https://github.com/HKUDS/LightRAG/blob/main/docs/design/PurgeRecoveryContract.md)

HippoRAG 2
- Phrase nodes come from LLM OpenIE triples; "synonym edges" connect phrase pairs whose embedding similarity exceeds a threshold (0.8). The paper does not explicitly say whether identical phrase strings are merged. Fetched. — [arXiv 2502.14802 HTML](https://arxiv.org/html/2502.14802)

Cognee
- The configuration overview has no settings for entity resolution, deduplication or ontology. Fetched. — [Cognee setup configuration overview](https://docs.cognee.ai/setup-configuration/overview)
- On deletion, "A node owned by the removed document but referenced by another in-scope document is preserved", which implies nodes are shared across documents. Fetched. — [Cognee forget()](https://docs.cognee.ai/core-concepts/main-operations/forget)

A-MEM
- A third-party analysis flags that A-MEM's "evolution" step rewrites older notes with no version history and that LLM-made links may be hallucinated; it recommends versioned supersede chains with provenance instead. Search summary. — [A-MEM analysis](https://github.com/lhl/agentic-memory/blob/main/ANALYSIS-arxiv-2502.12110-a-mem.md)

### Inferences
- R3 (stable ids, aliases, merge-as-redirect, reversible merges) is not documented by any surveyed system. In all of them a merge is destructive or its reversal is undocumented.
- HippoRAG 2's synonym edges are the one non-destructive identity mechanism found: entities are linked rather than merged, so nothing has to be undone, at the cost of having no canonical entity.
- LightRAG's own design notes concede that manual merges and renames degrade later deletion precision, which is direct evidence that identity changes and source erasure interact badly when identity is the name string.

### Gaps
- Cognee's entity resolution method was not found in the pages read.
- Whether Zep Cloud exposes any manual merge or split operation was not found.
- LightRAG REST endpoint paths for merge/edit and any WebUI merge feature were not confirmed.

## 4. Source change handling: incremental update, invalidation, and precision of "what is affected"

### Takeaway
Systems handle a changed world in two different ways, and neither matches R4. Conversation-memory systems (Zep) invalidate facts when a newer statement contradicts them, judged by an LLM; document-graph systems (LightRAG, Cognee, GraphRAG, HippoRAG) treat a changed document as delete-and-reinsert or chunk replacement. None documents versioned sources where a new representation flags the blocks whose recorded citations no longer match exactly.

### Cited Findings

Zep / Graphiti
- Bi-temporal model: `t_valid`/`t_invalid` on timeline T (when the fact held true) and `t'_created`/`t'_expired` on transaction timeline T'. An LLM compares new edges against semantically related existing edges; for temporally overlapping contradictions the existing edge's `t_invalid` is set to the new edge's `t_valid`. Fetched. — [arXiv 2501.13956 HTML](https://arxiv.org/html/2501.13956)
- README: "When information changes, old facts are invalidated — not deleted." Fetched. — [getzep/graphiti README](https://github.com/getzep/graphiti)
- `add_episode_bulk()` omits some invalidation and date extraction and so does not have the same temporal semantics as `add_episode()`. Accuracy of invalidation is unmeasured: an open question is how often it closes the wrong fact. Fetched; secondary. — [Agent Memory Atlas: Graphiti](https://neoneye.github.io/agent-memory-atlas/systems/graphiti/)
- Communities use label propagation with incremental assignment; "periodic community refreshes remain necessary." Fetched. — [arXiv 2501.13956 HTML](https://arxiv.org/html/2501.13956)
- Deleting an episode removes edges and nodes only if no other episode supports them; "Deleting an episode does not regenerate the names or summaries of nodes shared with other episodes"; "If an episode invalidates a fact, and the episode is deleted, the fact will remain marked as invalidated." Fetched. — [Zep: Deleting data from the graph (v4)](https://help.getzep.com/v4/deleting-data-from-the-graph)
- Under object-level retention (a separate, policy-driven path), a shared derived object survives and Zep "rebuilds its summary from the remaining episodes." Fetched. — [Zep context retention (v4)](https://help.getzep.com/v4/context-retention)

Mem0
- Open-source `add()` now returns only ADD events; UPDATE and DELETE events were removed; changed facts are stored alongside old ones and ranking is expected to surface the current one. Fetched. — [Mem0 OSS migration guide](https://docs.mem0.ai/migration/api-changes)
- Earlier graph memory used hard `DELETE` on relationship edges, contradicting the paper's statement that outdated relationships are marked invalid; importing historical records could overwrite current facts. Issue opened 2026-03-02 against mem0ai 1.0.4, closed as completed 2026-03-21 via PR #4188. Graph memory was subsequently removed from the open-source SDK. Fetched. — [mem0 issue #4187](https://github.com/mem0ai/mem0/issues/4187); [Mem0 OSS migration guide](https://docs.mem0.ai/migration/api-changes)

Cognee
- Incremental `update()` replaces chunks and records this in the ledger (reason `chunks_replaced`) with a per-node-row content-hash snapshot; drift checks are exposed as `cognee-cli provenance drift` and `GET /api/v1/provenance/drift`. Known issue in the PR discussion: stale chunk snapshots are not refreshed. Documents without a completed cognify run cannot serve as an incremental baseline. Search summary. — [cognee PR #5350](https://github.com/topoteretes/cognee/pull/5350)
- Conflict review keeps outdated facts in the graph and labels them, for example `[superseded; as of 2025-03-01]`; it runs in every `improve()` by default (opt-in in 1.6.5 and earlier). Fetched. — [Cognee memory versioning and history](https://docs.cognee.ai/core-concepts/further-concepts/memory-versioning)

Microsoft GraphRAG
- `graphrag update`: "Update an existing knowledge graph index", saving the new index to an `update_output` folder; methods include `standard-update` and `fast-update`. The page does not say how changes are detected. Fetched. — [GraphRAG CLI](https://microsoft.github.io/graphrag/cli/)
- Open issue (opened 2026-10-05, GraphRAG 3.2.0, status open, no maintainer reply): `update` computes removed documents but never uses them; removed documents "stay indexed and retrievable", and backups under `update_output/<timestamp>/previous/` and LLM cache entries keep the removed content. The only proposed patch adds a warning. Fetched. — [graphrag issue #2590](https://github.com/microsoft/graphrag/issues/2590)
- Delta detection in `incremental_index.py` compares unique document titles between the stored documents table and the input dataset. Search summary. — [graphrag incremental_index.py](https://github.com/microsoft/graphrag/blob/main/packages/graphrag/graphrag/index/update/incremental_index.py)
- No 2026 release note (v3.0.5 through v3.3.0) mentions incremental indexing or document deletion. Fetched. — [GraphRAG releases](https://github.com/microsoft/graphrag/releases)

LightRAG
- Document deletion "with automatic KG regeneration" was added 2025-08; "the system can use the LLM cache created during indexing to quickly rebuild the affected entities and relationships." Fetched. — [HKUDS/LightRAG README](https://github.com/HKUDS/LightRAG)
- On deletion, entities and relations that other documents still support are rebuilt from surviving chunks using cached extraction rows; chunks without a usable cached row are re-extracted. Not guaranteed: "Name drift can leave a surviving document with fewer facts than before"; "Kept objects can retain deleted-document text in their descriptions." Stated priority: "Losing data outranks retaining an object that could have been deleted." Fetched. — [LightRAG PurgeRecoveryContract.md](https://github.com/HKUDS/LightRAG/blob/main/docs/design/PurgeRecoveryContract.md)
- A chunk-level add/delete/modify PR (#4054) was unmerged, with the maintainer noting on 2026-11-24 heavy conflicts with main. Editing a document is delete followed by re-insert. Search summary. — [LightRAG PR #4054](https://github.com/HKUDS/LightRAG/pull/4054)

HippoRAG 2
- The paper "does not discuss document updates, deletions, or contradictory facts"; its only dynamic-corpus experiment incrementally adds segments. Fetched. — [arXiv 2502.14802 HTML](https://arxiv.org/html/2502.14802)
- The repository has an MCP `index` tool ("Passages already in the index are skipped") and a `delete` tool by exact text or `source_id`; an index whose identity (endpoint, model, components) no longer matches must be rebuilt into a fresh directory. Fetched. — [OSU-NLP-Group/HippoRAG](https://github.com/OSU-NLP-Group/HippoRAG)

Research
- PolyGraph paper: "Deployed pipelines delete only directly extracted facts"; on its corpus this cuts contaminated queries from 32.2% to 28.0% under a real retraction and changes nothing under predicate revocation. Rebuilding is not a repair: two builds of the same 300-document corpus differ in 29,475 artifacts, about five times the 6,248 changed by removing 61 retracted documents. With per-sentence receipts, cleanup keeps 33 of 35 touched summaries and cuts contaminated queries to 0.4% and 0.8%. Fetched (abstract page). — [arXiv 2610.17719](https://arxiv.org/abs/2610.17719)

### Inferences
- R4 (versioned sources; notify writers of blocks whose cited passages no longer match exactly) is not provided by any surveyed product. The unit of change is the whole document or the chunk, and the response is rebuild or re-extract, not "flag the dependent claims."
- Graphiti's invalidation answers a different question from R4: "has a later statement contradicted this fact?" rather than "did the text this fact cites change?"
- Cognee's chunk content-hash snapshots and drift endpoint are the closest product feature to source-version tracking; they detect that a source drifted but the pages read do not show identification of the exact dependent derived content.
- The PolyGraph numbers are the strongest public evidence that precise dependency tracking matters: re-running an LLM pipeline changes about five times more artifacts than the retraction itself would.

### Gaps
- No public measurement of Graphiti's invalidation precision was found.
- Whether Zep Cloud ingests document updates as new versions of the same source was not found.
- GraphRAG's planned `graphrag.append` command is mentioned only in a third-party arXiv paper per a search summary ([arXiv 2606.06003](https://arxiv.org/pdf/2606.06003v1)); not confirmed with Microsoft.

## 5. History and audit: time travel, valid-time vs transaction-time, who-changed-what, deletion and cascade

### Takeaway
Fact-level bi-temporality (Zep) and per-item version histories (Anthropic memory stores, Mem0, Cognee's opt-in ledger, Letta's git log) exist, but no surveyed product documents reading the whole knowledge base "as of" a past state together with an erasure that provably cascades through derived summaries. Automatic deletion of derived summaries falls outside R5. TuskDB reports which blocks cited the erased source. Applications decide which pages to change and which versions to redact. Among the systems surveyed, deletion cascades are reference-counted at best, and several vendors' own docs state that summaries, caches or snapshots keep deleted content.

### Cited Findings

Zep / Graphiti
- Valid time and transaction time are both stored on edges (see section 4). T' is described as used "for auditing." Fetched. — [arXiv 2501.13956 HTML](https://arxiv.org/html/2501.13956)
- Independent review: no mutation audit log in Graphiti; invalidated edges are retained. Open question: "can source episodes be deleted for privacy without leaving unsupported derived edges?" Fetched; secondary. — [Agent Memory Atlas: Graphiti](https://neoneye.github.io/agent-memory-atlas/systems/graphiti/)
- Zep Cloud deletes are asynchronous tasks. Episode deletion is reference-counted (see section 4). User deletion removes threads, messages and the user graph. Fetched. — [Zep: Deleting data from the graph (v4)](https://help.getzep.com/v4/deleting-data-from-the-graph)
- Snapshot versions: after an episode or thread delete, "earlier snapshot versions keep the data until 150 newer versions replace them"; "A graph that has no new changes keeps its earlier versions with no time limit." "No API, SDK, or dashboard operation reads these copies." Fetched. — [Zep context retention (v4)](https://help.getzep.com/v4/context-retention)
- Audit: "Zep records each create, update, delete, attach, and detach operation as an audit event"; audit events "do not contain the deleted data"; kept 30 days in the dashboard and 1 year in archive (7 years for HIPAA accounts). Fetched. — [Zep context retention (v4)](https://help.getzep.com/v4/context-retention)
- A third-party write-up says Zep audit logs exclude application API/SDK calls. Search summary; conflicts in part with the ABAC page, which says runtime decisions are recorded on each API log record. — [The Context Fabric (Substack)](https://thecontextfabric.substack.com/p/how-todays-tools-share-context-and); compare [Zep agent access](https://help.getzep.com/attribute-based-access-control)
- Zep's founder, on erasure: `remove_episode` "covers propagation only, not the full erasure process"; surrounding "request handling, verification, and audit still has to exist." Fetched. — [How Zep tracks provenance in agent memory](https://www.getzep.com/blog/how-zep-tracks-provenance-in-agent-memory/)
- Open-source `remove_episode`: an open issue reports a deleted fact remaining in a surviving entity's summary (#1837), and cascade scope limited to edges whose first provenance entry is the removed episode (#1489). Search summary. — [graphiti issue #1837](https://github.com/getzep/graphiti/issues/1837); [graphiti issue #1489](https://github.com/getzep/graphiti/issues/1489)

Mem0
- Per-memory history: `GET /v1/memories/{memory_id}/history/` returns entries with `event` (ADD, UPDATE, DELETE), `old_memory`, `new_memory`, `input` messages, `user_id`, `agent_id`, `app_id`, timestamps. There is no explicit actor field. Fetched. — [Mem0 Memory History API](https://docs.mem0.ai/api-reference/memory/history-memory)
- A March 2026 PR fixed missing timestamps on DELETE history entries in the open-source SQLite history. Search summary. — [mem0 PR #4492](https://github.com/mem0ai/mem0/pull/4492)

Letta
- MemFS history is git history; the web app shows "Git commit history and diffs." Rollback procedure is not documented on the pages read. Storage caps count "the files in each branch or tag's latest snapshot, not Git history." Fetched. — [Letta memory and dreaming](https://docs.letta.com/configuration/memory)
- Legacy memory blocks page does not cover block history or versioning. Fetched. — [Letta memory blocks (V1 SDK, legacy)](https://docs.letta.com/v1-sdk/memory/memory-blocks)

Cognee
- Opt-in ledger (`PROVENANCE_TRACKING=true`): "append-only, hash-chained ledger"; `verify_chain()` checks that no row was edited or removed; `revision_history()` returns versions with `version`, `valid_from`, `valid_until`, `recorded_at`; rows record acting user id and pipeline run. Fetched. — [Cognee memory versioning and history](https://docs.cognee.ai/core-concepts/further-concepts/memory-versioning)
- Limits stated by the same page: "Cognee does not keep old copies of nodes or documents, so to roll back to an earlier state, export a snapshot first"; "There is no \"as of\" filter"; "There is no soft delete"; `improve()` stages add no ledger rows; direct `add_data_points()` records nothing; a node's `version` counter "tells you the node changed, not what it was before." Fetched. — [Cognee memory versioning and history](https://docs.cognee.ai/core-concepts/further-concepts/memory-versioning)
- `forget()` scopes: single item, dataset, everything, and `memory_only`. Single-item delete removes the item's graph nodes, edges and embeddings except shared nodes still referenced by other documents, plus session turns built on removed elements, feedback referencing them and lessons distilled from them. Fetched. — [Cognee forget()](https://docs.cognee.ai/core-concepts/main-operations/forget)
- Erasure caveats: LanceDB keeps deleted rows in fragments until compaction and the embedded graph file has no user-facing compaction; with the ledger on, "deleted items are tombstoned rather than removed"; pipeline-run activity, logs, telemetry and backups are not removed; session-cache cleanup is best-effort, so "status: success" does not guarantee every cached entry was removed. Fetched. — [Cognee forget()](https://docs.cognee.ai/core-concepts/main-operations/forget)
- An independent review warns that deployment-wide erasure remains unproven by the documented dataset-scoped deletion. Search summary. — [Open Source AI Review](https://www.opensourceaireview.com/blog/gdpr-compliant-eu-hosted-ai-memory-platforms-2026)

Microsoft GraphRAG
- No history, time-travel or audit facility is described on the outputs or CLI pages; the output tables carry no version field. Fetched. — [GraphRAG outputs](https://microsoft.github.io/graphrag/index/outputs/)
- Deletion is not implemented in `update` (issue #2590, section 4); the reporter notes that operators removing documents for data-erasure requests "may wrongly believe the content is gone." Fetched. — [graphrag issue #2590](https://github.com/microsoft/graphrag/issues/2590)

LightRAG
- Deletion is journaled per document (section 2) but there is no history or time travel described; answer caching is keyed by a corpus version so stale answers are not served. Deletion explicitly prefers over-retention. Fetched. — [LightRAG PurgeRecoveryContract.md](https://github.com/HKUDS/LightRAG/blob/main/docs/design/PurgeRecoveryContract.md)

HippoRAG
- `delete` by passage text or `source_id` exists; no history or audit feature is described. Fetched. — [OSU-NLP-Group/HippoRAG](https://github.com/OSU-NLP-Group/HippoRAG)

Newer entrants
- Anthropic memory stores (beta): "Every mutation to a memory creates an immutable memory version (`memver_...`). Use the version endpoints to audit who changed what and when, to inspect or restore a prior snapshot, and to scrub sensitive content out of history with redact." "Deleting a memory doesn't delete its versions, so the audit trail also covers deleted memories." Each version is kept 30 days, with recent versions of a live memory always kept. "There is no dedicated restore endpoint." Redact "scrubs content out of a historical version while preserving the audit trail." Limits: 100 kB per memory, 10,000 memories per store, 8 stores per session. Fetched. — [Anthropic: Using agent memory](https://platform.claude.com/docs/en/managed-agents/memory)
- MemOS papers describe a MemGovernance module with lifecycle policies and audit trails, and "version lineage" metadata; versioning mechanics are not detailed in what surfaced. Search summary. — [arXiv 2507.03724](https://arxiv.org/abs/2507.03724)
- HEAMS (submitted 2026-11-15) evaluates memory systems on performance, efficiency, security, privacy and user sovereignty and concludes that strong performance scores may coexist with poor privacy, user-sovereignty and security scores. Fetched (abstract page). — [arXiv 2611.20144](https://arxiv.org/abs/2611.20144)

### Inferences
- R5's three parts are each partially covered somewhere, but never together: Zep has valid-time and transaction-time on facts but no user-readable past graph state; Anthropic memory stores have immutable per-file versions with actor attribution and redaction but a 30-day retention default and no concept of citing blocks; Cognee has a tamper-evident ledger but explicitly no time travel and no rollback.
- Erasure with a guaranteed cascade into derived text is the weakest area across the field. Zep, LightRAG and Cognee all document cases where summaries, descriptions, caches or older snapshots retain deleted content, and GraphRAG does not delete at all on update.
- The redact-while-keeping-audit pattern (Anthropic) and tombstone-in-ledger pattern (Cognee) are existing precedents for reconciling audit history with erasure.

### Gaps
- Whether Zep Cloud lets a customer query the graph as of a past transaction time (beyond per-edge timestamps) was not found; the retention page implies snapshots are internal only.
- Mem0 Platform deletion cascade into the entity graph is not documented in the pages read.
- Letta's rollback workflow and any audit of which agent or user made a commit in shared repositories were not found.

## 6. Access control and multi-tenancy on graph and vector results

### Takeaway
Zep Cloud (Enterprise) is the only surveyed product documenting access control that propagates from sources to derived objects and filters search results per reader, with fail-closed semantics for mixed-source objects. Cognee isolates by dataset using separate physical stores; the open-source libraries (Graphiti, LightRAG, GraphRAG, HippoRAG) leave authorization to the caller.

### Cited Findings

Zep / Graphiti
- Zep ABAC (attribute layer) "filters search, list, and read results by the source metadata of each object." Nodes, edges, communities and summaries inherit metadata; each object carries "the combined metadata of all the episodes that contributed to it." An object matches only when its effective value set equals the rule's required values: "Equality fails closed in that case to avoid returning data from an uncovered source." Subset matching is opt-in. Fetched. — [Zep agent access](https://help.getzep.com/attribute-based-access-control)
- Semantics: deny takes precedence; a deny with attributes removes matching objects from a permitted read; single-object reads return 404. Modes `off`, `report_only`, `enforce`. Principals are API keys (role `default_allow` or `default_deny`) and UserGroups for MCP users. "Available to Enterprise Plan customers only." Attribute filtering applies only to reads; writes are governed at the action layer. Fetched. — [Zep agent access](https://help.getzep.com/attribute-based-access-control)
- Stated limitations: without any ABAC policies a key has full read and write access; "Edges can stay visible while an endpoint node is hidden" (the node's name, labels and summary are then omitted). Fetched. — [Zep agent access](https://help.getzep.com/attribute-based-access-control)
- For facts with multiple parent values (mixed trust), the choice of "any" or "all" is left to the application. Fetched. — [How Zep tracks provenance in agent memory](https://www.getzep.com/blog/how-zep-tracks-provenance-in-agent-memory/)
- Open-source Graphiti: "you build the service around it: ingestion, tenancy, access control, and operations." For the reference servers: "Any caller can read, change, or delete data in any `group_id`" and they have "no authentication, no authorization, and no prompt-injection protection." Fetched. — [getzep/graphiti README](https://github.com/getzep/graphiti)
- `group_id` is a caller-chosen filter; `Graphiti.search(group_ids=None)` applies no group predicate and searches all groups. Fetched; secondary. — [Agent Memory Atlas: Graphiti](https://neoneye.github.io/agent-memory-atlas/systems/graphiti/)

Cognee
- Principals are users, tenants and roles; four permissions (read, write, delete, share) "apply to datasets only." Effective permissions are computed on demand from ACL entries. Fetched. — [Cognee permissions overview](https://docs.cognee.ai/core-concepts/multi-user-mode/permissions-system/overview)
- With `ENABLE_BACKEND_ACCESS_CONTROL=true`, isolation is physical: each dataset gets its own graph file and its own LanceDB vector database under a per-user directory. The page does not describe per-result filtering within a dataset. Fetched. — [Cognee permissions overview](https://docs.cognee.ai/core-concepts/multi-user-mode/permissions-system/overview)
- Ledger reads need read access to the row's dataset; reading the whole ledger is superuser-only. Fetched. — [Cognee memory versioning and history](https://docs.cognee.ai/core-concepts/further-concepts/memory-versioning)

Mem0
- Platform: memories stay inside the organization/project scope of members; member roles are managed via `client.project.get_members()`, `add_member()`, `update_member()`. Open source has no org/project concept. Search summary. — [Mem0 organizations and projects](https://docs.mem0.ai/api-reference/organizations-projects); [Mem0 platform vs OSS](https://docs.mem0.ai/platform/platform-vs-oss)
- Memories are scoped by `user_id`, `agent_id`, `app_id`, `run_id` passed as filters; search and `get_all()` require these inside `filters`. Fetched. — [Mem0 OSS migration guide](https://docs.mem0.ai/migration/api-changes)

Letta
- Legacy blocks can be set `read_only` so "the agent cannot update the block." Fetched. — [Letta memory blocks (V1 SDK, legacy)](https://docs.letta.com/v1-sdk/memory/memory-blocks)
- The shared memory page does not mention read-only versus read-write access to shared repositories. Fetched. — [Letta shared memory](https://docs.letta.com/concepts/shared-memory)

LightRAG
- "The `workspace` parameter ensures data isolation between different LightRAG instances." The `doc_ids` query filter is explicitly not a boundary: "The filter is a relevance setting, not access control." Fetched. — [LightRAG ProgramingWithCore.md](https://github.com/HKUDS/LightRAG/blob/main/docs/ProgramingWithCore.md)
- The API server "ships with authentication off"; options are `LIGHTRAG_API_KEY` or `AUTH_ACCOUNTS` with `TOKEN_SECRET`; hiding the admin UI "is a UX split, not a security boundary." Fetched. — [HKUDS/LightRAG README](https://github.com/HKUDS/LightRAG)

Microsoft GraphRAG
- No 2026 release note mentions access control. Fetched. — [GraphRAG releases](https://github.com/microsoft/graphrag/releases)

HippoRAG
- "The HTTP server has no authentication"; a `--read_only` flag disables `index` and `delete`. Fetched. — [OSU-NLP-Group/HippoRAG](https://github.com/OSU-NLP-Group/HippoRAG)

Newer entrants
- Anthropic memory stores are workspace-scoped; each attach is `read_write` (default) or `read_only`, "enforced at the filesystem level." The doc warns that with `read_write`, "a successful prompt injection could write malicious content into the store. Later sessions then read that content as trusted memory." Fetched. — [Anthropic: Using agent memory](https://platform.claude.com/docs/en/managed-agents/memory)
- LangMem scopes memories by namespace tuples such as `("memories", "{user_id}")` resolved at call time. Search summary. — [LangMem conceptual guide](https://github.com/langchain-ai/langmem/blob/main/docs/docs/concepts/conceptual_guide.md)
- MemOS papers describe per-unit read/write/share scope and sensitivity labels; implementation status unconfirmed. Search summary. — [arXiv 2507.03724](https://arxiv.org/abs/2507.03724)

### Inferences
- Access control on derived data is not novel in concept: Zep's 2026 ABAC already propagates source labels to nodes, edges, communities and summaries, filters search results per reader, and fails closed for mixed-source objects. It is proprietary, Enterprise-only, read-side only at the attribute layer, and documents a leak-shaped edge case (visible edge with a hidden endpoint).
- No surveyed source addresses filtering of aggregate signals such as counts, or states how vector-search candidates are filtered before ranking; Zep's page speaks of search, list and read results generally.
- Outside Zep and Cognee, "multi-tenancy" means a namespace string the caller is trusted to pass.

### Gaps
- How Zep evaluates policies against historical snapshot versions was not found.
- Whether Zep's filtering happens before or after vector top-k retrieval (which affects result counts and leakage through ranking) is not documented in the pages read.
- Mem0 Platform's full role table was not read.

## 7. Storage backends and interfaces

### Takeaway
The field is split between graph-database-backed engines (Graphiti on Neo4j/FalkorDB/Neptune), multi-backend document-graph frameworks with embedded defaults (Cognee, LightRAG, HippoRAG, GraphRAG), and plain file systems under git or a managed store (Letta MemFS, Anthropic). Embedded, no-server defaults and MCP servers have become standard by late 2026.

### Cited Findings
- Graphiti: Neo4j 5.26, FalkorDB 1.1.2, Amazon Neptune (with OpenSearch Serverless for full-text), and an embedded backend described as "embedded, Python 3.11+, no server." "Graphiti uses semantic versioning starting with 1.0.0"; the final 0.x line, 0.32.x, receives security patches only. Reference MCP server supports FalkorDB (default) or Neo4j. Custom entity and edge types via Pydantic models. Fetched. — [getzep/graphiti README](https://github.com/getzep/graphiti)
- A DEV post dates Graphiti v1.0.1 to 2026-12-17. Search summary; not confirmed on the README, whose Releases section showed no version. — [DEV: temporal knowledge graph libraries 2026](https://dev.to/kapilanspec/best-temporal-knowledge-graph-libraries-in-2026-7-options-compared-3hmb)
- Mem0 open source: vector stores (for example Qdrant, Upstash) plus an entity collection; external graph drivers (`graph_store`) were removed and graph memory is Platform-only. Third-party write-up dates this to v2.0.0 on 2026-04-16 (not in the official guide). Fetched for the change; search summary for the date. — [Mem0 OSS migration guide](https://docs.mem0.ai/migration/api-changes)
- Letta: MemFS is Markdown files with YAML frontmatter in a git repository at `$MEMORY_DIR`; root files load into the system prompt every turn; directories with their own `MEMORY.md` index stay out of context until needed; cloud agents push to a hosted repository. Storage caps 5 MiB (Free) and 50 MiB (Pro) per memory repository. Fetched. — [Letta MemFS](https://docs.letta.com/concepts/memfs); [Letta memory and dreaming](https://docs.letta.com/configuration/memory)
- Letta's MemFS originates from "Context Repositories" (February 2026); a MemFS v2 layout arrived in Letta Code 0.34.5 (2026-10-08). Search summary. — [Letta Code memory guide (Meshnote)](https://meshnote.io/blog/letta-code-memory)
- Cognee: relational SQLite (default), Postgres, Turso; vector LanceDB (default), PGVector, Turso, community adapters (ChromaDB, Qdrant, Redis, FalkorDB, Neptune Analytics); graph Ladybug (default), Neo4j, community Neptune and Memgraph; `kuzu` is a legacy alias. Fetched. — [Cognee setup configuration overview](https://docs.cognee.ai/setup-configuration/overview)
- GraphRAG: output tables (parquet), with 2026 releases adding a native Cosmos DB table provider (v3.1.0, 28 May), a parquet input reader (3.0.9), a new cache implementation (v3.2.0, 24 Sep) and a SQLite performance fix (v3.3.0, 08 Oct). Fetched; the releases page omits the year, and a third-party article dates 3.3.0 to 2026-10-08. — [GraphRAG releases](https://github.com/microsoft/graphrag/releases)
- LightRAG: four storage types (KV, vector, graph, doc status); defaults are JSON/NanoVectorDB/NetworkX files; production options include PostgreSQL (recommended, covers all four), MongoDB, Milvus, Qdrant, Neo4j, Memgraph; OpenSearch added 2026-03 and already marked deprecated for removal in LightRAG 2.0. RAG-Anything multimodal parsing merged 2026-05. Fetched. — [HKUDS/LightRAG README](https://github.com/HKUDS/LightRAG)
- HippoRAG: local Parquet embedding files by default; optional Qdrant, ChromaDB or Milvus; version 2.0.0a5 introduced `index_manifest.json` index identity; MCP server with `retrieve`, `rag_qa`, `index`, `delete`, `index_stats` over stdio or Streamable HTTP. Fetched. — [OSU-NLP-Group/HippoRAG](https://github.com/OSU-NLP-Group/HippoRAG)
- Anthropic memory tool: six client-implemented commands (`view`, `create`, `str_replace`, `insert`, `delete`, `rename`) over a `/memories` prefix the application maps to any storage; status stable, no beta header. Fetched. — [Anthropic memory tool](https://platform.claude.com/docs/en/agents-and-tools/tool-use/memory-tool)
- Anthropic memory stores: a "workspace-scoped collection of text documents" mounted in the session sandbox under `/mnt/memory/`; beta header `agent-memory-2026-07-22`. Fetched. — [Anthropic: Using agent memory](https://platform.claude.com/docs/en/managed-agents/memory)
- LangMem: `InMemoryStore` for development and `PostgresStore` for production via the LangGraph store. Search summary. — [LangMem conceptual guide](https://github.com/langchain-ai/langmem/blob/main/docs/docs/concepts/conceptual_guide.md)

### Inferences
- Embedded, zero-server defaults are now the norm (Cognee SQLite + LanceDB + Ladybug; LightRAG JSON files; HippoRAG Parquet; Graphiti's embedded backend; GraphRAG SQLite/parquet). A substrate that requires a database server by default would be out of step with how these systems are adopted; Postgres appears as the recommended production option (LightRAG, Cognee, LangMem) rather than the default.
- File-system-shaped memory (Letta MemFS, Anthropic memory tool and stores) is the dominant 2026 interface for agent-maintained knowledge, and both vendors expose it through ordinary file tools rather than a graph API.
- Because the surveyed systems are pluggable over KV, vector, graph and relational stores, they could in principle sit on top of a separate substrate as writers; none of them documents a storage-layer contract for span citations or atomic multi-document commits that such a substrate would have to honour.

### Gaps
- Zep Cloud's internal storage engine is not documented in the pages read.
- Exact current version numbers for Mem0, Cognee and Letta as of December 2026 were not confirmed from primary release pages.

## 8. Published benchmarks, known limitations and public criticism

### Takeaway
Benchmark numbers in this field measure answer accuracy on conversational recall (LoCoMo, LongMemEval, DMR) or multi-hop QA, are mostly self-reported, and are widely disputed; none measures citation correctness, concurrent-write safety, merge reversibility, staleness detection or erasure completeness. The first benchmarks and papers touching those properties appeared only in late 2026.

### Cited Findings

Reported scores
- Zep paper: DMR 94.8% vs MemGPT 93.4% (gpt-4-turbo; full-conversation baseline 94.4%). LongMemEval: gpt-4o-mini 55.4% full-context to 63.8% with Zep; gpt-4o 60.2% to 71.2%; latency 31.3 s to 3.20 s and 28.9 s to 2.58 s. Zep scored lower than baseline on single-session-assistant questions (94.6% to 80.4% with gpt-4o). The paper itself calls DMR small: "Each conversation contains only 60 messages, easily fitting within current LLM context windows." Fetched. — [arXiv 2501.13956 HTML](https://arxiv.org/html/2501.13956)
- Mem0 paper (2025-04-28): 26% relative improvement over OpenAI memory on LoCoMo LLM-as-judge, about 91% lower p95 latency and over 90% token savings versus full context. Fetched (abstract page). — [arXiv 2504.19413](https://arxiv.org/abs/2504.19413)
- Mem0 new algorithm (2026): LoCoMo 71.4 to 91.6 and LongMemEval 67.8 to 93.4, self-reported. Fetched. — [Mem0 OSS migration guide](https://docs.mem0.ai/migration/api-changes)
- Other self-reported 2026 figures: Zep Cloud 94.7% LoCoMo; Mem0 92.5 LoCoMo and 94.4 LongMemEval in its 2026 report (differs from the 91.6/93.4 above). Search summary. — [Mem0: State of AI agent memory 2026](https://mem0.ai/blog/state-of-ai-agent-memory-2026)
- HippoRAG 2 (ICML 2025) F1 vs NV-Embed-v2: MuSiQue 48.6 vs 45.7; 2Wiki 71.0 vs 61.5; HotpotQA 75.5 vs 75.3; NQ 63.3 vs 61.9; PopQA 56.2 vs 55.7; NarrativeQA 25.9 vs 25.7. Cost: 1.2 s vs 0.3 s per query and 9.9 GB vs 1.7 GB GPU memory. Fetched. — [arXiv 2502.14802 HTML](https://arxiv.org/html/2502.14802)

Criticism of the benchmarks
- An audit attributed to Penfield Labs (2026) found 99 score-corrupting errors in 1,540 non-adversarial LoCoMo questions (6.4%), and that the standard GPT-4o-mini judge accepted 62.81% of intentionally wrong but topically adjacent answers. Reported by a secondary essay dated 2026-05-20. Fetched; secondary. — [The Benchmark Theatre (Dell Zhang)](https://essays.bloo-mind.ai/posts/2026-05-20-mem-eval/)
- Vendor dispute: Mem0's paper scored Zep at 65.99% on LoCoMo; Zep claimed 84%, later corrected to 75.14% ± 0.17; Mem0's CTO re-computed 58.44% ± 0.20. Letta reported 74.0% with a plain filesystem-plus-grep agent on GPT-4o-mini, above Mem0's reported 68.5%. Fetched; secondary. — [The Benchmark Theatre](https://essays.bloo-mind.ai/posts/2026-05-20-mem-eval/); primary Zep post surfaced via search: [Is Mem0 really SOTA in agent memory?](https://blog.getzep.com/lies-damn-lies-statistics-is-mem0-really-sota-in-agent-memory/)
- Reproducibility: EverMemOS claimed 92.32% on LoCoMo, a third-party reproduction reported 38.38%; MemPalace retracted 100% claims on 2026-04-07; 56% of adjacent-pair system comparisons on LoCoMo are statistically indistinguishable by Wilson intervals. Fetched; secondary. — [The Benchmark Theatre](https://essays.bloo-mind.ai/posts/2026-05-20-mem-eval/)
- MemoryBench (2025): across 20,000 cases, A-Mem, Mem0 and MemoryOS did not consistently beat a RAG baseline using all task context. Fetched; secondary. — [The Benchmark Theatre](https://essays.bloo-mind.ai/posts/2026-05-20-mem-eval/)
- An outside test put Mem0 open source at 32.4% on LongMemEval versus 93.4% self-reported for the managed platform; the post appears to come from a competing vendor and uses a retrieval metric. Search summary; low reliability. — [DEV: I benchmarked AI agent memory in 2026](https://dev.to/everest_an/-i-benchmarked-ai-agent-memory-in-2026-and-the-numbers-tell-a-different-story-than-the-marketing-2ae4)
- HEAMS (2026-11-15): no memory system leads every performance benchmark; performance and efficiency benchmarks alone cannot show how well a memory system meets its responsibilities. Fetched (abstract page). — [arXiv 2611.20144](https://arxiv.org/abs/2611.20144)

Known limitations stated by the projects themselves
- Graphiti: "Very small models frequently emit JSON that doesn't match the requested schema"; concurrent mode "does not guarantee an equal graph." — [getzep/graphiti README](https://github.com/getzep/graphiti)
- Zep paper: "periodic community refreshes remain necessary"; single-session-assistant regressions "suggest further research and engineering work is needed." — [arXiv 2501.13956 HTML](https://arxiv.org/html/2501.13956)
- HippoRAG 2: "the precision of the triple filter has room for further improvement"; 18% of failed samples end with zero triples after filtering. — [arXiv 2502.14802 HTML](https://arxiv.org/html/2502.14802)
- LightRAG: default storage "not suitable for production"; changing the embedding model requires re-embedding everything. — [HKUDS/LightRAG README](https://github.com/HKUDS/LightRAG)
- Cognee: no time travel, no soft delete, ledger off by default (section 5). — [Cognee memory versioning and history](https://docs.cognee.ai/core-concepts/further-concepts/memory-versioning)

### Inferences

Cross-system overlap with R1–R5 and access control, derived from the findings in sections 1–7 ("partial" means a related but weaker mechanism is documented; "none found" means not documented in pages read):

| System | R1 Quote matched against a pinned source revision | R2 Concurrent writers, atomic multi-page commits and explicit conflicts | R3 Stable identity, aliases and reversible merges | R4 Direct citation impact | R5 History, audit, source erasure and version redaction | Access control on derived data |
|---|---|---|---|---|---|---|
| Zep Cloud / Graphiti | Partial: episode-level, unverified | Partial: ordered commit with LLM collision repair; open data-loss race | None found: LLM merge, no undo | Partial: LLM contradiction invalidation, bi-temporal; not source-version based | Partial: bi-temporal edges, audit events, reference-counted delete; summaries and snapshots can retain data | Yes in Zep Enterprise (ABAC with inherited metadata); none in open source |
| Mem0 | Partial: input messages in history | None found | Partial: embedded entity match; untyped | None: ADD-only, old and new coexist | Partial: per-memory history, no actor field | Partial: org/project membership and id filters |
| Letta (MemFS) | None found | Partial: git commits and worktrees; legacy blocks last-write-wins | None found (files, no entity layer) | None found | Partial: git history | Partial: read-only blocks; repo permissions undocumented |
| Cognee | Partial: edge-to-chunk evidence; content-hash ledger per item | None found; mixed-revision reads measured | None found | Partial: chunk replacement, drift check | Partial: opt-in hash-chained ledger, tombstones; no time travel or rollback | Partial: dataset-level ACL with physical isolation |
| GraphRAG | Partial: text-unit ids; claim `source_text` without offsets | None (batch indexer) | None: title group-by | None: update handles new titles only | None found | None found |
| LightRAG | Partial: chunk ids and file paths, truncated | None: one process per workspace; last-writer-wins version | None: name key; destructive manual merge | Partial: delete then re-insert with cache-based rebuild | Partial: journaled purge that prefers over-retention | None: workspace namespace, optional API key |
| HippoRAG 2 | Partial: passage nodes | None | Partial: non-destructive synonym edges | None in paper; add and delete tools in repo | None found | None |
| Anthropic memory stores | None (who-wrote-it only) | Partial: per-memory `content_sha256` precondition | Not applicable (files) | Not applicable | Partial: immutable versions with actor, redact, 30-day retention | Partial: per-store read-only or read-write |

- No surveyed system combines R1–R5. The individual ideas mostly have precedents: optimistic per-item preconditions (Anthropic), git-style multi-file commits (Letta), bi-temporal facts (Zep), hash-chained ledgers and tombstones (Cognee), redaction that preserves audit (Anthropic), and metadata-inherited access control on derived objects (Zep). What is not found anywhere in product documentation is span-level, machine-checked citation pinned to a source revision, reversible entity merges, and block-level notifications when a cited passage no longer matches exactly.
- Because public benchmarks do not measure R1–R5, a claim to be "state of the art" on these properties cannot currently be supported or refuted by LoCoMo, LongMemEval or DMR. The relevant comparison points are the late-2026 papers on cleanup faithfulness (PolyGraph), read consistency under concurrent writes (Read Boundaries), and holistic governance evaluation (HEAMS).
- The measured failures in existing systems (silent data loss in a Graphiti delete/add race, mixed-revision reads in Cognee, GraphRAG ignoring removed documents, flat provenance lists being wrong two-thirds of the time) are evidence that the problems targeted by R2, R4 and R5 are real at the layer below these systems, not only artifacts of their ingestion pipelines.
- The Letta filesystem result (a plain file-and-grep agent scoring 74.0% on LoCoMo against specialized memory stores) suggests retrieval accuracy on these benchmarks is not where a storage substrate would differentiate.

### Gaps
- No benchmark was found that scores citation precision at span level, merge reversibility, or erasure completeness across these named products. PolyGraph's abstract does not name which deployed pipelines it tested.
- The HEAMS abstract does not list the systems or benchmarks evaluated; per-system privacy and sovereignty scores were not read.
- The Penfield Labs audit was read only through a secondary essay; the original was not fetched.
- LightRAG's and GraphRAG's own paper benchmark numbers were not re-fetched for this note and are omitted rather than quoted from memory.
- A-MEM's own limitations section and LangMem's official API reference were not read; statements on both rest on search summaries of third-party analyses.
