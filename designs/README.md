# TuskDB design

Design revision 4.1, draft · 21 December 2026

TuskDB is the storage layer under LLM wikis. It stores what writers commit, checks quotes against the text supplied for each source revision, coordinates concurrent writes and keeps their history.

**[Knowledge maintenance belongs to the application](01%20TuskDB%20design%20overview.md#design-principles).** TuskDB tracks changes to recorded dependencies. Applications decide whether a claim still holds and what to do about it. They can use the same change feed to update a living wiki, request review or preserve a historical account.

An entry can carry a map of block IDs to ranges in its body. Clients supply the map directly or use Markdown paragraph markers through the file adapter. TuskDB checks the ranges and tracks citations across versions. Applications decide what belongs in each block.

**[Browse a view](01%20TuskDB%20design%20overview.md#idea-1-the-path-is-the-query).** In `/views/outgoing/develops/` each directory names a value. Enter `solid-state-battery/` to see matching entries, then list `.fields/` for further filters. File clients and applications use the same [structured view queries](05%20TuskDB%20interface%20specification.md#view-queries).

Design revision 4.1 defines [name scopes](05%20TuskDB%20interface%20specification.md#names-and-scope), source identity and erasure. TuskDB is a working name pending the [release naming decision](08%20TuskDB%20development%20plan.md#open-decisions). “Version 1” still refers to the first product release. See also the [block map example](01%20TuskDB%20design%20overview.md#addressing-text-within-an-entry) and [commit contract](05%20TuskDB%20interface%20specification.md#block-maps-on-put).

## Documents

Read them in order. Each one builds on those before it.

| # | Document | What it fixes |
| --- | --- | --- |
| 01 | [Design overview](01%20TuskDB%20design%20overview.md) | The problem, requirements R1–R5, the whole design, the boundary with the upper layer, and what version 1 contains |
| 02 | [System architecture](02%20TuskDB%20system%20architecture.md) | Components, what each owns, who may call whom, failure handling, invariants I1–I9 |
| 03 | [Components and modules](03%20TuskDB%20components%20and%20modules.md) | Layers, modules, backends and providers, dependency rules, crate layout |
| 04 | [Data design](04%20TuskDB%20data%20design%20IEEE%201016.md) | Every table, key and constraint, lifecycles, erasure, the SQLite mapping |
| 05 | [Interface specification](05%20TuskDB%20interface%20specification.md) | Every operation, update, event and error kind, and the access protocols |
| 06 | [Internal interfaces and interactions](06%20TuskDB%20internal%20interfaces%20and%20interactions.md) | Traits, transactions, the commit pipeline, workflow call chains, the scaffold order |
| 07 | [System test design](07%20TuskDB%20system%20test%20design.md) | Invariant checkers, the eight workflow tests, fault and security cases |
| 08 | [Development plan](08%20TuskDB%20development%20plan.md) | The version 1 plan and estimate, and the indicative full-scope plan |

To get the design quickly, read “The design in one page”, “Walkthrough” and “Version 1 and later” in document 01.

## What is in this folder

| Path | Contents |
| --- | --- |
| `images/` | The figures the documents show, and `generate.py`, which redraws all of them (it needs `google-chrome` on the PATH) |
| `reports/` | [Comparison with existing systems](reports/TuskDB%20state%20of%20the%20art%20comparison.md), December 2026 |
| `research_notes/` | The source notes behind that comparison |

## Changing the design

The documents describe the full design and mark what comes after version 1 as later. A change is made in the documents first, under the change control of the data design (section 13), and a figure that the change affects is redrawn by editing `images/generate.py`.
