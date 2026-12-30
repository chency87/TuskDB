# TuskDB: a knowledge substrate for LLM wikis

Dec 22, 2026 · @Boss · Version 5.0, draft

## Overview

This document designs the storage layer underneath LLM wikis: knowledge bases that AI agents write and keep up to date. That layer is TuskDB, named for the elephant that never forgets. Agents and the products built on them decide what to write; TuskDB makes sure what they write can be traced to its sources, survives many writers at once, and can be audited later.

In one sentence: raw files and page text are stored as immutable blobs in object storage (S3 or a local directory), a database records what each entry is, how entries relate, which source passage each claim came from, and every change, and everything an agent reads is assembled from those two stores.

**How to read this document**

| If you want to | Read |
| --- | --- |
| Understand why this is needed | The problem |
| Get the whole design quickly | The design in one page, then the two walkthroughs |
| Implement or review a part | The reference sections, from Data model to Operations |
| Understand the file-system ideas behind the entry namespace | Semantic file system ideas |
| Judge the choices and the risks | Key design decisions, Related work, Drawbacks and open questions |
| Know what is built first, and what is left to the upper layer | Version 1 and later |

Two questions run through Acme’s wiki. [Which claims depend on an old Northwind report?](#walkthrough-the-northwind-report-end-to-end) [Which of Northwind’s partners develops LFP batteries?](#walkthrough-finding-northwinds-battery-partners) The first takes us back through revisions and citations. The second takes us across the relationships between pages using ordinary file commands.

## The problem

LLM wikis work well for one person and one agent; in an organization they break in ways that have nothing to do with how well the agents write. This section shows how, on one example, and derives five requirements.

### LLM wikis in one minute

A classic chatbot over documents (retrieval-augmented generation, RAG) searches the raw documents every time a question is asked. Nothing is kept between questions.

An LLM wiki, a pattern described by Andrej Karpathy, works differently. An agent reads each raw source once and writes what it learned into a set of markdown pages:

- a **summary page** per source,
- an **entity page** per named thing (a company, a person, a product),
- a **concept page** per idea (a technology, a method).

Later sources update the same pages, so knowledge accumulates. The agent also answers questions from the pages and periodically checks them for contradictions and stale claims. Today this is usually a folder of markdown files, as in [microsoft/llmwiki](https://github.com/microsoft/llmwiki).

### What changes in an organization

- **Many writers.** Dozens or hundreds of agents work at once, and each can update hundreds of pages in one run.
- **Changing sources.** Reports get new versions and web pages change, so pages can rest on text that no longer exists.
- **Accountability.** Someone must answer where a claim came from, what the wiki said on a past date, and who changed it.
- **Shared storage.** The wiki lives in object storage such as S3 and is read by many tools.

### A story: one report, four months

Acme, an energy company, keeps a strategy wiki as markdown files on S3, written by agents. Follow one source through it.

| Month | What happens | What goes wrong |
| --- | --- | --- |
| September | An agent reads Northwind’s battery report and writes a summary: “Northwind targets 450 Wh/kg cells by 2028.” | The page lists the PDF as its source, but not the page or the sentence. Checking the number means rereading 18 pages. |
| October | Two agents update the Northwind page at the same moment. | One edit silently overwrites the other. A lock file in a folder does not work across machines. |
| November | Northwind publishes version 2: “500 Wh/kg cells by 2029.” The crawler overwrites the PDF. | Version 1 is gone, and nothing records which pages relied on it. The wiki keeps saying 2028. |
| November | An agent wrongly decides “Northwind Bank” and “Northwind Energy” are one company and merges their pages. | Forty edits later, nobody can tell which facts belong to which company, and links to the old page names are broken. |
| December | An auditor asks where “500 Wh/kg” came from and what the wiki said in October. Legal asks to delete the report and everything derived from it. | There is no page history, no link from a claim to a passage, and no list of what was derived from the PDF. |

### Requirements

Each failure points to one requirement. The rest of the document refers to them as R1–R5.

1. **R1 Traceable claims.** A claim can be linked to the exact passage of the exact version of its source, and every such link is checked.
2. **R2 Safe concurrent writing.** Many writers change many pages at once; changes land whole or not at all, and collisions are reported.
3. **R3 Stable identity.** Each entity and concept has one identity that survives renames, alternative names and merges, and a wrong merge can be undone.
4. **R4 Versioned sources and impact.** Keep old source versions. When a new representation arrives, flag the blocks whose cited passages can no longer be matched exactly.
5. **R5 History, audit and erasure.** Any past state after the operator’s history cut can be read, every change names its author, and deleting a source finds everything that cites it.

## The design in one page

The design rests on three ideas.

1. **Two stores, each the single truth for its part.** S3 holds bytes: raw files, page text and text extracted from files. Bytes are never changed in place; each distinct byte sequence has a blob named by its content hash. A transactional database, the metadata layer, holds everything else and is the only place a change becomes real. One metadata implementation runs on three database drivers with the same schema, SQL and conformance suite, so which database is a choice: SQLite is the default, inside a single TuskDB binary; DuckDB is a second embedded driver; and PostgreSQL lets tenants commit in parallel. One database holds every tenant, with the tenant ID leading every key.
2. **Query and edit the wiki through paths.** A property describes a page. A relation connects it to another page. Combine conditions with `/` to select pages, then follow a relation to read the linked pages. Every path to a page shares its ID and history. Structured clients submit the same steps. Search indexes can be rebuilt and report their own progress.
3. **Applications maintain the knowledge.** TuskDB detects write conflicts, checks quotes against stored representations and reports changes to recorded dependencies. Applications decide whether a claim still holds and whether to act.

![The metadata layer is the commit point; storage holds content; the rest is rebuilt](images/01-architecture.png)

*architecture · interfaces, metadata layer, storage, projections*

Reads come in through the access protocols at the top (the file tree, MCP, HTTP and, later, the S3 gateway) and are answered from the metadata layer, storage and projections. Writes go through the commit API into one database transaction. After each commit, a change feed updates the projections at the bottom.

### Key terms

| Term | Meaning | Northwind example |
| --- | --- | --- |
| Entry | Anything written into the wiki: a page, an entity, a concept, a source. It has a permanent ID, fields, optional text and links. | `northwind-energy` (ID `ent_nw`) |
| Kind | The type of an entry. Kinds are open-ended. | Entity, Concept, Summary, Source |
| Relation | A typed link between two entries, readable from both ends. | Northwind Energy `works_with` QuantumScape |
| Alias | Another name that resolves to the same entry. | “Northwind” → `ent_nw` |
| Source | An entry that stands for a raw file and its origin. | `src_9f`: the Northwind battery report |
| Revision | One captured version of a source’s bytes. Revisions are never overwritten. | r1 (September), r2 (November) |
| Extractor | A program in the upper layer that turns a raw file into text, a layout map or properties. TuskDB runs none; it stores what an extractor inserts. | A PDF text extractor that labels its output `pdf-text@3` |
| Representation | Content an extractor produced from one revision, inserted by the upper layer and labelled with its producer and version. | The extracted text of r2, with page positions |
| Anchor | A pointer to an exact passage in one revision. | A7: page 4 of r2, “target 500 Wh/kg cells by 2029” |
| Citation | The stored link from a block to an anchor (a derivation edge), created by the `cite` operation after checking that the quote exists. Its state is current, stale or dropped. | Block `b7` of the summary → A7 |
| Block | A range of text that a writer names within an entry. | `b7` |
| Snapshot | What a reader or writer has seen: a base commit, plus its own later commits. The client carries it as an opaque token. | c42, or c42 plus c45 |
| Commit | One transaction that applies a set of changes, all or none. | c43 (September summary), c50 (November update) |
| Precondition | A condition a commit states; if it no longer holds, the commit is refused. | “The summary is still as I read it at c43” |
| Projection | A derived index rebuilt from the change feed. | Vector index, text search, query cache |
| Entry namespace | A file tree derived from one ordered entry query. The application chooses how to group its members. | `/entries/energy/batteries/` |
| Filter | Keep members satisfying a condition. | Companies that develop solid-state batteries |
| Follow | Replace members with their distinct readable neighbors. | Technologies developed by those companies |
| Principal | A person or service that acts; agents act with a principal’s permissions. | Bob; `ingest-agent` |
| Access label | A tenant-registered label on every entry; a reader needs a grant that names it. | `internal`, `confidential` |

Kinds such as Entity, Concept and Summary, and relation types such as `works_with`, are defined by the wiki product built on TuskDB and registered as tenant schemas. TuskDB itself defines only the `Source` interface, because mapping knowledge to raw files is its own capability.

### Scope

| TuskDB does | TuskDB does not |
| --- | --- |
| Store entries, sources, revisions and relations | Decide which facts are true or which entities are the same |
| Check citations, conflicts and preconditions | Run the ingestion pipeline, open or process raw files, or tune answers to questions |
| Keep history and list everything that cites a source | Judge the quality of pages |
| Re-check anchors against new representations and report affected blocks | Schedule reviews or decide which claims to revise, invalidate, reconcile or remove |
| Serve files, entry queries, search, the S3 API and MCP tools | Target compatibility with a particular editor such as Obsidian |

## Walkthrough: the Northwind report end to end

This replays the four-month story on TuskDB, one step at a time, and shows what is stored or returned at each step. Every failure from the story is avoided, and the steps that answer a failure name the requirement they meet.

![The Northwind report changes from 450 to 500 Wh/kg. The wiki keeps the old claim at c49 until an agent updates the page at c50.](images/northwind.svg)

### Step 1. September 14: the report arrives

A crawler uploads `raw/reports/northwind-battery-2026.pdf`. The bytes go to S3 under their hash; the metadata layer records a source and its first revision in commit c41, with the crawler as its author.

```
source   src_9f   origin: raw/reports/northwind-battery-2026.pdf   media_type: application/pdf
revision src_9f/r1   blob: sha256:a1b2…   captured: 2026-09-14 by crawler
```

### Step 2. An extractor inserts the text

TuskDB stores the PDF and does nothing more with it. An extractor in the upper layer sees the new revision in the change feed, reads the PDF, extracts its text and inserts the result with `put-representation`, labelled `pdf-text@3`. TuskDB keeps it as a representation of r1, with a map from text positions to pages.

```
representation  (sha256:a1b2…, pdf-text@3, config 7e1c)  → 18 pages of text, page 4 at offsets 10,380–12,900
extracted       title: "NW-BATT-ROADMAP_final_v3", pages: 18
commit          c42 by extractor-agent
```

### Step 3. An agent writes the summary and cites page 4 (R1)

The ingest agent reads the extracted text at c42, writes a summary page, and cites its key sentence. `cite` searches r1’s text for the quote before accepting it.

```
put(body: "Northwind targets 450 Wh/kg cells by 2028.",
    blocks: [{id: "b7", start: 0, end: 42}])
cite(entry: northwind-battery-roadmap, block: b7,
     source: src_9f, revision: r1, quote: "target 450 Wh/kg cells by 2028")
→ found on page 4 → anchor A1 (exact)
commit(snapshot: c42, preconditions: [absent(northwind-battery-roadmap)],
       updates: [put(body, blocks), set-properties, add-relation(about → northwind-energy), cite]) → c43
```

### Step 4. October: two agents edit the Northwind page at once (R2)

Both agents have read c43 and change the page. The first commit lands as c44. The second is refused instead of overwriting, because the entry changed after its base:

```
409 Conflict  write_conflict on northwind-energy: changed at c44, after base c43
  base: c43 version   ours: your draft   theirs: c44 version
```

The second agent still holds its draft. It reads c44, merges its changes and commits c45. The answer carries a snapshot that includes c45, and a second batch on top of it lands as c46.

### Step 5. November 2: version 2 arrives (R4)

The crawler captures new bytes at the same origin. Nothing is overwritten:

```
revision src_9f/r2   blob: sha256:c3d4…   (r1 kept)   c47; pdf-text of r2: c48
re-anchor A1 on r2: page fragment changed, position shifted, quote found only approximately → fuzzy (c49)
change feed: source.revised(src_9f, r2), anchor.status_changed(A1: exact on r1, fuzzy on r2), upstream_changed(northwind-battery-roadmap b7)
```

At c49, the page still says “450 Wh/kg cells by 2028.” The citation from `b7` to A1 is `current` because the block text is unchanged. The `fuzzy` match describes how A1’s quote compares with r2. A historical archive could keep the September account exactly as it stands.

Acme’s wiki tracks the latest target. Its gardener agent reads both revisions after receiving `upstream_changed` and rewrites `b7` as “Northwind targets 500 Wh/kg cells by 2029.” In c50 it sends the updated body and map, cites r2 through A7 and uncites A1.

### Step 6. Late November: a wrong merge, undone (R3)

After adding the alias “Northwind” at c51, an agent merges `northwind-bank` into `northwind-energy` (c52). The merge is a redirect plus a move, never a rewrite of history: `ent_nb` becomes a redirect to `ent_nw`, and its relations, aliases and slug move to `ent_nw` in the same commit, so links to `northwind-bank` and queries about `northwind-energy` both find them. When the mistake is found, reverting c52 restores both entries exactly (c53), and TuskDB lists any commits after c52 that touched `ent_nw`, so a writer can reassign facts that belong to the bank.

### Step 7. Reading the result

Agents and tools read the same data through several access protocols:

```
$ cat /entries/northwind-battery-roadmap.md            # page with fields rendered on top
$ ls  /@c49/entries/system:cited_source_id=src_9f/system:anchor_status=fuzzy/
northwind-battery-roadmap.md                            # the same citation satisfies both filters
search("Northwind energy density target")               # ranked: roadmap b7, src_9f r2 page 4
```

### Step 8. December: audit and erasure (R5)

The auditor’s question is answered by following stored links:

```
b7 → commit c50 by gardener-agent, 2026-11-02 09:14
    → anchor A7 (exact), page 4 of src_9f r2 → raw PDF r2, captured 2026-11-02 by crawler
history at c43 → "450 Wh/kg cells by 2028", anchor A1 on r1
```

For the deletion request, TuskDB lists everything recorded against `src_9f`: blobs a1b2 and c3d4, their representations and any embeddings, anchors A1 and A7, and the summary page. It makes the bytes and the extracted text unreadable, redacts the anchors and deletes unshared representation embeddings, and its source.erased event names the summary page so a writer can rewrite or remove it. A writer then rewrites the page, and a redaction order for its earlier versions removes the September text, so it can no longer be read at c43.

## Walkthrough: finding Northwind’s battery partners

Which of Northwind’s partners develops lithium iron phosphate (LFP) batteries? Which technology do the partners share? An analyst at Acme knows where to find the battery topic. She can answer both questions without knowing the partners’ names.

### Start with a topic and find the partners

Acme groups pages by domain and then by topic. The wiki stores the domain as a property and links each page to its topics. Both use the same `field=value/` syntax. With Acme’s [field names and layout](05%20TuskDB%20interface%20specification.md#entry-namespace), `domain=energy/topic=batteries/` shortens to `energy/batteries/`. Use the wiki at `c53` so every command sees the same relationships.

```console
$ cd /@c53/entries/energy/
$ ls -F
batteries/  batteries.md  northwind-energy.md  transport/  transport.md
$ cd batteries/
$ ls
factorial-energy.md  lfp-battery.md  quantumscape.md  solid-state-battery.md
$ cd works_with=northwind-energy/
$ ls
factorial-energy.md  quantumscape.md
```

`batteries.md` describes the topic. `batteries/` lists the entries linked to it. Adding `works_with=northwind-energy` keeps the two entries that also work with Northwind. Every condition so far applies to the same entry.

![At c53, Factorial Energy develops LFP and solid-state batteries. QuantumScape develops solid-state batteries.](images/partners.svg)

### Find the technology that distinguishes the partners

The analyst wants to know which partners develop LFP batteries. She can use `ls .fields/develops/` to discover the available choices. She then tries each condition in the partner directory.

```console
$ ls .fields/develops/
develops  develops=lfp-battery  develops=solid-state-battery
$ ls develops=lfp-battery/
factorial-energy.md
$ ls develops=solid-state-battery/
factorial-energy.md  quantumscape.md
```

Read `works_with=northwind-energy/develops=lfp-battery/` as “works with Northwind **and** develops LFP”. Both conditions must hold for the same company. The analyst could have entered them in either order.

**Factorial Energy develops LFP. Both partners develop solid-state batteries.** The two answers explain why TuskDB combines [semantic and logic file system ideas](#semantic-file-system-ideas). A semantic file system (SFS) lets the analyst discover every visible value of `develops`. A logic file system (LISFS) suggests values that select a nonempty proper subset. Showing only those suggestions here would hide the technology the partners share.

The condition files under `.fields/develops/` and the [HTTP and MCP listings](05%20TuskDB%20interface%20specification.md#entry-queries) report the same counts and narrowing flags.

| Value | Matching partners | `narrows` |
| --- | --- | --- |
| `lfp-battery` | 1 of 2 | `true` |
| `solid-state-battery` | 2 of 2 | `false` |

### Read the technology pages

What else does the LFP developer work on? The analyst keeps the condition and adds one more component.

```console
$ ls develops=lfp-battery/develops/
lfp-battery.md  solid-state-battery.md
$ ls develops/
lfp-battery.md  solid-state-battery.md
$ grep '^# ' develops/lfp-battery.md
# Lithium iron phosphate batteries
```

The first query follows all of Factorial’s `develops` links. The second follows links from both partners. They happen to reach the same technologies in this wiki.

The three `develops` links lead to two distinct pages. TuskDB checks that the requested page is reachable from a selected partner before opening it. A text property such as `domain` supplies values only. Even if a page is called `energy.md`, storing the word `energy` creates no link.

The analyst can keep going. Acme names the reverse of `develops` `developed_by`. From the partners, `ls develops/developed_by=quantumscape/` asks which of their technologies QuantumScape develops. The answer is `solid-state-battery.md`.

### Change one relationship

Suppose a writer corrects the wiki by removing QuantumScape’s `develops` link to solid-state batteries. The [SQLite experiment](research_notes/namespace.md#evidence-and-remaining-checks) and [workflow W6](07%20TuskDB%20system%20test%20design.md#w6-read-paths-agree-st-w6) call this change `c54`. Here is what a fresh lookup under each snapshot returns from the partner directory.

| Relative path | `c53` | `c54` |
| --- | --- | --- |
| `develops=solid-state-battery/` | Factorial Energy, QuantumScape | Factorial Energy |
| Files in `develops/` | LFP, solid-state | LFP, solid-state |

Solid-state now narrows the partner list. The technology page still appears because Factorial Energy links to it. QuantumScape remains a Northwind partner and its page still appears under both `energy/batteries/` and `energy/transport/`.

### One entry under many parents

Acme records two topic links for QuantumScape. Like a semantic file system, TuskDB lets the same file appear in several directories. At a given snapshot all three paths below resolve to one entry ID and one version.

```text
/entries/energy/batteries/quantumscape.md ─┐
/entries/energy/transport/quantumscape.md ─┼─ QuantumScape (one entry ID)
/entries/quantumscape.md ──────────────────┘
```

To find pages in both topics, use `ls /entries/topic=batteries/topic=transport/`. It lists `quantumscape.md` once. One link satisfies the first condition and another satisfies the second. Reversing them produces the same result. From either path `..` removes the condition the reader entered last.

The parents can themselves be entities. Suppose two companies, Acme and Northwind, jointly own a lab. For this example the application registers a relation from lab to owner and adds `owned_by` to the file options as a short name for `outgoing:owned_by`. A reader can open either `/entries/owned_by=acme/shared-lab.md` or `/entries/owned_by=northwind-energy/shared-lab.md`. The database stores one lab entry and two links. A query across both owners returns the lab once.

The [SQLite experiment](research_notes/namespace.md#evidence-and-remaining-checks) checks the same rule with 100 parents. Removing one link and hiding another parent leaves 98 visible parent paths to one child.

| Action on the live wiki | What readers see |
| --- | --- |
| Save QuantumScape through Batteries | A fresh read through Transport shows the same new version. An older draft opened through Transport conflicts on save |
| Remove only the Batteries topic link | QuantumScape leaves that directory. The Transport path and direct path still work. Earlier snapshots retain the old grouping subject to current access |
| Add a third topic link | The page appears in another directory. Its body, citations and version history stay with the original ID |

An export that needs each page once uses `query` with `select: entries`. A recursive file walk can visit several paths to the same page.

## Design principles

1. **TuskDB maintains record integrity.** It preserves identity, provenance and version history, checks writes and reports changes to recorded dependencies. It can trace a block back to a source only when a writer records the citation.
2. **Knowledge maintenance belongs to the application.** Applications judge whether claims are true, sources are trustworthy or entries describe the same entity. They decide whether and when to review, rewrite, invalidate, reconcile or remove knowledge. They make changes through the same interfaces as any other writer.
3. **Agents and people are both principals.** An agent acts with the permissions of the person or service it works for, through a narrower credential.
4. **One home per fact.** Each field has exactly one authoritative home; files, directories and indexes are derived and can be rebuilt.
5. **Portable by construction.** Storage is reached through five operations (put if absent, get, head, delete, list), so TuskDB runs on S3, R2, MinIO or GCS.
6. **Mechanism over policy.** TuskDB offers preconditions, events and statuses; writers choose how strict to be.
7. **Applications and operators set policy.** TuskDB enforces access labels and executes redaction orders. Applications choose labels and identify versions to redact. Operators set retention periods, and back up the database and S3 with the tools made for them.

## Data model

Everything a writer creates is an entry with a permanent ID, a kind, properties, an optional body and typed relations. Kinds are an open set; entities and concepts are kinds with shared interfaces, not special tables.

### Entries, kinds and interfaces

| Element | What it is | Example |
| --- | --- | --- |
| Entry | Permanent ID, kind, properties, body, optional block map, relations | `ent_nw`, kind Entity, body “Northwind is a battery maker…” |
| Kind | A named type in an open set | Entity, Concept, Summary, Source |
| Interface | Shared properties and behaviour several kinds implement | `Source` (origin, revisions), defined by TuskDB; the only one so far; a tenant cannot register others |
| Schema mode | Per kind: `off`, `warn` or `enforce` | Entity at `warn`: missing `title` is reported, not rejected |
| Block | A writer-assigned ID and a range of bytes within one version of the body | `b7` covers bytes `[0, 42)` of the roadmap summary |

An entry’s body lives in object storage as an immutable blob. Each entry version stores its properties and an optional block map alongside the blob reference. A client can read and write the body without adding any markup.

### Addressing text within an entry

The Northwind summary starts with “Northwind targets 500 Wh/kg cells by 2029.” A structured editor can use its own node ID, `b7`, for the sentence. A Markdown writer can place `^b7` after the paragraph. The file adapter translates that marker into the same map a client can send directly.

```json
{
  "body": "Northwind targets 500 Wh/kg cells by 2029.",
  "blocks": [{"id": "b7", "start": 0, "end": 42}]
}
```

The writer keeps the ID when moving the text. Inserting a heading shifts both offsets, and the writer sends the updated map with the next `put`. TuskDB checks each UTF-8 byte range and computes the hash of its normalized text. Citations and block embeddings target the entry and block ID. Only the offsets depend on this particular version.

If another writer replaces the body or map after the writer’s base, the writer’s citation update conflicts. The writer can then read the new range before citing it.

A full `put` without `blocks` leaves the entry with no addressable blocks. Whole-entry search and embeddings still work. A metadata edit such as `set-label` preserves the body and its map. The [interface specification](05%20TuskDB%20interface%20specification.md#block-maps-on-put) defines the range rules and gives a multibyte example.

### Relations

A relation type has a forward name, an optional inverse display name and a strength. One edge answers both directions. For symmetric `works_with` either endpoint can be the starting point. To follow `develops` backwards, use `incoming:develops/`. Acme explicitly maps `developed_by` to this direction in its file options.

| Strength | Meaning on delete of the target | Use |
| --- | --- | --- |
| Strong | Delete is refused while the relation exists | `about` |
| Weak | Delete lands. The relation stays in history and no longer appears, because one of its ends is not live | Loose `see also` links |

Citations have separate derivation edges from blocks to source anchors. Their state depends on the [cited block](#addressing-text-within-an-entry).

Link syntax in a body, such as `[[northwind-energy]]`, is never interpreted by TuskDB. An upper-layer writer that wants `mentions` relations reads the body and commits them like any other write.

### Identity

- **Permanent IDs.** An entry’s ID never changes; slugs and titles can.
- **Aliases.** “Northwind” resolves to `ent_nw`. Aliases are unique in the tenant’s shared slug and alias namespace, checked under the tenant head lock and backed by a table of live names keyed by tenant and name.
- **Merge as redirect.** Merging ent\_nb into ent\_nw records a redirect for ent\_nb’s ID and moves its relations, aliases and slug to ent\_nw in the same commit, so every name and every relation filter on that name finds the surviving entry. A moved relation that would repeat one the surviving entry already has, or join it to itself, is closed instead. Merges are undone by reverting the commit, or by `unmerge`, which moves back only the rows the merge moved that are still as it left them and lists the rest for the writer. Two concurrent merges of the same entry conflict: the second is rolled back.
- **Split (later).** Splitting an entry returns the list of referrers; reassigning them is the writer’s decision.
- **Soft identity is the tenant’s.** To record that two entries describe the same thing without merging them, a tenant registers a relation type such as `same_as`; TuskDB stores it like any other relation and gives it no meaning of its own.
- **Redirect history** is part of the API, so a client can tell that a slug it holds was merged or renamed.

## Sources and raw-file mapping

Every cited block can be traced to a checked span in one revision of a raw file, and every raw file can be traced to everything that cites it. Five records make this work.

| Record | Key | Written by | Example |
| --- | --- | --- | --- |
| Source | Permanent ID | Capture (observed: origin, revisions, media type); writers (any property the tenant’s Source kind schema defines) | `src_9f`, origin `raw/reports/northwind-battery-2026.pdf` |
| Source revision | Source + revision number, pointing to a blob hash | Capture only | r1 = `sha256:a1b2…`, r2 = `sha256:c3d4…` |
| Representation | (blob hash, producer@version, config hash) | The upper layer, through `put-representation` | `pdf-text@3` text of r2, with a layout map to pages and boxes |
| Anchor | Anchor ID, pointing to one source revision | `cite` (checked by TuskDB) | A7: page 4 of r2, quote “target 500 Wh/kg cells by 2029” |
| Derivation edge | Entry + block → anchor, with a hash of the block’s text and a state (current, stale, dropped) | Created by `cite`; TuskDB updates its state when the block’s text changes | `northwind-battery-roadmap b7` → A7 |

New bytes from the same origin create a new revision of the same source; earlier revisions are never overwritten. Identical bytes from different origins share one blob, and whether they are the same source is a writer’s decision, recorded with a tenant relation such as `same_as`. Sources are never merged or deleted, only erased.

### Anchors

An anchor follows the W3C Web Annotation model and stores several selectors, tried in order when it has to be found again.

```json
{ "anchor": "A7", "source": "src_9f", "representation_id": "rep_48", "revision": "src_9f/r2",
  "selectors": [
    { "type": "FragmentSelector", "value": "page=4" },
    { "type": "TextPositionSelector", "representation_id": "rep_48", "start": 10412, "end": 10442 },
    { "type": "TextQuoteSelector", "exact": "target 500 Wh/kg cells by 2029",
      "prefix": "solid-state roadmap, we ", "suffix": ". Pilot lines in" } ],
  "status": "exact" }
```

Re-anchoring runs when a later revision and its representation are available. Creating an anchor on an older revision also triggers comparisons with later representations already present. It records `exact`, `fuzzy` or `orphaned` for that anchor, revision, representation and matcher version. For a fuzzy result it saves up to five candidate passages with their scores, each at or above the floor its matcher version declares. A revision that reuses an existing representation also triggers the comparison. The citation stays on the original revision. A writer may leave it there, cite a new passage or remove the citation.

Quotes are compared in normalized form, so differences that text extraction introduces do not break a citation: a ligature matches its letters, a run of white space matches one space, and a word hyphenated at a line end matches the whole word. The anchor still stores the source’s own text, and the normalization rules are part of the matcher version. The full list of rules is in the components document, section 3.

### Creating a citation

Citations are created only through `cite`, which checks the quote against the representation before recording anything.

```
cite(entry: northwind-battery-roadmap, block: b7,
     source: src_9f, revision: r2, quote: "target 500 Wh/kg cells by 2029")
→ found on page 4 of pdf-text@3 → anchor A7 (exact) + derivation edge

cite(…, quote: "target 450 Wh/kg cells by 2028")
→ not found in r2 → rejected, hint: "update 2", the one with the quote
```

`cite` is a convenience over two steps, as the system architecture describes: `lookup_quote` on the query service finds the quote and returns a proposal (source, revision, representation ID and selectors), and the commit re-checks that proposal before it writes the anchor. If more than one passage or representation matches, the writer must choose a proposal. The engine never chooses between matches.

**A citation belongs to the text it was made for.** The derivation edge records the normalized text hash when the writer cites `b7`. Moving the same text under that ID keeps the citation current. A change to the normalized text makes it stale. Removing the ID from the map drops the citation even if the words remain in the body. Both edits commit successfully. The feed emits `citation.stale` or `citation.dropped`, and the corresponding status directories list the affected entries once each. The events identify individual blocks.

Restoring the ID restores the citation as current if the text matches the cited hash and stale otherwise. A writer can confirm new text with `cite` once the ID exists. A writer can also remove the edge with `uncite` while the ID is absent.

### Queries the mapping answers

| Direction | Question | Northwind answer |
| --- | --- | --- |
| Forward | Where does block `b7` come from? | `src_9f` r2, page 4, highlighted span |
| Reverse | Which blocks cite this report? | `northwind-battery-roadmap b7` |
| Impact | Which cited passages no longer match exactly on r3? | `upstream_changed` identifies blocks citing anchors with a fuzzy or orphaned match on r3 |
| Time travel | What did the page claim at c43? | “Northwind targets 450 Wh/kg cells by 2028.” The citation points to r1. |
| Erasure | Delete the report | Raw bytes and extracted text made unreadable; unshared representations and their embeddings deleted, anchors redacted; the source.erased event names every entry and block that cited it; a redaction order then removes the text of the entry versions it names |

### External sources

The default is capture on ingest: a snapshot blob is stored, so anchors stay reproducible. A reference-only source stores no bytes: TuskDB records the revision’s hash and a pointer to the original, the upper layer inserts representations from its own copy, and the source accepts that its anchors may become orphaned when the original changes.

## Files and frontmatter

Files are an access protocol, not storage: each file is assembled on read from the metadata layer and S3, and what a write means depends on the kind of file. Frontmatter (the YAML block between two `---` lines at the top of a markdown file) carries an entry’s fields so a plain text file is self-contained. The file format takes the Open Knowledge Format as a reference; nothing in TuskDB’s core depends on it.

### The file tree for the example

```
/raw/reports/northwind-battery-2026.pdf                  raw file: bytes as captured
/sources/src_9f.md                                       source card
/sources/src_9f/r2/representations/pdf-text/3/7e1c.md    text extracted from r2
/entries/northwind-battery-roadmap.md                    knowledge entry (Summary)
/entries/energy/northwind-energy.md                       knowledge entry (Entity)
/entries/energy/batteries.md                              knowledge entry (Concept)
/entries/energy/batteries/                                entries grouped by topic
/entries/outgoing:about=northwind-energy/                entries about Northwind
/history/northwind-energy/c44.md                         the entry as of c44; one file per commit that changed it
/search/northwind energy density target/                 ranked results for a question, as files
/.tuskdb/snapshot                                        the commit that the mount reads at
```

### Where each line comes from

| File | Header lines come from | Body comes from |
| --- | --- | --- |
| Raw file | None: a PDF cannot carry frontmatter without changing its bytes | The original blob |
| Source card | Sources and revisions tables, extracted properties, computed `cited_by` and anchor counts, writer-set title, tags and notes | Writer notes, if any |
| Derived file | Requested source and revision, plus the representation’s producer, version, configuration hash and time | The inserted text blob |
| Knowledge entry | Entries and relations tables; `citations` rendered from anchors | Writer’s blob |

The roadmap summary renders like this:

```
---
kind: Summary
properties:
  title: Northwind battery roadmap
outgoing:
  about: [northwind-energy]
citations:
  - id: s1
    resource: raw/reports/northwind-battery-2026.pdf
    revision: r2
    anchor: { id: A7, page: 4, quote: "target 500 Wh/kg cells by 2029", status: exact }
---
Northwind targets 500 Wh/kg cells by 2029.[^s1] ^b7
```

### What a write means

| File | Writing to it |
| --- | --- |
| Raw file | New bytes at the same origin create a new revision (r3). Nothing is overwritten. |
| Source card | Observed and computed sections are read-only. The same property rules apply as for other entries |
| Derived file | The path includes producer, version and the full configuration hash (shortened to `7e1c` in examples). Creating a file inserts the representation for that revision. A different configuration has a different path |
| Knowledge entry | An editor can save a live member through any matching path. The file codec translates marked paragraphs into a body and block map. Removing a marker drops the corresponding ID. A file that cannot preserve the stored map is read-only, and the core API remains available. |

### Frontmatter modes for knowledge entries

The codec keeps application properties in `properties`. Relations, citations and the entry’s kind have separate fields. For example, `properties.about` and `outgoing.about` can coexist without changing how a writer names either field.

- **Read-only (default).** A save ignores header edits with a warning. The body and its block map remain editable.
- **Patch (opt-in per client).** Apply the supplied `properties` keys as a merge patch against the original read. Send the resulting properties with the body and map in `put`. Missing keys remain unchanged. Kind, computed fields and relations are read-only. Editing them fails with `read_only`. A file save cannot accidentally remove an unseen relation.

Writers change relations through `add-relation` and `remove-relation`. The file adapter translates new citation footnotes into `cite`. If the quote is ambiguous, select a proposal through the core API. Removing a citation requires `uncite`. See the [file contract](05%20TuskDB%20interface%20specification.md#10-access-protocols).

## Write protocol

All writes are commits: one database transaction that checks the writer’s preconditions, applies a list of updates to the tenant’s one history, and either lands whole or returns a conflict. Long agent work happens on a snapshot: its changes stay with the client, invisible to others, until it commits them.

### Snapshots

A read says which commit it answered from, and a listing also returns an opaque snapshot token. Like a transaction under snapshot isolation, a client that passes it back keeps reading the same state, and a commit on top of it is rolled back if someone else changed the same rows since. The answer to a commit is the snapshot with that commit added, so a writer sees its own commits and nothing of the others until it reads the newest state again. The server keeps nothing for a snapshot: there is nothing to open, close or clean up, and history keeps the state readable. Body blobs are uploaded before the commit. They wait for it for a day, and become visible only when a commit references them.

### Commit

```
commit(snapshot, preconditions[], updates[], message, idempotency_key)
  → { commit: c50 }
  → 409 { error, entry, changed_at, base }
```

| Precondition | Passes when | Northwind use |
| --- | --- | --- |
| head-at (later) | No commit has landed since a given commit | Strict serial edits of a whole page set |
| entry-at | An entry still has the version the writer read | c50 requires northwind-battery-roadmap as of c43 |
| absent | No live entry, slug or alias has the name yet | Creating solid-state-battery, or claiming “Northwind”, once |

Updates: put (body and optional block map), set-properties, set-label, move, delete, add-relation, remove-relation, add-alias, remove-alias, merge, cite, uncite, put-representation, put-embeddings, revert, unmerge. Later: put-block, remove-block and split. A schema version needs no precondition, because every commit is checked against the catalog version it records, and adding a relation that already exists is refused by the update itself.

### Conflicts and isolation

- Conflicts are reported immediately, never merged silently. A 409 names the entry, the writer’s base and the commit that changed it. The writer still holds its own draft, reads the entry again and commits on top of that. Keeping the refused updates on the server as a **rejected submission**, as Plan 9’s wikifs kept refused edits beside a page’s history, is a later item: a draft is the writer’s to keep.
- By default the commit engine rolls a commit back when someone else wrote, after the writer’s base, a row the commit changes: an entry, a block’s text or citations, a relation or a name. The first committer wins and no update is lost; the writer’s own earlier commits count only when they are not in its snapshot, so two agents that share an account still see each other’s conflicts, and adding a relation does not change either entry, so writers linking to one hub entry never collide. Two writers that put the same page do collide; put-block, a later item, would let writers of different blocks avoid that. Writers can guard entries they only read with `entry-at` checks. These protect entry versions only. Concurrent changes to separate relations can still produce write skew.
- Retries with the same idempotency key return the original result, so a timed-out agent can safely retry.

### Visibility

A commit is durable once it commits; reads of the metadata show it at once, and search shows it once its index has applied it, and the client library sends the latest commit it has seen with every read, so a client’s reads never go back in time. Every read accepts `min_commit`, so a writer can read its own writes from any access protocol, waiting for slower projections if needed. There are no branches: workstreams share the tenant’s one history, isolated by snapshots and given their own selections by entry queries. Review before a change lands is the upper layer’s workflow: it keeps the proposed updates, shows them to a reviewer, and commits them with `entry-at` checks on the versions the reviewer saw; if anything changed meanwhile, the commit is rolled back.

## Read and query operations

Entry queries return exact sets at a snapshot. Graph reads retain edges, ranked search reports index progress, and the change feed tells writers what changed.

| Operation | Answers | Exact or ranked | Example |
| --- | --- | --- | --- |
| `read`, `resolve` | One entry, by ID, slug or alias, following redirects | Exact | `resolve(name: "Northwind")` → `ent_nw` |
| `query` | Entries, fields, counted values or directory children after filters and relation hops | Exact | `/entries/energy/batteries/develops/` |
| Graph query | Patterns with several unknowns, multi-hop paths | Exact | Partners that develop the same technology as each other |
| Search | Entries and blocks that match a text query, or that lie nearest a query vector the caller supplies | Ranked (BM25 over stored text; similarity over the embeddings the upper layer inserted) | `search(text: “solid state cells”)` → `solid-state-battery`, ranked first |
| Change feed | Commits and mechanical events since a cursor | Exact | `source.revised`, `anchor.status_changed`, `upstream_changed` |
| History | Any entry or entry selection at any commit; one entry’s commits | Exact | `/@c43/entries/northwind-battery-roadmap.md`, `/history/northwind-energy/` |

### Entry queries

An `EntryQuery` starts with visible live entries. A filter retains matches. A follow step returns distinct readable neighbors. The same query service handles an empty sequence, a directory listing, a named member and a chain of relation steps. Applications choose grouping fields for ordinary browsing. Stored facts determine membership.

A file can occur under several topics. Opening any occurrence reads the same entry ID and version at that snapshot. A save of an editable member goes to that ID with the version the writer saw. The [partner walkthrough](#walkthrough-finding-northwinds-battery-partners) shows both operations.

### S3 gateway (later)

The gateway starts read-only. `ListObjectsV2` uses the same layout and query for complete entry directory prefixes. `GetObject` checks membership before reading. Continuation tokens preserve the snapshot, layout and access checks.

```sh
aws s3 ls s3://tuskdb/entries/energy/batteries/develops=solid-state-battery/
```

When writes are available, replacement requires an ETag covering the ID, version and rendered bytes. The gateway checks membership and the ETag at a fresh head and commits with `entry-at` and `head-at`. Use the commit API for multi-entry changes.

### MCP tools

`describe`, `put_blob`, `resolve`, `search`, `read`, `read_blob`, `query`, `graph`, `history`, `lookup_quote`, `provenance`, `explain` (the plan for a structured entry query), `commit`, `capture`, and the file-tree calls `ls`, `read_file` and `write_file`. A `put` may carry a small body and its block map in the call itself (it is still stored as a blob) and a `cite` may carry a quote instead of a proposal, so an agent can write a cited page in one call. Writes, moves, deletes and citations are updates inside `commit`, so every change goes through the commit engine. The tools are generic: they expose TuskDB operations, not a fixed ingestion workflow.

### Search as infrastructure

- TuskDB computes no embedding. The upper layer computes vectors with its own model and inserts them with `put-embeddings`, each for a block, a whole entry or a span of a representation, in an embedding space the tenant registered: a name, a dimension and a distance.
- TuskDB stores the vectors and computes similarity, as a vector database does: `search` takes a query vector and a space and returns the nearest targets. A text query is answered by the text index. TuskDB cannot turn text into a vector, so a caller that wants both sends both, and the two rankings are fused.
- A vector is bound to the text it was computed from. A replacement becomes visible at its commit. Historical reads and projection replay use the latest matching vector visible at their snapshot. When a block’s normalized text changes, its old vector is no longer served. `/entries/system:missing_embedding=<space>/` lists entries missing a current vector in that space for any mapped block, or for the whole body when there are no mapped blocks. Entries without bodies and spans of representations are outside this selection. A new model uses a new space.
- A search can take the steps of an [entry query](#entry-queries) and then ranks only the entries they select. The steps and the permission filter apply inside the search, never after the top-k cut.
- Results report the commit they reflect.

## Semantic file system ideas

TuskDB combines field and value navigation from semantic file systems (SFS) with the distinction between matching entries and useful refinements from [A Logic File System](https://www.usenix.org/legacy/publications/library/proceedings/usenix03/tech/full_papers/padioleau/padioleau_html/main.html) (LISFS). A path can also follow an edge to change the subject. The [namespace study](research_notes/namespace.md) compares the models and tests them on Northwind.

| SFS idea | In an SFS | What we build | Where in this design |
| --- | --- | --- | --- |
| 1. The path is the query | `ls /sfs/author:/Northwind/` lists matching files | Field discovery lists conditions. A condition keeps matching entries. A bare relation leads to its targets | Read and query operations |
| 2. Organize without moving files | Files stay where they are; directories hold symlinks | Content-addressed blobs that never move; all paths are virtual | The design in one page, Files and frontmatter |
| 3. Transducers per file type | A program per file type extracts attributes | The place for what a transducer produces: representations and properties on each representation, inserted by the upper layer’s extractors and labelled by producer and version. TuskDB runs no transducer itself | Sources and raw-file mapping, Operations |
| 4. Directories computed when opened | A directory shows the index’s current answer | Each listing uses a snapshot. A historical prefix selects a commit explicitly | Read and query operations |

### What a semantic file system is

[Gifford et al. (SOSP 1991)](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf) added search by content to an ordinary file system without moving any file. A transducer for each file type extracts `field:value` attributes into an index. Opening a virtual directory runs the query that its path spells out.

```
# two real files, saved wherever their owner put them
/home/ana/reports/northwind-battery-2026.pdf
/home/ana/mail/inbox/0910.eml          From: cto@northwind.com

# what the transducers put in the index
northwind-battery-2026.pdf  ← pdf transducer   author: Northwind   year: 2026
0910.eml                    ← mail transducer  from: cto@northwind.com

# the path is the query
$ ls /sfs/author:/Northwind/
northwind-battery-2026.pdf -> /home/ana/reports/northwind-battery-2026.pdf
```

The email has a different field and value, so this listing misses it. TuskDB can link both records to a shared identity. A citation can also identify the passage on page 4.

### The mapping at a glance

![SFS field navigation, LISFS refinements and relation traversal in one namespace](images/01-sfs-mapping.png)

### Idea 1. The path is the query

| Question | Path component | What it reads | Result |
| --- | --- | --- | --- |
| Which entries are in energy? | `domain=energy/` | A scalar property on each entry | Entries with that value |
| Which partners develop LFP? | `develops=lfp-battery/` | A link to the LFP entry | Matching partners |
| What do the partners develop? | `develops/` | All visible links of that type | Distinct technology entries |

A condition is one component. Slashes between conditions mean AND. A bare relation changes the subject of subsequent conditions. A scalar property has no destination. The [namespace study](research_notes/namespace.md) explains which rules come from LISFS and which are TuskDB choices.

Read the [analyst’s query for technology pages](#read-the-technology-pages) from left to right. The first two components use Acme’s layout. The others name their fields explicitly.

| Path component after `/@c53/entries/` | Effect on the selection |
| --- | --- |
| `energy/` | Keep entries with domain `energy` |
| `batteries/` | Keep entries linked to `batteries` by `in_topic` |
| `works_with=northwind-energy/` | Keep Northwind’s partners in that topic |
| `develops/` | Return the distinct technologies those partners develop |

An entry with no visible grouping value stays accessible as a file at the current level. With no layout, a listing simply pages members. Use `ls .fields/` to discover fields at the current selection. After `energy/` the domain is fixed, so `domain` drops out of discovery. A relation can still have other targets. For example, after `topic=batteries/` a reader can still add `topic=transport/`. Ordinary recursive walks skip discovery.

Use `..` to retrace the path. Following `develops` in reverse can bring in other developers of the same technologies, including companies outside the original topic.

**The same request through the API.** To request only the technology entries in `develops/`, a client sends these four steps. The [values query](05%20TuskDB%20interface%20specification.md#entry-queries) supplies the conditions and counts in `.fields/develops/`.

```json
{
  "at": {"seq": "53"},
  "steps": [
    {"filter": {"namespace": "property", "name": "domain", "value": "energy"}},
    {"filter": {"namespace": "outgoing", "name": "in_topic", "value": "batteries"}},
    {"filter": {"namespace": "outgoing", "name": "works_with", "value": "northwind-energy"}},
    {"follow": {"direction": "outgoing", "name": "develops"}}
  ],
  "select": "entries"
}
```

The file codec expands the ordinary names to the same predicates as `property:domain=energy/outgoing:in_topic=batteries/`. The service binds names and redirects at the snapshot, checks access on every edge and emits one parameterized statement per selection page. It normalizes filters only between hops. See [Entry queries](05%20TuskDB%20interface%20specification.md#entry-queries) and [Entry namespace](05%20TuskDB%20interface%20specification.md#entry-namespace).

**Search folders.** An SFS also answers content queries through paths, because its transducers index the words of each file. TuskDB’s counterpart is `/search/<question>/`, answered by the text index, ranked by BM25, instead of an exact word match:

```
$ ls "/search/northwind energy density target/"
01-northwind-battery-roadmap.md   02-northwind-battery-report.md
$ cat "/search/northwind energy density target/.hits"     # per result: block, score, and the commit indexed
```

The numeric prefix is the rank. The rest of the filename uses the entry slug, here `northwind-battery-report` for source `src_9f`. A listing keeps its ranked IDs and versions. If a later lookup finds a different slug at that rank it returns `not_found`. A search folder is read-only, filtered by the reader’s permissions inside the search, limited to the top 20 results, and reports the commit its index reflects. Under `/@<commit>/` it is refused, because the indexes hold only the current state. Entry queries return exact results at a snapshot. Ranked folders keep their index watermarks. A path carries words, not a vector, so a search folder uses the text index only; similarity over inserted embeddings is the `search` operation with a query vector.

### Idea 2: organize without moving files → content-addressed storage

In S3, bytes are stored once under their hash and never moved. Every name a person or agent sees is a row in the metadata layer.

| What a reader sees | Where it really is |
| --- | --- |
| `/entries/northwind-energy.md` | Entry `ent_nw` (metadata rows) + body blob `t/acme/b/3f/a9/…` |
| `/raw/reports/northwind-battery-2026.pdf` | Source `src_9f`, current revision r2 → blob `t/acme/b/c3/d4/…` |
| `/entries/works_with=northwind-energy/` | A selection computed from relations |

So reorganizing never touches S3. Renaming Northwind Energy to Northwind Energy Inc. is one transaction: the slug changes, the old slug becomes an alias, and every link still resolves. In a plain folder on S3 the same rename would copy and delete each S3 object (S3 has no rename) and break every page that linked to the old path.

### Idea 3: transducers → inserted representations

In an SFS the file system runs a transducer for each file type. TuskDB runs none: extracting text from a PDF or a recording is the upper layer’s work, done with whatever tools it chooses. What TuskDB keeps from the idea is the place for the result. An extractor inserts two things with `put-representation`, both keyed by (blob hash, producer@version, config hash):

- a **representation** blob, such as the extracted text with page positions;
- **extracted properties**, stored in the representation’s `extracted` object, such as `extracted.title: NW-BATT-ROADMAP_final_v3`.

Extracted properties are kept apart from properties that writers commit. When a person sets `title: Northwind battery report`, inserting a new representation updates `extracted.title` only. Use `/entries/extracted:author=Northwind%20Energy/` for the extracted author or `/entries/outgoing:about=northwind-energy/` for the relationship a writer recorded.

### Idea 4: directories computed when opened → queries evaluated at a commit

An SFS directory shows whatever the index holds at that moment. Each entry query uses the snapshot it is given, or else the latest applied commit. A prefix of `/@<commit>/` selects that commit explicitly.

```
$ ls /@c43/entries/system:cited_source_id=src_9f/        # what cited the report in September
northwind-battery-roadmap.md
```

The listing cursor pins the snapshot, including the reader’s own commits in it. A later file open checks membership again. To keep several operations on c43, use the same historical prefix throughout. Current permissions and redactions still apply. What the caller may no longer read is missing from the next page.

One entry’s past is browsable the same way. `/history/northwind-energy/` lists one file per commit that changed that entry (`c44.md`, `c45.md`, …), each the entry as it stood after that commit. Plan 9’s wikifs served a wiki’s page history as directories in the same spirit; here the listing is computed from versioned rows, so it needs no copy of old pages and stays consistent with `/@<commit>/`.

**A mount reads one snapshot.** Opening a directory in an SFS shows the index as it is at that moment, so two listings can disagree. A TuskDB mount holds one snapshot, and every listing and file read is answered from it: its base commit plus the mount’s own commits. In `follow` mode it moves forward between operations, so each answer is consistent in itself; holding one state across a long task needs `pinned` mode, which is a later item. Search folders are the one exception: the search indexes hold only the current state, so a search folder reports the commit it reflects instead of following the mount. `/.tuskdb/snapshot` names the commit.

| Mount mode | The base moves | Use |
| --- | --- | --- |
| `follow` (default) | To the latest commit, whenever no file is open for writing | People, and agents that want current pages |
| `pinned` (later) | Only when the client writes to `/.tuskdb/refresh`, or after a conflict | A long task that must read one consistent state |

Each changed save is one commit, and it carries `entry-at` for the version of the entry the file was last read at. So a save never overwrites a change the writer did not see, even when the mount moved on while the file was open in an editor. A conflict fails the close; the editor still holds the text. An editor’s temporary files are kept by the mount and never committed, and a save that changes nothing commits nothing. A change that must land in several entries at once uses the commit API.

### Writing through the file system

Writers can edit a live, losslessly rendered member at any depth. Removing a `develops` edge can change a fresh listing without changing the open page. An authorized save still addresses the original ID and version. A writer cannot move a file between query results to change its relationships. Use explicit updates to reclassify entries. See [file saves](05%20TuskDB%20interface%20specification.md#file-saves). An explicit create supplies slug, kind and properties. File creation supports an unfiltered selection or matching kind and property filters. Rename and delete require an unfiltered live selection. Use `commit` for other cases.

```
$ cat >> /entries/northwind-battery-roadmap.md
Pilot lines start in 2027.[^p] ^b8

[^p]: src_9f/r2 "Pilot lines in Osaka start in 2027"
$                             # on close, one commit: put + cite(b8, src_9f, r2, the quote)
```

| In the saved file | Becomes |
| --- | --- |
| The body | The file codec removes the paragraph markers and citation markup, computes ranges in the resulting UTF-8 bytes and sends `put(body, blocks)` |
| A footnote definition `[^x]: <source>/<revision> "<quote>"`, referenced from a block | `cite` for that block, checked like any other; the definition line is not stored |
| A footnote reference that TuskDB rendered, such as `[^s1]` | Nothing: rendered citations are not stored in the body, so copying or losing one changes nothing. Labels of the form `s1`, `s2` are reserved for them |
| Frontmatter | For a new entry, supply kind and properties. For an existing entry, header edits are ignored by default. In patch mode only `properties` can change |
| A cited block missing from the file | The save lands and the citation is recorded as dropped; removing it for good is an `uncite` through the commit API |

The translation lives in the file protocol, not in the core: the commit engine still never reads meaning out of a body, and a citation asked for in a file passes the same quote check as one sent through MCP. Files can add checked citations but never remove them, for the same reason a file write can never delete a relation.

**The file system does not need a mount.** Many agent sandboxes cannot mount a file system, so the file tree is first a set of paths with a codec, and a mount is one way to reach it. MCP and HTTP serve the same tree through `ls`, `read_file` and `write_file`: the same paths, the same rendered files, and a `write_file` replacement carries the original `read_file` binding through the same codec, footnote citations included. The FUSE mount (NFS on macOS) runs the same codec on the client over the core API, and its files behave as those calls do.

### What we do not take, and what we add

| From SFS, we do not take | Because | Instead |
| --- | --- | --- |
| Attributes stored on the files themselves | They are lost on copy, zip, git and S3 upload | All fields live in the metadata layer |
| Identity by string match | “Northwind” and “cto@northwind.com” never meet | Permanent IDs, aliases and merges |
| Whole-file answers | Claims need passages | Blocks and anchors |
| Inferring facts from file moves | A path can include computed citation status or several relation hops | Edit existing files by ID. Change classifications explicitly |
| Content queries by exact word match | “solid state cells” and “solid-state battery” never meet | Search folders ranked by BM25 over tokenized text; matches by meaning through `search` with a query vector |
| Directories that change within one listing | A long task reads a mix of states | A mount reads one snapshot at a time; `pinned` mode (later) holds one snapshot for a long task |
| An index that silently lags | Answers must be reproducible | Queries pinned to commits; history kept |

Use `query` for distinct entries, `graph` for edges and intermediate nodes, and `search` for ranked matches. Only ranked text search uses `/search/`.

## Permissions

Grants apply to a tenant, or to one kind of entry with one access label, and every derived surface applies one rule: a relation is visible only if both of its ends are visible to the reader. Counts, rendered frontmatter, directory children, search results and S3 listings are computed per principal.

### Identity model

| Record | What it is | Example |
| --- | --- | --- |
| Principal | A person or a service | Bob; `ingest-agent` |
| Credential | A key or token that narrows a principal’s rights: for each permission, the kinds it covers | One credential of `ingest-agent` lists `write` on Summary and Source, and `read` on every kind |
| Snapshot token | What a client has read, for its next read or commit | c42 plus its own c45 |

An agent acting for Bob uses a credential of Bob’s that lists only what the agent needs. A permission the credential does not list is refused, and one it lists still reaches no further than Bob’s own grants, so the agent can never read or write more than Bob.

The permissions are `read`, `write`, `represent` (insert representations), `embed` (insert embeddings) and `admin`. None implies another, so an extractor that holds `read` and `represent` cannot edit a page.

### Access labels

Every entry, sources included, carries one access label from a small set the tenant registers, such as `internal` and `confidential`. A principal reads an entry only if one grant covers both its kind and its label. So Bob can be given confidential entities without other confidential pages. Labels are how a tenant restricts a set of entries without per-entry grants, and because the set is small, caches can still be keyed by permission class.

- A source gets its label at capture, from the capture call, or the label `default`. An entry gets its label from `put` and changes it with `set-label`.
- A citation is derived data and follows the both-ends rule: a reader who cannot read the source sees neither the quote nor the source of that citation.
- Which labels may quote which is the upper layer’s rule to apply: it sees the label of the page and of the source when it cites. TuskDB keeps the two apart for readers, and `/entries/system:cited_source_id=<source>/system:access_label=<label>/` lists the pages with one label that cite a source.
- A read at a past commit, or under `/history/`, is authorized against the entry’s current kind and label, whatever that version had. So a new label or kind applies to the whole history of a page: a stricter one closes it and a looser one opens it. Which label a page should carry, and what a relabelling exposes, is the upper layer’s decision; redaction removes old versions that must not follow.

### The derived-data rule in the example

Bob (`bob`) may read entries labelled `internal` but not `confidential`. Suppose Factorial Energy is relabelled `confidential` after `c53`. Even when Bob revisits `c53`, current permissions apply.

| Surface | Without the rule | With the rule |
| --- | --- | --- |
| Condition counts in `/entries/works_with=northwind-energy/.fields/develops/` | `develops=solid-state-battery` counts both partners | `develops=solid-state-battery` counts one partner and `develops=lfp-battery` is absent |
| Northwind’s `outgoing.works_with` in the file header | Lists both partners | Lists only `quantumscape` |
| Search top-k | Hidden hits removed after ranking: 2 results instead of 10 | Filtered inside the search: 10 visible results |

A future query cache must distinguish tenant, normalized steps, remaining action budgets, selection options, snapshot and effective access. Cached file listings also depend on the layout and short names. A relabel, grant change, redaction or erasure can invalidate even a historical result. Recheck visibility before reuse.

## Operations

Applications insert representations and request erasure. TuskDB runs garbage collection by fixed rules. All of this relies on immutable content in S3 and the references recorded in the metadata layer.

### Representations

TuskDB does not open, parse or process a raw file. An extractor in the upper layer reads the bytes, produces text (and, where it can, a layout map and properties) and inserts the result with `put-representation`. TuskDB stores it, checks quotes against it, and re-anchors citations when a later revision gets one.

```
capture(origin: raw/reports/northwind-battery-2026.pdf, bytes)        # stored as r1; nothing else happens
put-representation(src_9f/r1, producer: pdf-text, producer_version: "3", config_hash: 7e1c, text, layout, extracted)
```

A representation is keyed by (blob hash, producer, producer version, config hash). `pdf-text@3` is shorthand for two fields. The producer name and version are labels the extractor gives itself, and the config hash covers whatever shaped the output, such as the model, prompt and parameters of an LLM-based extractor. A key names one output for good: inserting the same key with the same content does nothing, and with different content it is refused, so a representation that a citation points to never changes. Which files to extract, with which tools, and when to extract them again with better ones, is the upper layer’s to decide. A new representation of a later revision triggers re-anchoring. All revisions sharing an input blob can use its representations, subject to the named source’s current permissions and erasure state.

### Garbage collection

A pending blob becomes eligible for collection once every upload hold has expired, so uploads that never commit are cleaned up. A committed blob is deleted only after it is retired, by erasure or redaction.

### Erasure

Erasing a source closes access through that source at every commit. TuskDB redacts the anchors, preserves the citation history and emits `source.erased` with the entries and blocks that cited it. Another authorized source with identical bytes retains its own access. Only the last holder’s erasure removes the shared representations and their vectors. Collection then deletes the retired blobs. With per-blob keys enabled, the key manager destroys keys for unshared inputs after the erasure commit. [The data design](04%20TuskDB%20data%20design%20IEEE%201016.md#92-erasure) has the steps.

Erasing a source does not by itself remove the pages written from it: their text is the writer’s, and old versions stay readable at past commits. A **redaction** removes that text. It is an admin operation, recorded as a commit by process:erasure, that names entry versions; for each, the body is retired and the properties and block map are emptied, while the entry’s identity, relations and citations stay, so history keeps its shape and a read of that version says it was redacted. Which versions to redact is not TuskDB’s decision, because what counts as derived from a source is a judgment. `source.erased` names every entry and block that cited the source; a writer commits new text for the live pages; whoever carries out the erasure then orders the redaction of the earlier versions that must go, including any that used the source without citing it, which TuskDB cannot find. A redaction removes whole versions, the live one included if the order names it: TuskDB does not write body text, so it does not blank single paragraphs, and a redacted live page reads as redacted until a writer commits a new body.

## Key design decisions

Each decision below trades simplicity for one of the requirements R1–R5. The table records what was chosen, what was rejected, and why.

| Decision | Chosen | Rejected alternatives | Why |
| --- | --- | --- | --- |
| Where truth lives | Metadata layer for fields, identity, citations and history; S3 for bytes | Markdown files on S3 as the truth (via a mount); a graph database as the truth | Files cannot give multi-page transactions or identity (R2, R3); a graph database does not store raw files or move between clouds easily |
| How a block is addressed | A writer-supplied ID and UTF-8 range on the entry version | Recognize Markdown markers in the commit engine | A structured editor and a file client can address the same text without sharing an editor format |
| How bytes are stored | Immutable, named by content hash | Files edited in place under readable paths | Old versions must survive (R4, R5); S3 has no rename, so readable paths would make every reorganization a mass copy |
| Which database | One metadata implementation with a conformance suite, on SQLite, DuckDB and PostgreSQL drivers. SQLite is the default, in a single binary; one database holds every tenant | One fixed database; a separate provider per database; a database per tenant; an interface with no conformance suite | The default needs no database server: SQLite’s single writer serializes all tenants’ commits, which the expected commit rate allows. PostgreSQL takes an advisory lock per tenant, so tenants commit in parallel. One implementation keeps one code path, and a database becomes a driver by passing the suite, not by being on a list |
| Who extracts content from raw files | The upper layer. TuskDB stores raw bytes and the representations an extractor inserts, and never opens a raw file | Processors, a job queue and a processor registry inside TuskDB | Choosing and running extractors is management of content, not storage of it. Without them TuskDB holds no untrusted parser, and any tool in any language can supply the text |
| Who computes embeddings | The upper layer computes and inserts them; TuskDB stores them and computes similarity, as a vector database does | An embedding model inside TuskDB | Choosing and running a model is management of content. Storing vectors and finding the nearest ones is storage and query, and doing it here lets permission filters run inside the search |
| How provider features are used | S3 Vectors, S3 Metadata and similar only as projections | Building on them as the source of truth | Portability to R2, MinIO and GCS; projections can be rebuilt elsewhere |
| Concurrency | Optimistic commits: lost updates prevented by default, checks on what was only read chosen by the writer | Locks; making every writer work serially, with `head-at` on every commit | Locks do not work across machines on S3; serial writers would stall hundreds of agents, while commits themselves are short and apply one at a time per tenant; preconditions let each writer choose how strict to be (R2) |
| Citations | Created only by `cite`, which checks the quote | Free-text citations in frontmatter | An unchecked citation can point to text that does not exist (R1) |
| Frontmatter on write | Read-only by default, patch on request | Read-write, where a missing key deletes | Agents rewriting a page would silently delete relations and citations |
| Merges | A redirect for the merged ID, with its relations, aliases and slug moved in the same commit; undone by revert or unmerge | Rewriting the links inside page bodies | A wrong merge must be reversible (R3) |
| Judging meaning | Left to writers; TuskDB emits events and statuses | An LLM inside TuskDB decides contradictions and merges | Keeps TuskDB predictable and auditable; any pipeline can be the judge |
| Querying | One entry namespace with filters and traversal | Separate browse and query trees | Clients can refine any selection and save the member they opened. Graph reads retain edges and search ranks matches |

**Why now.** Agents now run for hours and update hundreds of pages. Content-addressed blobs need nothing from storage beyond get, put, delete and list, so the bytes can live in any S3-compatible store while a commodity transactional database provides the commit point. MCP gives agents one way to reach tools.

## Related work and positioning

Each capability exists somewhere already; no single system found combines span-level provenance, safe concurrent writers, first-class identity, full history and open access protocols on object storage. That sentence, and not “state of the art”, is the claim this design can defend today: the database cannot yet serve requests, no public benchmark measures these properties, and several systems lead on single capabilities. The comparison with existing systems, as of December 2026, is in [reports/TuskDB state of the art comparison.md](reports/TuskDB%20state%20of%20the%20art%20comparison.md). Graph-RAG systems and semantic search layers fit on top of or beside TuskDB rather than replacing it.

| Work | What it does | What we take | What it lacks for our goals |
| --- | --- | --- | --- |
| Karpathy LLM Wiki; [microsoft/llmwiki](https://github.com/microsoft/llmwiki) | Markdown pages (entities, concepts, sources) maintained by an LLM | Page-based knowledge; ingest, query, lint loop | Lock files, append-only updates, one-way links, provenance per page only |
| Semantic file systems (Gifford 1991) | Transducers extract attributes; virtual directories are queries | A place for what transducers produce; field and value navigation | The prototype used file links and had no transactional history |
| [LISFS](https://www.usenix.org/legacy/publications/library/proceedings/usenix03/tech/full_papers/padioleau/padioleau_html/main.html) | Paths express conditions, listings suggest useful refinements | Keep ungrouped members visible and distinguish narrowing values | TuskDB retains shared values for discovery and leaves taxonomies to applications |
| [Sparklis](https://ceur-ws.org/Vol-1272/paper_39.pdf) | Guided changes of query focus | Follow relations to a new subject | TuskDB exposes bounded steps and snapshot reads |
| [Plan 9 wikifs](https://plan9.io/magic/man2html/4/wikifs) (Bell Labs) | A wiki served as a 9P file server: pages are numbered and named through a map, every version is kept, writes are whole pages checked against the version the writer started from | Files as a view of a store that is not files; stable numbers with names that resolve to them; optimistic whole-page writes; history browsable as directories | History per page, not per commit; no sources, citations, relations or queries; authors are client-supplied text |
| Open Knowledge Format (OKF) | Markdown + YAML exchange format with `type`, `sources`, `generated` | A reference for the shape of rendered files; the core does not depend on it | No storage, query or access control by design |
| Sanity Content Lake | Schema-less store, immutable IDs, transactions with revision checks | Preconditions on revisions; weak and strong references | Not built for sources, anchors or knowledge kinds |
| Palantir Ontology | Object, link, action and interface types; governed edits | Interfaces, shared properties, two-sided link types | Closed platform; no raw-file anchoring |
| lakeFS, Dolt, TerminusDB | Versioned files, tables or graphs with commits and branches | Commits and reads pinned to a commit; not branches, which add no write throughput when everything merges into one history | Not knowledge entries with identity and citations |
| [GraphRAG](https://www.microsoft.com/en-us/research/blog/moving-to-graphrag-1-0-streamlining-ergonomics-for-developers-and-users/) | LLM-extracted graph with community summaries; batch update command | Global summaries as an upper-layer pattern | Single pipeline; chunk-level provenance |
| [Graphiti](https://help.getzep.com/graphiti/graphiti/searching) | Temporal graph; hybrid search; edges keep their source episodes | Valid time (open question) | Episode-level provenance; LLM-judged invalidation; one writer pipeline |
| [Cognee](https://pypi.org/project/cognee/1.4.0.dev3/), Mem0 | Memory APIs (remember, recall, forget) over graph and vector stores | Simple surface for upper layers | Own the pipeline; no revision-level provenance |
| [Acropolis](https://grc.iit.edu/papers/2026/pawar-2026-acropolis-1f2a.pdf) (IEEE eScience 2026) | Indexing inside HPC storage; per-file summaries; one MCP search tool | Keys for extracted content that include the extractor’s configuration | Answers are paths; no authored knowledge, writers or access control |
| [Meerkat Recall](https://docs.rkat.ai/recall/architecture/living-wiki) (as documented; its maker and release status are not stated) | A “living wiki” with statement-level citations by byte offset and quote hash on immutable document revisions, an entailment check per statement, and views marked dirty when a source changes | The closest neighbour on R1 and R4; confirms pinning a citation to a stored revision | One reconciler per space; no documented reversible merge, erasure or file interface. It checks support and refuses uncited text, which TuskDB leaves to writers |
| [llm-wiki-compiler](https://github.com/atomicstrata/llm-wiki-compiler) | Claims cite a source file and line range; source hashes; fresh, stale and orphaned states; a review queue | Staleness states that writers can see | Plain files under one project lock; no remote store or permissions; impact at page level |
| [TigerFS](https://github.com/timescale/tigerfs) (Timescale) | A file system over PostgreSQL: chained path segments pushed down to one SQL query, ACID writes, a history folder per file | The nearest file interface; its record that editors save in several steps | No view of the whole tree at one point in time, no conflict detection, no search; history needs TimescaleDB |
| [W3C Web Annotation](https://www.w3.org/TR/annotation-model/); [Hypothesis](https://web.hypothes.is/blog/fuzzy-anchoring/) | Selectors for a passage (position, quote with context) and fuzzy re-attachment when a page changes | The anchor model and its statuses; the lesson that a fuzzy match can land on a lookalike passage, which is why TuskDB saves the candidates and leaves the choice to writers | Annotations on live pages, not on pinned revisions; no model of derived claims |
| [Anthropic Citations](https://platform.claude.com/docs/en/build-with-claude/citations) and the equivalents of other model vendors | Citations guaranteed to point into the documents of one request | The guarantee, by construction, that a quote exists | Scoped to one request: nothing is stored, pinned or re-anchored; PDFs are cited by page |
| [Wikidata](https://www.wikidata.org/wiki/Help:Merge) | Permanent IDs, aliases, and merges that leave a redirect | The identity model | Inbound links are rewritten later by bots; there is no one-step unmerge |
| [XTDB](https://docs.xtdb.com/intro/what-is-xtdb.html), [Datomic](https://docs.datomic.com/operation/excision.html) | Immutable history with reads as of a time; erasure and excision | Versioned rows; erasure in two phases, logical first and physical later | XTDB also keeps valid time, which TuskDB leaves open; neither has citations or knowledge kinds |
| [Anthropic memory stores](https://platform.claude.com/docs/en/managed-agents/memory); [Letta memory](https://docs.letta.com/v1-sdk/memory/memory-blocks) | File-shaped agent memory; a hash precondition per memory; immutable versions with redaction | File-shaped access for agents; redaction that keeps the audit trail | No multi-entry commits, sources or citations |
| [Zep access control](https://help.getzep.com/attribute-based-access-control) | Source attributes inherited by derived nodes, edges and summaries, and applied to search | Filtering derived data by the reader | Proprietary and read-side; labels are inherited automatically, which TuskDB leaves to writers |
| [Zhang 2026](https://www.sciltp.com/journals/aiet/articles/2608004851) (known here from its abstract), [PACMI](https://arxiv.org/abs/2610.05732), [PolyGraph](https://arxiv.org/abs/2610.17719) | Research that invalidates derived claims across several hops of a dependency graph when a source changes or is retracted | Evidence that provenance per claim is more reliable than a flat list of sources | Prototypes; TuskDB propagates one hop, from a source to the blocks that cite it |

**Positioning.** TuskDB is the layer graph and memory systems write to. A Graphiti-style pipeline becomes one writer among many, its graph becomes a projection of committed relations, and its answers can cite spans in specific source revisions instead of whole documents.

## Target customers and selling points

TuskDB is the trust layer for knowledge that agents write: traceable, consistent, auditable and open. It is worth most where many agents write and someone must answer for the result.

### Selling points

1. **Every cited claim traces to the exact passage in the exact source revision.** Every quote is checked to be in its source when the citation is made, and source changes flag affected blocks automatically. Whether the quote supports the claim stays the writer’s judgment.
2. **Many writers, one consistent knowledge base.** Atomic multi-entry commits, explicit conflicts, safe retries.
3. **Identity that survives renames, aliases and merges.** Links, queries and citations keep resolving.
4. **Full history, audit and erasure.** What the knowledge base said at any commit, who changed it, which source it relied on, and deletion that lists everything that cited the source.
5. **Open and portable.** File and entry queries through HTTP and MCP, a FUSE mount and a choice of ingestion pipeline. The S3 gateway comes later.
6. **Find and edit connected pages with file commands.** An agent can select partners that develop LFP, follow their links to other technologies and edit a shared page with a version check. At a historical commit the same path shows the earlier relationships, subject to current permissions and redactions.

In the running example, one auditor question is answered by points 1 and 4: block `b7` → commit c50 by `gardener-agent` → anchor A7 (exact, page 4) → raw PDF r2 → the earlier claim at c43, citing r1.

### Customers

| Segment | Role | Buys |
| --- | --- | --- |
| Enterprise platform teams building a shared company brain | Primary | Safe concurrent writers (2), identity (3) |
| Regulated organizations: finance, pharma, legal | High-value subsegment | Provenance (1), audit and erasure (4) |
| Builders of memory, wiki and knowledge-base products | Adoption channel, through an open-source core that runs as one binary with SQLite | File-based navigation (6), openness (5) and 1–4 as infrastructure they need not build |
| Individuals and small teams | Not a target | Markdown in git plus a vector index is simpler and enough |

### Claims to avoid

- Better answers: retrieval and writing quality belong to the upper layer.
- State of the art: nothing is built or measured yet, and several systems lead on single capabilities.
- Checked claims: `cite` checks that a quote is in the source, not that the source supports the claim.
- Simplicity: the model has more concepts than files in git.
- Graph analytics: heavy multi-hop analysis belongs in a graph projection.

## Version 1 and later

This document describes the whole design. Version 1 builds the part every LLM wiki needs on its first day, as a single binary on SQLite. The rest stays designed and is built when a measurement or a customer calls for it. Two questions decide where a feature goes: is it TuskDB’s job at all, by the rule of mechanics, not meaning; and does version 1 fail one of R1–R5 without it.

### Whose problem is it

Each concern below is assigned to one side of the boundary with the upper layer.

| Concern | Kind | TuskDB’s part | The upper layer’s part |
| --- | --- | --- | --- |
| A cited block’s normalized text changes | Mechanical | Mark the citation stale, emit `citation.stale`, list it under `/entries/system:citation_state=stale/` | Decide whether the source still supports the new text; cite again or uncite |
| A rewrite drops a cited block | Mechanical | Let the commit land; mark the citation dropped, emit `citation.dropped`, list it under `/entries/system:citation_state=dropped/` | Restore the block, or uncite |
| A changed source leaves a citation with only approximate matches | Judgment about the evidence | Save the candidates and scores, list the entry under `/entries/system:anchor_status=fuzzy/` and preserve the original citation | Keep the original citation, review the claim, cite a new passage or uncite |
| A claim may be outdated or disputed | Application policy | Store, version and query application-defined properties such as `review_status` | Define the possible values, decide when to set them and run any review |
| A quote supports the claim it is attached to | Judgment | Check that the quote is in the source | Check that it supports the claim |
| A source is erased and pages were written from it | Judgment: what counts as derived | List every entry and block that cited it; redact the versions an order names | Rewrite the live pages; decide which versions go |
| A page quotes a source its readers may not read | Judgment: who may know what | Labels, grants, and hiding a citation from readers who cannot read its source | Give the page the right label; decide which labels may quote which |
| Many agents update one shared page | Judgment: how pages are cut | Report every conflict exactly; never merge text | Choose page granularity, such as one summary per source; merge after a conflict |
| A page used to write another page changes | Judgment about the effect on the second page | Emit `entry.updated` and expose recorded relations. Direct citations between page blocks are planned for a later release. | Follow the relations and decide whether the second page needs updating |
| A change is reviewed before it lands | Workflow | `entry-at` checks, so a reviewed change lands only on the versions the reviewer saw | Hold the proposed updates and show them to a reviewer |
| A derived page inherits its source’s restrictions | Judgment: what a page reveals | Labels on both, and hiding the citation from readers who cannot read the source | Label the page |
| When a fact was true in the world | Judgment | Relation properties can carry dates; first-class valid time is an open question | Decide the dates |
| The work of a refused commit | The writer’s draft | Say exactly what conflicted | Keep the draft and try again |
| Search answers are good | Judgment | Keep the text index current; store inserted vectors and compute similarity; filter both by permission | Computing embeddings, choosing the model, reranking and answer quality |
| A save through a mount overwrites a change the writer never saw | Mechanical | `entry-at` on the version the file was read at | Nothing |
| A page is relabelled | Management: who may see what | Apply the current kind and label to every read of the page, at any commit | Choose the label; redact old versions first if a looser label must not open them |

### Interface and management

TuskDB’s side of every area is an interface and a record. The decisions about using it are on the other side.

| Area | TuskDB provides | The upper layer or the operator manages |
| --- | --- | --- |
| Citations | `cite` and `uncite`; the states current, stale and dropped; anchor statuses with their candidates; the queries and events that list them | Whether a quote supports a claim; when to cite again, uncite or restore a block |
| Organization | Group visible entries, refine selections, follow relations, check membership and save by ID | Choose layout fields, decide what belongs under each topic and maintain classifications |
| Conflicts | Detection, and an exact report of what conflicted | Retrying, merging text, keeping drafts |
| Identity | Aliases, merge, revert and unmerge | Deciding that two entries are the same; reviewing merges |
| Sources | `capture`, revisions that are never overwritten, re-anchoring | What to capture, and when to capture it again |
| Extraction | Raw bytes on read; `put-representation`, which stores the text, layout and properties an extractor produced | Running extractors: which files, with which tools, and when to do it again |
| Embeddings | Embedding spaces, `put-embeddings`, similarity search over the stored vectors, the list of entries missing current vectors for their text targets | Choosing the model, computing the vectors, and computing them again when the text or the model changes |
| Access | Labels, grants, and their enforcement on every read | Which label a page or a source carries, who gets which grant, and what a relabelling opens or closes |
| Erasure | `erase source`, the list of what cited it, redaction of the versions an order names | What to erase and redact, and when; rewriting the pages |
| History | `truncate_history`, which removes history before a cut and keeps current rows, commit identities and sources | When to truncate and how far |
| Backup | Nothing. Commit IDs show when a restored database went back in history | Backing up and restoring the database and the object store, with the tools made for them |
| Load | One rate limit per tenant, and refusal with a retry-after hint when the service is full | Quotas, priorities between workloads, capacity |
| Review | `entry-at`, so a change lands only on the versions a reviewer saw | Holding proposed changes and approving them |

### What version 1 contains

| Area | In version 1 | Later, and what brings it in |
| --- | --- | --- |
| Deployment | A single binary; one metadata database for all tenants on SQLite (the default), DuckDB or PostgreSQL; blobs on the local file system or S3 | [Several servers](09%20TuskDB%20later%20several%20servers.md), when a deployment needs failover or read scaling |
| Writing | Commits, snapshots, conflict detection, idempotency; put with an optional block map, set-properties, set-label, move, delete, relations, aliases, merge, cite, uncite, put-representation, put-embeddings, revert, unmerge; `entry-at` and `absent` | put-block and remove-block, if the measured conflict rate on shared pages is high; rejected submissions; `head-at`; split |
| Citations | `cite` by quote or proposal, normalization, stale and dropped citations, re-anchoring with saved candidates, `upstream_changed` | Several matcher versions side by side; citing a block of another entry, so impact follows page-to-page derivation, if upper layers write pages from pages |
| Sources | Capture with snapshots; `put-representation` for content the upper layer extracted | Reference-only capture |
| Reading | read, resolve, entry queries with fields, counts, grouping, up to eight filters and four hops, history, provenance, the change feed, text search, registered embedding spaces and similarity search over inserted embeddings, graph reads to depth 4 as recursive queries | A graph engine, a query cache |
| File system | The file tree over MCP and HTTP (`ls`, `read_file`, `write_file`) and as a mount; one snapshot per mount, configurable layouts and editing through member paths, footnote citations, search folders, `/@<commit>/`, `/history/` | Pinned mounts; one commit over several files; the S3 gateway, read-only first |
| Operations | Garbage collection; history truncation; one rate limit per tenant | Nothing planned |
| Protocols | HTTP/JSON generated from the contracts, MCP, the file mount | The SQL endpoint; gRPC between servers and the Kafka copy of the feed ([Several servers](09%20TuskDB%20later%20several%20servers.md)) |
| Access | Operator accounts that manage tenants without reading them; principals, scoped credentials, grants on tenants, and on kinds with a label, the current kind and label applied to every read | Grants on single entries |
| Erasure | Retire at once, then delete; redaction of named versions | Per-blob keys and the key table, when erased bytes must be unreadable at once in backups |
| Storage | Entry bodies stored as blobs, like every other content | Small bodies kept inline in the metadata database, if reading bodies from object storage measures slow |
| Verification | The invariant checkers, property tests, the eight workflow scenarios, a seeded simulation of the commit path | TLA+ models and Jepsen runs, with [Several servers](09%20TuskDB%20later%20several%20servers.md), where they have something to find |

Version 1 keeps the traits, the contracts and the data model of the full design, so each later item is an addition and none is a rewrite.

## Drawbacks and open questions

The most serious risks are silent ones: identity mistakes that later commits build on, permission leaks through derived data, and lineage that is too noisy to act on. Each traces to a deliberate choice.

| Drawback | Caused by | Mitigation | What remains |
| --- | --- | --- | --- |
| Identity mistakes are costly to undo | First-class identity; merges are redirects | Merges reviewed by the upper layer before they are committed; revert, with the list of later commits that touched the surviving entry | Rows unmerge cannot move back cleanly need writer judgment |
| Permissions leak through derived data | Relations, counts and vectors span entries | Both-ends rule; per-principal counts; filtering inside search | Weaker caching; every surface must apply the rule |
| The metadata layer is the bottleneck and the real dependency | It is the commit point | Smaller commits; system commits batched; group commit later, only if measurements call for it | Without it, S3 holds only unnamed blobs |
| Read paths disagree right after a commit | Asynchronous projections | `min_commit`; results report their commit | Waiting costs latency |
| Lineage and anchors are approximate | TuskDB sees text, not meaning | Declared edges through `cite`; anchor statuses with saved candidates | Uses of a source that no one cites are invisible; a fuzzy status only lists candidates, and choosing among them is the writer’s work |
| Erasure spans two stores | Immutable, content-addressed blobs | Erased blobs are retired in the commit, so no read returns them, and deleted afterwards by collection | The bytes exist for a short time after the erasure, and for longer in copies the operator keeps |
| Many concepts | Breadth of capability | Layered API; defaults (no preconditions, schema off) | Concepts surface on conflicts and fuzzy anchors |
| Small blobs on S3 | Bodies and representations as separate blobs | Immutable blobs are cached; keeping small bodies inline in the metadata database is a later item, if reading bodies from object storage measures slow | A small representation still costs one storage request |

### Open questions

- **Valid time.** Graphiti records when a fact was true in the world, not only when it was written. Should relations carry first-class `valid_from` and `valid_to` that queries and history understand?
- **Graph projection.** Which engine serves multi-hop graph queries, and how far may it lag the commit log?
- **Per-principal caching.** Is caching by permission class enough, or do queries need per-principal materialization?
