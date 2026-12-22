# TuskDB: development plan

Dec 22, 2026 · @Boss · Version 5.0, draft

TuskDB is built in two stages. Version 1 is the core the design overview lists (Version 1 and later): a single binary on SQLite, estimated at about 102 person-weeks, which is about eight months for three engineers. The full scope follows it, with PostgreSQL, the units deployed apart and every access protocol. The full-scope plan in the second half of this document is indicative: it sizes that scope at 50 weeks for a team of 12 to 14, and its weeks and dates are re-estimated once version 1 has been measured.

## Version 1 plan

The estimates include the shared entry query and file codec within the existing read and adapter packages. They are judgments, good to about half as much again either way. They are replaced by measured progress as the areas finish.

| Area | Delivers | Person-weeks |
| --- | --- | --- |
| Contracts and common library | The contracts with their HTTP/JSON mapping; block map validation and hashing, anchoring with normalization, entry query steps, selections and layouts, policy | 10 |
| Commit engine on SQLite | Pipeline, sessions, conflict keys, idempotency, the version 1 updates | 12 |
| Citations | cite by quote or proposal, stale citations, provenance | 5 |
| Sources | capture, revisions, put-representation, the re-anchoring worker, upstream\_changed | 8 |
| Identity | Aliases, merge, revert | 6 |
| Reads | read, resolve, rendering, filtering, traversal, grouping and discovery, history | 10 |
| Feed and search | subscribe and cursors; the text index; put-embeddings and the similarity index over inserted vectors | 8 |
| Access and catalog | Principals, credentials, grants, labels, kind schemas, relation types, embedding spaces, tenant settings, the rate limit per tenant | 8 |
| Erasure and collection | Retire and delete, redaction, blob collection | 5 |
| HTTP and MCP | The two network protocols and shared file codec for namespace navigation and bound saves | 5 |
| File mount | The mount’s session, read bindings and editor replacement, Markdown marker and footnote translation, search folders | 8 |
| Verification | Checkers, property tests, workflows W1 to W8, a seeded simulation of the commit path | 12 |
| Operations | Packaging, backup and restore, metrics | 5 |
| Total |  | 102 |

| Milestone | Reached when | About |
| --- | --- | --- |
| First slice | A connector captures a PDF, an extractor from the upper layer inserts its text, and an agent writes a cited page with a block map through MCP and reads it back through `query` plus `read` and through its directory path. W2 and W3 pass for these interfaces | 35 to 40 person-weeks: three months for three engineers |
| Version 1 | The version 1 parts of W1 to W8 pass on the single binary with every checker clean | 102 person-weeks: eight months for three engineers |

**Measurements at the first slice.** Run these seven checks to decide which areas need further work.

1. How often `cite` succeeds on real PDFs, with the text the upper layer’s extractor inserts.
2. How often commits conflict on shared pages, which decides put-block.
3. Tokens per ingested source, against a plain-markdown wiki.
4. How many citations a revised source marks fuzzy or orphaned that a person judges unchanged.
5. Commit latency while a bulk import shares the tenant’s write lock with cursor acknowledgements, session opens and blob records. Measure range validation and hashing separately from time waiting for the SQLite writer. If writer contention misses the workload target, compare DuckDB on the same trace and provider conformance tests before changing the default.
6. Give agents an unfamiliar schema and the same permissions. Ask them to open a topic, discover a field, narrow a result, open a related page and edit a cited entry that appears under two parents. Ask for companies developing LFP, then for all technologies those companies develop. Record wrong result types and repeated edits of the same ID separately. Compare filesystem calls (`ls`, `read_file`, `write_file`) with structured `query`, `read` and `commit`, then test ranked search separately. Record task success, calls, tokens and elapsed time for each interface on the same corpus and snapshot. For search, hold the indexed commit fixed.
7. Replay the [namespace experiment](research_notes/namespace.md) against the real codec and query service as part of W6. Compare grouped listings, full membership, direct opens and the actions offered before and after each hop. Include repeated filters at the limit and the c53–c54 relationship change. Verify a partner outside the topic never contributes a target, then exercise changed access, stale saves and editor replacement. Measure page cost and traversal fan-out independently.

## Full-scope plan (indicative)

The subsections from here to Team and staffing plan the full scope: 12 to 14 people for 50 weeks. They are indicative and do not describe version 1; their weeks and dates are re-estimated once version 1 has been measured. In them, “GA” and “full scope” mean the full-scope release, not version 1 above. The sections Risks, How the project is run and Open decisions apply to both stages.

### Scope and assumptions

In scope for the full-scope release is everything the design documents specify:

- the seven deployment units: commit engine, query service, feed publisher, re-anchoring worker, projection builders, control plane and adapters;
- the common library, the contracts and client-rs;
- the metadata provider interface with its conformance suite, and two providers: SQLite, the default, in a single binary, and PostgreSQL, with the units deployed apart. Other providers, such as DuckDB, are outside this plan and are added by passing the suite;
- the backends named in the components document: S3-compatible storage and the local file system, a KMS key store and a local one, the Kafka copy of the feed, and the text, vector and graph projections;
- the five access protocols: HTTP, MCP, the S3 gateway, the SQL endpoint and FUSE;
- the test harness, staging environment and operations tooling the test design requires.

Out of scope: upper-layer agents, connectors and crawlers, content quality, and any upper-layer user interface.

Nothing built is thrown away: version 1 builds its components to their final design, behind their final traits, and what it leaves out is added later without a rewrite. In the full-scope plan below, each phase likewise builds components to their final design with their conformance suites, and milestones gate quality.

Planning assumptions, to be confirmed:

| Assumption | Value used | If it changes |
| --- | --- | --- |
| Start | Monday 4 January 2027 | Every date moves by the same amount |
| Team | 1 tech lead, 1 project manager, 10 engineers, rising to 12 by July | Phases 2 to 5 stretch roughly in proportion; phases 0, 1 and 6 barely change |
| Language | Rust for every unit; TypeScript only for a frontend, if one is built | — |
| Design baseline | Documents 01–07, draft revision 5.0 of 22 December 2026 | A design change goes through change control (How the project is run) |
| Calendar | 5-day weeks; 2 weeks a year lost to holidays, spread across phases | — |

### Work breakdown

The work splits into 9 workstreams and 28 work packages. Each package ends in crates that pass their tests, so its progress is never a percentage of a guess. Squads are named under Team and staffing.

| WP | Work package | Delivers | Squad | Weeks |
| --- | --- | --- | --- | --- |
| 1.1 | Repository, CI and composition roots | Crate skeletons for every unit, one root per unit, build and release pipeline | Platform | 4 |
| 1.2 | Contracts | contracts/proto (tuskdb.v1, tuskdb.internal.v1), contracts-rs, HTTP/JSON mapping, breaking-change check | Commit | 6 |
| 1.3 | Traits and memory providers | Trait crates of internal-interfaces section 4, providers-memory, a conformance suite per trait | Commit | 6 |
| 1.4 | Protocol models | TLA+ models of the commit protocol, blob collection and erasure, checked | Platform | 10 |
| 2.1 | Common library, part 1 | common-model, common-addressing, common-preconditions, common-blocks (map validation, UTF-8 slicing and hashing) | Commit | 8 |
| 2.2 | Common library, part 2 | common-anchoring, common-query, common-policy, common-schema, with property tests | Read | 10 |
| 3.1 | Commit pipeline | commit-domain and commit-app: the ten pipeline steps, conflict keys, sessions, idempotency, put, put-block, set-properties, add-relation and cite handlers, stale citations | Commit | 8 |
| 3.2 | SQLite commit store and single binary | sqlite-migrations, commit-store-sqlite, outbox, blob-localfs, commit-api, tuskdb-root | Commit | 8 |
| 3.3 | Capture and representations | capture batch, unchanged write results, the put-representation handler, CommitAnchorStatus | Commit | 8 |
| 3.4 | Identity | Alias, merge as redirect, revert, uncite and remove-alias handlers | Commit | 8 |
| 3.5 | Erasure and maintenance | KeyManager, keys-kms with its key table, erasure and redaction commits, commit.maintenance (collection, retirement, key destruction, tenant moves), blob-s3 | Commit | 9 |
| 3.6 | PostgreSQL providers and distributed deployment | pg-migrations, the \*-store-pg crates, one composition root per unit, the store conformance suite on both providers, tools/migrate between providers | Commit, Platform | 10 |
| 4.1 | Simulation and checkers | Simulation crate with a seeded scheduler; the nine invariant checkers | Platform | 10 |
| 4.2 | Staging and workflow scenarios | Staging (PostgreSQL with standby and cascading replicas, MinIO, Kafka); scenarios W1 to W8 | Platform | 19 |
| 4.3 | Faults and consistency | Fault matrix, Jepsen and Elle runs, 100,000-seed nightly | Platform | 13 |
| 4.4 | Performance and upgrades | Performance and capacity table, expand-migrate-contract drill | Platform | 9 |
| 5.1 | Query service | query-store-sqlite, reads, one entry compiler for filters, bounded hops, fields, counted values, grouped children and membership, explain, lookup\_quote, provenance, client-rs with min\_commit | Read | 10 |
| 5.2 | Projections | Text index, similarity index over inserted embeddings, graph; rebuild from the feed | Read | 13 |
| 6.1 | Feed publisher | feed-store-sqlite (OutboxReader, cursors, relay position), feed-app, subscribe | Pipeline | 8 |
| 6.2 | Extractor fixtures | A test extractor and pre-extracted fixtures for the test corpus; TuskDB itself processes no file | Pipeline | 2 |
| 6.3 | Re-anchoring | ListAnchorInputs, the re-anchoring worker as a feed consumer, late anchors and recovery scans, anchor.status\_changed, upstream\_changed | Pipeline | 8 |
| 6.4 | Kafka copy | Relay in transaction order, feed-kafka FeedSink and its conformance suite | Pipeline | 6 |
| 7.1 | Control plane | control-\* crates, CommitCatalog, schema modes, grants, access labels, settings | Pipeline | 11 |
| 8.1 | HTTP and MCP adapters | Shared layout and field name codec, condition discovery and traversal, read bindings, authentication, admission and pooling | Read | 7 |
| 8.2 | S3 gateway and SQL endpoint | S3 codec with the same entry prefixes, conditional writes and SigV4; SQL wire endpoint over kb\_v1 and sys\_v1 | Read | 8 |
| 8.3 | FUSE | FUSE client over client-rs: mount sessions, original-ID saves and temporary replacement, shared block map codec, footnote citations, search folders | Read | 7 |
| 9.1 | Operations | Metrics, traces, dashboards, deployment manifests, runbooks, backup and restore drill | Platform | 15 |
| 9.2 | Release | Security review, operator documentation, release candidate, 4-week canary soak | All | 5 |

### Phases and milestones

Seven phases follow the twelve scaffold steps of the internal-interfaces document; phases overlap where a squad can start before the previous milestone closes. A milestone is met only when its tests pass and the nine invariant checkers stay clean on the state they leave, as the test design requires.

| Milestone | Date | Phase it closes | Scaffold steps | Exit criteria |
| --- | --- | --- | --- | --- |
| M0 Contracts and traits frozen | 26 Feb 2027 | 0 Foundations | 1, 2 | tuskdb.v1 compiles to Rust and HTTP/JSON; every trait has a conformance suite that providers-memory passes; TLA+ commit model checked |
| M1 Commit core proven | 9 Apr 2027 | 1 Commit core | 3 | The commit portions of W2 and W3 pass against memory providers with seeded inputs; I3 and I5 hold in property tests |
| M2 Durable data plane | 18 Jun 2027 | 2 Stores, reads and feed | 4 to 7 | Core cases of W2, W3, W6 and W7 pass on SQLite with seeded source data and direct entry queries; I2 and I3 hold under reordered and failed steps across 1,000 seeds; I8 holds for the text index by rebuild comparison |
| M3 Sources end to end | 27 Aug 2027 | 3 Sources and identity | 8, 9 | W1, W4 and W5 pass on the single binary; TuskDB opens no raw file |
| M4 Feature complete | 24 Sep 2027 | 4 Control, erasure, Kafka, PostgreSQL | 10, 12 | W8 passes; all eight workflows pass via core contracts on staging; the security cases pass |
| M5 Access protocols complete | 29 Oct 2027 | 5 Adapters | 11 | All adapter cases pass, including W6 path equivalence, scoped traversal, paging and saves through two paths; Elle finds no anomaly outside the default rule |
| M6 Release candidate | 12 Nov 2027 | 6 Hardening | — | Performance pass marks met; upgrade drill passes; 1,000 seeds per scenario and a clean 100,000-seed nightly |
| GA, full scope | 17 Dec 2027 | Release | — | Checkers clean on the canary tenant through a 4-week soak; no critical defect open |

### Gantt chart

![Full-scope plan: the critical path runs through the commit engine](images/08-gantt.png)

*Gantt · 28 work packages and 8 milestones, January to December 2027*

The same plan as Mermaid, which GitHub and most Markdown editors draw:

```mermaid
gantt
    title TuskDB full-scope plan, 2027 (to be re-estimated)
    dateFormat YYYY-MM-DD
    axisFormat %b
    todayMarker off
    section 1 Foundations
    1.1 Repository, CI, roots        :p11, 2027-01-04, 2027-01-29
    1.2 Contracts                    :crit, p12, 2027-01-04, 2027-02-12
    1.3 Traits, memory providers     :p13, 2027-01-18, 2027-02-26
    1.4 Protocol models (TLA+)       :p14, 2027-01-11, 2027-03-19
    section 2 Common library
    2.1 Common library, part 1       :p21, 2027-01-18, 2027-03-12
    2.2 Common library, part 2       :p22, 2027-02-15, 2027-04-23
    section 3 Commit engine
    3.1 Commit pipeline              :crit, p31, 2027-02-15, 2027-04-09
    3.2 SQLite store, single binary  :crit, p32, 2027-04-12, 2027-06-04
    3.3 Capture, representations     :crit, p33, 2027-05-17, 2027-07-09
    3.4 Identity                     :p34, 2027-06-07, 2027-07-30
    3.5 Erasure and maintenance      :crit, p35, 2027-07-12, 2027-09-10
    3.6 PostgreSQL, distributed      :p36, 2027-07-12, 2027-09-17
    section 4 Verification
    4.1 Simulation and checkers      :p41, 2027-03-01, 2027-05-07
    4.2 Staging and scenarios        :p42, 2027-05-03, 2027-09-10
    4.3 Faults and consistency       :p43, 2027-08-02, 2027-10-29
    4.4 Performance, upgrades        :crit, p44, 2027-09-13, 2027-11-12
    section 5 Read path
    5.1 Query service                :p51, 2027-04-12, 2027-06-18
    5.2 Projections                  :p52, 2027-06-07, 2027-09-03
    section 6 Feed and re-anchoring
    6.1 Feed publisher               :p61, 2027-04-26, 2027-06-18
    6.2 Extractor fixtures           :p62, 2027-07-12, 2027-07-23
    6.3 Re-anchoring                 :p63, 2027-07-05, 2027-08-27
    6.4 Kafka copy                   :p64, 2027-08-16, 2027-09-24
    section 7 Control plane
    7.1 Control plane                :p71, 2027-07-05, 2027-09-17
    section 8 Adapters
    8.1 HTTP and MCP                 :p81, 2027-07-19, 2027-09-03
    8.2 S3 gateway, SQL endpoint     :p82, 2027-08-30, 2027-10-22
    8.3 FUSE                         :p83, 2027-09-13, 2027-10-29
    section 9 Operations and release
    9.1 Operations                   :p91, 2027-08-02, 2027-11-12
    9.2 Release and soak             :crit, p92, 2027-11-15, 2027-12-17
    section Milestones
    M0 Contracts and traits frozen   :milestone, m0, 2027-02-26, 0d
    M1 Commit core proven            :milestone, m1, 2027-04-09, 0d
    M2 Durable data plane            :milestone, m2, 2027-06-18, 0d
    M3 Sources end to end            :milestone, m3, 2027-08-27, 0d
    M4 Feature complete              :milestone, m4, 2027-09-24, 0d
    M5 Access protocols complete     :milestone, m5, 2027-10-29, 0d
    M6 Release candidate             :milestone, m6, 2027-11-12, 0d
    GA full scope                    :milestone, ga, 2027-12-17, 0d
```

The accent bars form the critical path, from contracts in January to the release in December: each one can finish only after the one before it, though 3.3 starts early against memory providers. Phases 2 to 5 overlap because squads build against memory providers before the real stores land.

### Dependencies and critical path

The critical path runs through the commit engine and has no slack: contracts (1.2), commit pipeline (3.1), SQLite commit store (3.2), capture and representations (3.3), erasure and maintenance (3.5), performance and upgrades (4.4) and release (9.2). A week lost on any of these moves GA by a week.

Everything else has slack: faults (4.3) 2 weeks before M6, projections (5.2) 3 weeks before M4, the control plane (7.1) 1 week before M4, the adapters (8.x) 2 weeks before M6. Memory providers let most packages start before what they depend on is finished.

| Package | Waits for | Starts early against |
| --- | --- | --- |
| 3.1 Commit pipeline | 1.2 | The traits of 1.3 and common-model of 2.1, as they land |
| 3.2 SQLite commit store | 3.1 | — |
| 3.6 PostgreSQL providers | 3.2 (the store conformance suite) | The reference DDL of the data design |
| 3.3 Capture and representations | 3.2 | The memory MetadataStore |
| 3.5 Erasure and maintenance | 3.3 (blob holders), 1.4 (erasure model) | — |
| 4.2 Staging scenarios | 3.2 for the single binary; 3.6 for staging on PostgreSQL | Memory providers in simulation (4.1) |
| 5.1 Query service | 2.2, 3.2 (schema) | The reference DDL of the data design |
| 5.2 Projections | 6.1 | A recorded event stream from simulation |
| 6.1 Feed publisher | 3.2 (outbox table) | The memory OutboxReader |
| 6.2 Extractor fixtures | 3.3 | — |
| 6.3 Re-anchoring | 2.2 (anchoring), 3.3, 6.1 (feed) | A recorded event stream from simulation |
| 7.1 Control plane | 3.2 (CommitCatalog) | — |
| 8.1 to 8.3 Adapters | 5.1, 3.2, client-rs | A client-rs pointed at the simulation |
| 9.2 Release | M6 | — |

### Team and staffing

Four squads own the workstreams; each owns its units end to end, from code to runbook. The team starts at 12 and reaches 14 in July, when re-anchoring and the adapters run in parallel with the commit work.

| Role or squad | Owns | Jan–May | Jun | Jul–Dec |
| --- | --- | --- | --- | --- |
| Tech lead | Design baseline, change control, critical-path reviews | 1 | 1 | 1 |
| Project manager | Plan, tracker, milestone reviews, risk log | 1 | 1 | 1 |
| Commit squad | Contracts, traits, common library part 1, commit engine (1.2, 1.3, 2.1, 3.x) | 3 | 3 | 3 |
| Read squad | Common library part 2, query service, projections, adapters (2.2, 5.x, 8.x) | 2 | 2 | 3 |
| Pipeline squad | Feed publisher, re-anchoring, Kafka copy, control plane (6.x, 7.1) | 2 | 3 | 3 |
| Platform squad | CI, protocol models, simulation, staging, faults, performance, operations (1.1, 1.4, 4.x, 9.1) | 3 | 3 | 3 |
| Total |  | 12 | 13 | 14 |

Before its own packages start in April, the Pipeline squad works on the trait conformance suites (1.3) and the simulation (4.1). The Platform squad needs one engineer with TLA+ and one with Jepsen experience from the start.

## Risks

The two risks that could move GA are a protocol flaw found late and commit latency under load; both are tested before the critical path depends on them. The project manager reviews this log every two weeks.

| Risk | Likelihood | Impact | Mitigation | Early signal |
| --- | --- | --- | --- | --- |
| A flaw in the commit, collection or erasure protocol is found after code depends on it | Medium | High | TLA+ models checked by 19 Mar, before the SQLite store (3.2) starts; simulation from March | A model counterexample, or a failing seed that replays |
| Head-lock hold time makes interactive commits slow when system commits are heavy | Medium | High | Lock hold time measured on staging at M2 and M3, not first at M6; batch limits of 1,000 updates and 256 MiB; group commit stays designed but deferred | p99 lock hold time above budget in the M2 measurement |
| Key hires slip: TLA+ and Jepsen skills now, two engineers in June and July | Medium | Medium | Open the roles in December 2026; adapters have 2 weeks of slack | A role still open on 1 March |
| Open design questions block late packages: one commit over several files on a mount, the published SQL surface, latency targets | High | Medium | A decision date for each under Open decisions, before the package that needs it starts | A question still open 4 weeks before its date |
| Re-anchoring is unreliable on real PDFs, so W4 is flaky | Medium | Medium | Fixture corpus of real documents in 4.1; matcher versions recorded on every anchor status | W4 pass rate below 100% over 1,000 seeds |
| The key table of wrapped data keys must be durable yet keep no old copies, and no cloud key service provides that by itself | Medium | High | Per-blob keys are optional and off by default. Where they are on, the key table is specified in the components document (section 6.1); its conformance suite, with the replication and no-old-copies cases, runs against each target store in phase 0 | A store fails the destroy case, or keeps a recoverable copy |
| The standby-cascade replication topology is hard to operate | Medium | Medium | Staging uses that topology from May; failover drills in 4.3; runbooks in 9.1 | A failover drill needs manual repair |
| Metadata providers drift apart | Medium | High | One conformance suite and the eight workflows run on both providers on every change; the entry query compiler keeps an approved statement per dialect | A test that passes on one provider only |
| Upper-layer requests push their data model into TuskDB | Medium | Medium | The boundary rule is a change-control check (How the project is run) | A change request names an upper-layer concept as a core table or field |

## How the project is run

Progress is measured in finished work packages and passing workflow tests, never in estimates of percent done.

A work package is done when:

1. Its code sits in the crates the components document names, and CI confirms the dependency rules of its section 7.
2. Levels L1 to L3 of the test design pass, a provider passes its trait’s conformance suite, and every workflow scenario it touches passes in simulation.
3. The nine invariant checkers stay clean on the state its tests leave.
4. Any behaviour that differs from the design is first changed in the design documents, in place, under change control.
5. Anything an operator runs has metrics, alerts and a runbook entry.

Cadence:

| Meeting | When | Who | Output |
| --- | --- | --- | --- |
| Squad planning | Every 2 weeks | Each squad | Work packages for the next iteration |
| Cross-squad sync | Weekly, 30 minutes | Tech lead, squad leads, project manager | Blocked hand-offs, critical-path float |
| Milestone review | At each milestone | Whole team | The milestone’s tests run live; go or slip decision |
| Plan review | Monthly | Tech lead, project manager | Updated Gantt and risk log |

Tracking. One tracker holds the 28 work packages with owner, planned and actual dates, and status. Weekly status is one line per squad, green, amber or red against its next milestone.

Change control. A design change follows the process of the data design: a change request states the change, the requirement or invariant it serves, its migration plan and its effect on the other documents. The tech lead approves it, after checking that no upper-layer data model enters TuskDB. A change that moves a milestone also updates this plan, with the date and the reason.

## Open decisions

Each decision has a date before the first package that depends on it starts.

| Decision | Needed by | Blocks | Source |
| --- | --- | --- | --- |
| Choose the public product name and check the corresponding package names. TuskDB is a working name shared with an existing PostgreSQL client | Before publishing packages | Public release naming | [Existing TuskDB client](https://tuskdb.app/) |
| Confirm the start date and the team under Scope and assumptions | Dec 31, 2026 | Every date in this plan | This plan |
| Re-estimate the full-scope plan once version 1 is measured: the PostgreSQL providers as package 3.6, the work in 3.1, 3.5, 7.1 and 8.3, the short package 6.2, and the dates of 4.2 and of staging in the risk table | Jan 15, 2027 | Every date after M1 | This plan |
| Does the full-scope release ship a frontend, such as an admin console? If yes, it adds a TypeScript workstream | Feb 26, 2027 | Staffing | This plan |
| Deployment target for staging and production, such as Kubernetes | Feb 26, 2027 | 4.2 staging, 9.1 operations | This plan |
| Which cloud key stores the optional KeyManager supports | Feb 26, 2027 | The optional KeyManager part of 3.5; erasure by retirement does not wait for it | Components document |
| The published SQL surface of kb\_v1 and sys\_v1 | Mar 12, 2027 | 5.1 query service, 8.2 SQL endpoint | System architecture, open questions |
| Valid time and partitioning of versioned tables | Mar 26, 2027 | 3.2 SQLite commit store, 3.6 PostgreSQL providers | Data design, open issues |
| Latency and projection-lag targets | Jun 18, 2027 | 4.4 performance pass marks | System architecture and test design |
| Atomic multi-file writes over a mount | Aug 13, 2027 | 8.3 FUSE | System architecture, open questions |
