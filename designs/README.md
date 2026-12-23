# TuskDB design

Design revision 5.0, draft · 22 December 2026

TuskDB is the storage layer under LLM wikis. It stores what writers commit, checks quotes against the text supplied for each source revision, coordinates concurrent writes and keeps their history.

**[Knowledge maintenance belongs to the application](01%20TuskDB%20design%20overview.md#design-principles).** TuskDB tracks changes to recorded dependencies. Applications decide whether a claim still holds and what to do about it. They can use the same change feed to update a living wiki, request review or preserve a historical account.

An entry can carry a map of block IDs to ranges in its body. Clients supply the map directly or use Markdown paragraph markers through the file adapter. TuskDB checks the ranges and tracks citations across versions. Applications decide what belongs in each block.

**[Query the wiki through paths](01%20TuskDB%20design%20overview.md#idea-1-the-path-is-the-query).** `domain=energy` tests a property. `develops=lfp-battery` tests a relationship. `develops/` follows that relationship to technology pages. Conditions joined by `/` apply to the same entry until a traversal changes the subject. A page under several parents shares one ID and history. All clients use the same [entry query](05%20TuskDB%20interface%20specification.md#entry-queries).

See the interface specification for [name scopes](05%20TuskDB%20interface%20specification.md#names-and-scope), source identity and erasure. TuskDB is a working name pending the [release naming decision](08%20TuskDB%20development%20plan.md#open-decisions). “Version 1” still refers to the first product release. See also the [block map example](01%20TuskDB%20design%20overview.md#addressing-text-within-an-entry) and [commit contract](05%20TuskDB%20interface%20specification.md#block-maps-on-put).

The [generated public API](../contracts/proto/tuskdb/v1/) covers the core, file and admin calls. [Internal RPCs](../contracts/proto/tuskdb/internal/v1/) are separate. See the [development plan](08%20TuskDB%20development%20plan.md#version-1-plan) for what runs today.

## Documents

Read 01 to 08 in order. Each one builds on those before it. They describe TuskDB as one program on one server.

| # | Document | What it fixes |
| --- | --- | --- |
| 01 | [Design overview](01%20TuskDB%20design%20overview.md) | The problem, requirements R1–R5, the whole design, the boundary with the upper layer, and what version 1 contains |
| 02 | [System architecture](02%20TuskDB%20system%20architecture.md) | Components, what each owns, who may call whom, failure handling, invariants I1–I9 |
| 03 | [Components and modules](03%20TuskDB%20components%20and%20modules.md) | Layers, modules, backends and providers, dependency rules, crate layout |
| 04 | [Data design](04%20TuskDB%20data%20design%20IEEE%201016.md) | Every table, key and constraint, lifecycles, erasure, the shared schema and its drivers |
| 05 | [Interface specification](05%20TuskDB%20interface%20specification.md) | Every operation, update, event and error kind, and the access protocols |
| 06 | [Internal interfaces and interactions](06%20TuskDB%20internal%20interfaces%20and%20interactions.md) | Traits, transactions, the commit pipeline, workflow call chains, the scaffold order |
| 07 | [System test design](07%20TuskDB%20system%20test%20design.md) | Invariant checkers, the eight workflow tests, fault and security cases |
| 08 | [Development plan](08%20TuskDB%20development%20plan.md) | The version 1 plan and estimate |
| 09 | [Later: several servers](09%20TuskDB%20later%20several%20servers.md) | What changes when one server is not enough: replicas, failover, Kafka, one crate per component. Not part of version 1; skip it otherwise |

For a quick introduction, read [The design in one page](01%20TuskDB%20design%20overview.md#the-design-in-one-page), then follow two questions through Acme’s wiki.

1. [Which claims depend on an old report?](01%20TuskDB%20design%20overview.md#walkthrough-the-northwind-report-end-to-end) Trace a sentence to a source revision and see what happens when the report changes.
2. [Which partners develop which batteries?](01%20TuskDB%20design%20overview.md#walkthrough-finding-northwinds-battery-partners) Filter companies, follow links to technologies and see how one correction changes the directories.

For the second example, the [interface specification](05%20TuskDB%20interface%20specification.md#entry-namespace) defines how paths bind to fields. The [SQLite experiment](research_notes/namespace.md#evidence-and-remaining-checks) checks the example today. [Workflow W6](07%20TuskDB%20system%20test%20design.md#w6-read-paths-agree-st-w6) describes how to test the same behavior through the file and query interfaces. The [system tests](../crates/tuskdb-sim/tests/system/browsing.rs) already run it through queries.

## What is in this folder

| Path | Contents |
| --- | --- |
| `images/` | The two walkthrough diagrams (`northwind.svg` and `partners.svg`) and 18 PNG figures. Run [`generate.py`](images/generate.py) with `google-chrome` on the PATH to redraw the PNGs |
| `reports/` | [Comparison with existing systems](reports/TuskDB%20state%20of%20the%20art%20comparison.md), December 2026 |
| `research_notes/` | The source notes behind that comparison and [the namespace design rationale](research_notes/namespace.md) with a [SQLite experiment](research_notes/namespace.sql) |

## Changing the design

The documents describe the full design and mark what comes after version 1 as later. Update the documents in place under [change control](04%20TuskDB%20data%20design%20IEEE%201016.md#13-change-control). Git keeps earlier drafts. Edit the walkthrough SVGs directly and regenerate affected PNGs from `images/generate.py`.
