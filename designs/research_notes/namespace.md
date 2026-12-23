# One namespace for browsing and querying entries

Design rationale and experiment · 22 December 2026 · Revision 5.0

An agent should be able to open a topic, narrow it to Northwind's partners, inspect the technologies
they develop and edit a company page without switching trees. **Keep one selection of entry IDs at
each step.** The path encodes how the agent reached that selection. A listing decides how much of it
to display. A file opens one member by identity.

The [interface specification](../05%20TuskDB%20interface%20specification.md#entry-queries) defines
the contract. This note explains the choices and reports the results of the
[SQLite experiment](namespace.sql), which runs independently of the Rust scaffold.

## What the papers contribute

[Padioleau and Ridoux, A Logic File System, sections 2–3](https://www.usenix.org/legacy/publications/library/proceedings/usenix03/tech/full_papers/padioleau/padioleau_html/main.html)
treat a directory as a question about files. Each property added to the working directory
contributes another condition. The slash between two conditions means conjunction. Reversing
them leaves the matching files unchanged. Their implementation also supports attributes such
as music genre and year. The spelling `field=value` below is a TuskDB choice.

The paper distinguishes three things that a conventional directory tends to conflate.

| LISFS concept | Meaning | Consequence for TuskDB |
| --- | --- | --- |
| Extension | All objects satisfying the current question | `select: entries` returns distinct readable IDs, including those grouped below the current directory |
| Increment | A condition that keeps some matches and eliminates others | Compute `narrows` before paging, relative to the current reader and selection |
| Directory listing | Suggested increments and the files left uncovered by them | Use a bounded application layout for ordinary walks. Offer other conditions on demand |

The [2006 LISFS paper, section 3.1](https://www.researchgate.net/publication/221553738_LISFS_A_logical_information_system_as_a_file_system)
demonstrates the distinction on a music library. A listener can refine a query by year and genre,
then access the complete matching collection via `.ext`. Its email example (section 3.3) also explains
why suggesting every indexed word can overwhelm navigation. TuskDB keeps ordinary walks bounded
and uses the existing entries query for a complete export. A point lookup checks membership
even if the filename was absent from the displayed page.

[Gifford et al., Semantic File Systems, section 3](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf#page=5)
let users inspect values for a field in the current results. This answers a different question
from LISFS suggestions. Among two partners, LFP selects one and solid-state selects both.
LFP alone is a useful next restriction. Both values matter when listing technologies.

**What a relation adds.** In [Sparklis](https://ceur-ws.org/Vol-1272/paper_39.pdf), users can
change the focus of a question as they refine it. In TuskDB a traversal changes which entries
the next condition describes. A property has no destination. A relation has a registered type,
direction and two entry IDs. The target has its own content, permissions and version history.

## What an agent sees

Start in `/@c53/entries/energy/batteries/`. The first condition identifies Northwind’s partners.
The next two commands differ by the presence of a target in the condition.

```console
$ cd works_with=northwind-energy/
$ ls develops=lfp-battery/
factorial-energy.md
$ ls develops/
lfp-battery.md  solid-state-battery.md
$ ls develops=lfp-battery/develops/
lfp-battery.md  solid-state-battery.md
```

The last command first selects the LFP developer, then follows all its development links.
Restricting the traversal to the edge that proved the condition would lose solid-state.

### When order matters

Let S be a set of visible entry IDs at one snapshot. For a relation R and target t,
`R=t` keeps each member of S having a visible R edge to t. A bare `R` collects the
distinct visible targets of all R edges from S. In reverse, exchange the endpoints.

| Paths relative to `/entries/` | Result in the fixture |
| --- | --- |
| `topic=batteries/topic=transport/` and `topic=transport/topic=batteries/` | QuantumScape once. Two links satisfy two conditions on the same entry |
| `develops=lfp-battery/develops=solid-state-battery/` | Factorial Energy. A different developer for each technology would fail the conjunction |
| `kind=Entity/develops/` | Two technologies. Start with companies and follow their development links |
| `develops/kind=Entity/` | Empty. The reached technologies are concepts |

This gives the compiler a useful optimization. Resolve aliases and redirects, deduplicate
identical tests and start with a selective indexed predicate inside a run. Keep the original
path for `..`. Never push a predicate past a traversal. Check every input component against
the step limits before deduplication. Preserve the shared evidence rules below.

### Why use a complete condition per component?

| Design considered | Consequence |
| --- | --- |
| Split a field and value across two directories | Reading a field alone does not tell the user whether the next directory filters companies or opens a technology |
| Treat every field as a relation | A string matching a live slug could accidentally turn into a link. Adding a page could change an existing query |
| Bind one condition or one traversal per component | `develops=lfp-battery` tests a link. `develops` follows links. The parser needs no lookahead or probes of visible values |

The [file options](../05%20TuskDB%20interface%20specification.md#entry-namespace) bind short names.
`domain=energy` is a property test. A bare `domain` is invalid. If a property is also named
`develops`, `property:develops=lfp-battery` still tests the scalar. Hiding every reachable
technology must never cause `develops` to switch its meaning. Split syntax before decoding.
For instance, `property:tag=a%3Db` tests the string `a=b`.

### Grouping and discovery

The application orders the grouping fields. Acme uses `property.domain` and `outgoing.in_topic`.
The positional path `energy/batteries/` expands to `domain=energy/topic=batteries/`.
Only the explicit conditions commute. Swapping the two bare values changes their bindings.

| Selection | Ordinary listing |
| --- | --- |
| Empty or a complete prefix with another level and filter budget remaining | Group by the next field and include every uncovered member as a file |
| `topic=batteries/` alone | Show the matches directly. Asking for the later field first skips the earlier grouping |
| All layout levels or all eight filters used, a different field tested or a relation followed | List matching member files in slug order |

For discovery, `ls .fields/develops/` returns the available components. A condition file
identifies the field and reports the count of matching IDs and whether it narrows the selection.
A traversal descriptor names the relationship and direction. The descriptors are terminal files so a recursive walk
cannot expand every permutation or loop around cycles. Offer a scalar field only until it has been tested in this run. A relation can still offer another condition or a traversal. Show each action only while its budget permits it and it has visible values.

The original LISFS can use a taxonomy to suggest broader properties first and can change
descriptions on a move. TuskDB leaves taxonomy inference and reclassification to the application.
Two parents give one entry two paths. Neither an extra directory nor an editor rename proves
a new business relationship. Version 1 supports conjunction and bounded traversal. General
Boolean formulas, ranges and automatic inheritance are outside this proposal.

## One request and one evaluation rule

To request just the technology files from `develops/`, a structured client would send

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

Start with visible live IDs at one snapshot. A filter retains IDs satisfying a condition.
A follow step produces the distinct visible neighbors of the current IDs in the requested
direction. Apply both-end visibility and symmetric relation rules at every step. Preserve the
prefix of the expression when changing focus. Reordering filters within a stage preserves the
answer. Moving one across a follow can change it. A relation may be tested against multiple targets on the same subject and reused on the new subject. Count total filters and hops across the request under the version 1
limits of eight and four respectively.

**Some filters must share evidence.** A page can cite A exactly and B fuzzily. Intersecting the
IDs of pages citing A with the IDs of pages with a fuzzy match wrongly includes that page.
Compile the two conditions inside one existence test on a single derivation edge and anchor.
Likewise, combine extracted fields on one representation. Use the same grouping constraints
for suggestions and counts. Apply them before projecting to entry IDs in each stage.

The same bound steps support entries, fields, counted values and grouped directory children.
An empty sequence selects all readable live entries. A children page returns directories in typed
value order followed by uncovered files by ascending slug.
Bind the cursor to the normalized steps, remaining filter and hop budgets, selection options,
tenant, snapshot and session overlay. Pin layout and short names for file calls. Keep the caller's original component order for `..`. Recheck current grants,
labels, redaction and erasure, including on historical reads.

### Where the merger happens

| Responsibility | Owner |
| --- | --- |
| Entry listing, filters and traversal | One `query` operation with `EntryQuery`. Preserve explicit sort and paging. Use the same bound plan for `explain` |
| Path parsing and display order | Shared file codec. Translate ordinary components into typed steps before calling the query service |
| Filtering, following, counts, discovery and member tests | One compiler over authorized snapshot reads. Reuse the existing edge indexes. Use separate SQL plans for different selections where useful |
| Opening a file | Restrict the same selection by live slug, then read its ID and version in the same snapshot. A guessed nonmember gives `not_found` |
| Explicit graph reads | Reuse edge visibility and traversal rules. Keep graph results for callers asking for the paths and edges themselves |
| Search, raw bytes and history | Preserve their own contracts. Ranked search has a different freshness model. Blob prefix listing is unrelated to entry listing |

Keep tenant-wide slug and alias uniqueness. Grouping does not create a new identity scope or
grant permissions. No folder table, separate membership index or special Concept kind is needed
for the tested cases. The compiler can lower each stage to joins and correlated existence checks
using the [existing query service](../03%20TuskDB%20components%20and%20modules.md#42-query-service).
Do not materialize every path or compute every candidate on each file open.

## Editing through a path

A successful open binds the entry ID and version. A save of an editable rendering submits the
existing `put` and citation updates with `entry-at` for that ID. Check current write access, preserve
the block map and respect the existing lossless codec rule. An intervening relation removal changes
a fresh lookup. An open draft can still update the original live entry if its version and permissions
allow it. Never resolve a reused slug to choose a new save target. A stateless client needs the
original read binding or must reopen before editing. An editor's temporary rename must carry the
same binding. No implicit assertion about continuing membership belongs in this save.

For file creation, supply a new slug, kind and properties matching an empty selection of predicates
or a run of kind and property filters. Rename and delete only in the unfiltered live selection.
Use explicit commits for relation changes and reclassification. Preserve historical
read-only access. Partial documents would require their own update semantics, as illustrated by
[Padioleau and Ridoux's follow-up on file parts](https://www.usenix.org/legacy/events/usenix05/tech/general/full_papers/short_papers/padioleau/padioleau_html/index.html).

## From the papers to the code

| Idea | From | In TuskDB | Checked by |
| --- | --- | --- | --- |
| A path is a query, and `/` means AND in any order | Both | The [path codec](../../crates/tuskdb-files/src/path.rs) turns each component into one step of an `EntryQuery` | `a_path_is_a_query` |
| A field shows every value in use | SFS | `select: values`, with counts | `a_directory_suggests_and_hides_nothing` |
| The fields in use can be listed | SFS | `select: fields`: only those that the next step can use | The same |
| A directory suggests conditions that narrow | LISFS | `narrows` on each value. A value that all members share stays visible, unlike in LISFS | The same |
| Files that no suggestion covers stay visible | LISFS | `select: children`: groups first, then every member without a group | `covers`, for each kind of directory |
| The whole answer is always reachable (`.ext`) | LISFS | `select: entries` over the same steps | The same |
| Attributes come from a program for each file type | SFS | An extractor outside TuskDB inserts them. `extracted:author=Northwind` finds the report | `sources_are_found_by_what_was_extracted` |
| A path can move on to linked pages | TuskDB | A bare relation is a `follow` step | `a_path_is_a_query` |
| The tree can be read as it was | TuskDB | `/@c53/` in front of the path | `the_past_has_the_same_tree` |
| Nothing hidden shows, not even in a count | TuskDB | Access is part of every scan | `hidden_targets_are_not_suggested` |

The tests are in the [browsing story](../../crates/tuskdb-sim/tests/system/browsing.rs), on SQLite, DuckDB
and PostgreSQL. Open are the file calls themselves (`ls`, `read_file`, `write_file`) with the descriptor files
of `.fields/`, saving through a path, search folders and the mount.

On 23 December 2026 the first page of 19 listings was timed over 5,000 linked pages, with up to four hops or six
filters. The slowest took 30 ms on SQLite, 65 ms on DuckDB and about 180 ms on PostgreSQL. All members are
counted, so expect the time to grow with the selection.

## Evidence and remaining checks

Run from the repository root with a recent SQLite CLI.

```sh
sqlite3 :memory: < designs/research_notes/namespace.sql
```

The experiment extends the Northwind fixture with topics, a domain, an unclassified page and a
synthetic relation removal at c54. It checks 70 assertions, including vector eligibility before upload, after replacement and after an edit. A small parser compares 23 valid paths with
independently specified requests and rejects seven invalid paths. Cases include a bare property,
an unbound value after a hop, conflicting conditions and both step limits. At eight filters the
listing still offers a traversal. At four hops it still offers conditions.
The fixture uses slugs as IDs and a visibility flag per entry. It omits aliases, the full component
codec and session overlays. Two partners develop solid-state batteries, one develops
LFP, and following the relation yields two distinct technologies. Removing QuantumScape’s
solid-state link [changes the filter result](../01%20TuskDB%20design%20overview.md#change-one-relationship)
while preserving both partners and both technologies. Adding a third partner outside
the topic changes the global answer only. Hiding Factorial removes LFP from discovery for the
remaining partner. A scalar `develops` value on `notes` still matches its own qualified filter
and never creates a technology file. A separate counterexample checks citation correlation.

The LISFS comparison uses the same two partners at c53. Limit refinements to `develops`
and assume no taxonomy. LFP narrows the set, so the LISFS rule lists `develops=lfp-battery/`
and the uncovered file `quantumscape.md`. Acme’s ordinary listing shows both company files.
Its `.fields/develops/` descriptors include both LFP and solid-state. If the reader loses
access to LFP, the LISFS rule leaves both files uncovered. TuskDB still exposes solid-state
with a count of two and `narrows: false`.

The many-parent case adds 100 entities linked to one child. It checks all 100 reverse lookups,
one distinct target and a shared edit through the Batteries topic. Removing one relation and
hiding another parent leaves 98 paths. Removing the remaining parent links leaves the child
readable by ID. A single temporary row models the current body and version for this test.
The experiment does not implement commit history or concurrent file saves.

[W6](../07%20TuskDB%20system%20test%20design.md#w6-read-paths-agree-st-w6) tests the real codec
against both path and structured requests. Exercise literal `.md` values, multiple
parents, layout changes, aliases, merges, session refresh, revoked access between pages and saves
through two paths. Measure first-page and open costs separately on skewed data. Check that mounted
recursive walks terminate and atomic editor replacement preserves the original write binding.
The experiment does not run those integrations, compare performance or implement the server.
