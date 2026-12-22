# TuskDB

TuskDB is a database in development for wikis maintained by LLMs. It’s designed
to let agents edit the same wiki, trace claims to passages in specific source
revisions and query relationships between pages with ordinary file commands.

**Current status** — The Rust workspace includes API definitions, shared types and tests.
The database can’t yet serve requests or persist data.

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

With stable Rust and Cargo installed, run

```sh
cargo build --locked --workspace
cargo test --locked --workspace --all-features
```

[Design overview](designs/01%20TuskDB%20design%20overview.md) · [All design documents](designs/README.md) · [CI checks](.github/workflows/ci.yml)
