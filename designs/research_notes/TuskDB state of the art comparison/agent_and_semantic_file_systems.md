# File-system interfaces for AI agents and semantic file systems (state as of December 2026)

Research date: 2026-12-21. All URLs were accessed on that date unless a different date is given. Each finding is tagged with how it was obtained:

- **[primary, read]** = I read the primary document itself (paper, man page, README, vendor doc).
- **[vendor, read]** = I read the vendor's own blog or docs; claims are self-reported and not independently verified.
- **[snippet]** = taken from a web-search result summary; the page itself was not opened. Treat as lower confidence.

The seven design points examined here are (1) [entry paths](../../05%20TuskDB%20interface%20specification.md#entry-namespace) that filter by property or relationship, follow relations to distinct entries and expose counts through `.fields` and structured queries at one snapshot, (2) content-addressed blobs with virtual paths, (3) representations supplied by external extractors, (4) ranked read-only text search folders, (5) a session per mount with optimistic saves and quote checks for citation footnotes, (6) shared paths over MCP and a later S3 gateway and (7) per-entry history and time travel by commit.

---

## 1. Gifford et al., "Semantic File Systems" (SOSP 1991) and later semantic/tag file systems (WinFS, BeFS, TagFS, Tagsistant, NHFS, TMSU)

### Takeaway
The 1991 paper already specified three of the seven design points in recognisable form — query-as-path virtual directories (`field:/value`, conjunction by nesting, listing a field enumerates its values), per-type user-programmable transducers, and compatibility through an unmodified file protocol (NFS) — but with eventual ("convergent") index consistency, no versioning, no counts, no ranking and no write path through the virtual directories. Later tag/semantic file systems (Tagsistant, TMSU, BeFS queries, WinFS) kept the query-as-path idea alive but stayed niche or were cancelled; the reasons reported are adoption cost, performance, manual-tagging upkeep and search engines covering the need, not a flaw in the path-as-query idea itself.

### Cited Findings

**Gifford, Jouvelot, Sheldon, O'Toole (SOSP 1991)** — all from the paper text [primary, read; text recovered from an LZW-compressed PDF, so wording below is paraphrased except short phrases] — [MIT 6.826 handout copy of the paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)

- Definition: "Virtual directory names are interpreted as queries"; a virtual directory is "computed on demand" and, to a client program, is indistinguishable from an ordinary directory; it does not have to be created before it is accessed. — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- Two kinds of virtual directory. A *field virtual directory* is named by a field and has one entry per value of that field: `ls -F /sfs/owner:` prints `jones/ root/ smith/`. A *value virtual directory* (`/sfs/owner:/smith`) has one entry per matching entity, and "each entry is a symbolic link to the file". — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- Conjunction is by nesting: value directories contain field directories, e.g. `/sfs/owner:/smith/text:/resume`; another example in the paper is `cd /sfs/exports:/lookup_fault` then `cd ext:/c`. The contents of a value directory "defines the universe of entities for its subdirectories". — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- A bare `field:` virtual directory lists "the set of fields in use" (key discovery). Entry-name collisions inside a result directory are resolved by assigning "nonce names". — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- The query model allows boolean combinations, but only conjunction was implemented: disjunction and negation "have not been implemented in our prototype". — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- Listing shows values only. Value counts per key are not described anywhere in the paper text I extracted (absent, not inferred). — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- Transducers: indexing is called "semantic" because "user programmable transducers" use knowledge of file semantics to extract attributes. Shipped transducers: New York Times articles (type, priority, date, category, subject, title, author, text), object files (exports, imports), C/Pascal/Scheme source (exports, imports), mail files (from, to, subject, text), and a default text transducer (text). All files additionally get owner, group, dir, name, ext. — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- Implementation: a user-level NFS server interposed on a normal UNIX file system; virtual directory contents are computed on NFS `lookup`/`readdir` via "directory faults" and cached; matching entries are materialised as symlinks in a placeholder directory. The file-server process records modifications in a write-behind log; the Index Master examines that log "every two minutes" and runs the transducer selected by object type; the index uses Weinberger's B-tree package plus adapted `refer` software. — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- Consistency: the system is "query consistent" only eventually — "If updates cease ... it will eventually be query consistent. This property is known as convergent consistency". The paper notes always-consistent behaviour is possible "with appropriate use of atomic actions" but did not implement it. — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- Measured results (MicroVAX-3, 4.3BSD, 23 July 1991): full indexing of 68 MB in 7,771 files produced about 1 million attributes in 1 h 36 min (712 KB/minute); incremental indexing after typical edit/compile activity "normally completed in less than 5 minutes"; NFS `lookup` was delayed about 2 ms on average; the first `ls` on a virtual directory took about 2 seconds and later ones were served from cache; 5.4 s when the result set grew to 545 entities. — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- Stated limitations: only publicly readable files were indexed (protected files and per-requester filtering were "under investigation"); deletions were handled by a table of deleted entities filtered out of results, with real removal only at the weekly full re-index; renames required re-indexing; users outside the group "failed to find files for which no transducer had yet been installed". — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- Stated future work: disjunctive queries; user-assigned attributes; an entity-relationship data model; "relevance feedback and query results could be added by introducing new virtual directories"; and the limiting case where "all directories would be computed upon demand". — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- The paper describes no versioning, snapshots or time travel, and no write path through virtual directories (entries are symlinks to real files). Absent from the text I read. — [paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)

**TMSU** [snippet]
- A command-line tagger plus a mountable virtual file system; one SQLite database holds tags and paths. The mount has top-level `tags` and `queries` directories; nested tag directories narrow conjunctively; tag combinations with no results are not shown; a query directory appears on `ls` of a query name under `queries` without being created; entries are symlinks to the real files. — [github.com/oniony/TMSU](https://github.com/oniony/TMSU)
- The GitHub releases page still shows v0.7.5 as latest; the search result for it was dated roughly 2019. No 2024–2026 release surfaced. — [TMSU releases](https://github.com/oniony/TMSU/releases)

**Tagsistant** [snippet]
- C, FUSE, GPL. Boolean operators are literal path components, e.g. `tags/rock/AND/acoustic/OR/grunge/`; in 0.8.1 a query starts after `store/` and ends at an `@/` marker, which exists so recursive scans terminate. Tagging is done by copying a file into a path naming its tags. Metadata is in SQLite or MySQL; real files sit in an `archive/` directory. Tag relations (e.g. rock ⊂ music) are declared with `mkdir`. — [Tagsistant 0.8.1 manual](https://tagsistant.net/docs/manual_081/), [How Tagsistant works](https://tagsistant.net/documents-about-tagsistant/internals/1-how-tagsistant-works), [Wikipedia: Tagsistant](https://en.wikipedia.org/wiki/Tagsistant)
- A tag may recur in one path, which "intentionally breaks POSIX expectations" (search-summary wording). — [Tagsistant 0.8.1 manual](https://tagsistant.net/docs/manual_081/)
- A Hacker News user in October 2022 complained it had gone six years without an update and was buggy. — [HN thread](https://news.ycombinator.com/item?id=33250627)

**BeFS / Haiku queries** [snippet]
- Giampaolo's *Practical File System Design*, ch. 5: each attribute index is a regular file in an index directory; queries are strings over attributes; *live queries* work through a callback attached to each index a query uses; indexable types are integers, float, double and string; a known hazard is a watcher opening a file "that isn't fully created yet" because index insertion fires the update. — [archive.org full text](https://archive.org/stream/practical-file-system-design/practical-file-system-design_djvu.txt), [Wikipedia: Be File System](https://en.wikipedia.org/wiki/Be_File_System)
- An OSNews comment states Be's first design bolted a database onto the file system (as WinFS did) and the BFS rewrite kept only indexed, queryable attributes populated by applications. Forum-level source. — [OSNews: WinFS what's the big deal](https://www.osnews.com/story/14995/winfs-whats-the-big-deal-anyway/)

**WinFS** [snippet; mostly forum accounts, no authoritative post-mortem found]
- Standalone release was cancelled on 23 June 2006 (announcement by Quentin Clark); surviving pieces went to ADO.NET and SQL Server. — [OSNews: WinFS cancellation Q&A](https://www.osnews.com/story/15022/winfs-cancellation-questions-and-answers/), [Wikipedia: WinFS](https://en.wikipedia.org/wiki/WinFS)
- Reasons offered (competing, anecdotal): CLR dependency removed in the Longhorn reset; poor performance in early builds; developers had to rewrite applications against a dedicated WinFS API; Windows Search (a separate indexer) covered much of the practical need. A former team member on HN rejected the "killed by the cloud" explanation. — [MetaFilter](https://www.metafilter.com/134799/WinFS-what-it-could-have-been-and-why-it-failed), [Ask MetaFilter](https://ask.metafilter.com/129685/Why-did-WinFS-fail), [HN](https://news.ycombinator.com/item?id=43896011)

**Why tag file systems did not spread** [snippet; opinions from forum threads]
- Retroactive tagging of large existing collections is a deterrent; one commenter likened it to a "bitter lesson" where search beats manual taxonomy; ongoing upkeep effort; extended-attribute metadata is lost on transfer to systems without xattr support; hardlink-based tagging "break[s] with programs that use atomic saves". — [HN: TMSU](https://news.ycombinator.com/item?id=42805431), [HN: tagging filesystem](https://news.ycombinator.com/item?id=33250627)

**SemFS / BeagleFS** [snippet]
- An older academic paper (SemFS) has query-named directories whose listing returns matching files, and cites BeagleFS as a FUSE file system exposing a live desktop-search query. — [SemFS on CiteSeerX](https://citeseerx.ist.psu.edu/document?doi=be4bc5c3f26c1f9e77b27010c323d4e79af90d70&repid=rep1&type=pdf)

### Inferences
- TuskDB adapts Gifford’s overlay to all entry selections. File clients and applications use the same ordered filters and relation steps at a snapshot. The structured response includes counts and a narrowing flag. Mounted names carry neither.
- [A Logic File System, sections 2–3](https://www.usenix.org/legacy/publications/library/proceedings/usenix03/tech/full_papers/padioleau/padioleau_html/main.html) distinguishes matching entries from suggested refinements and directly lists files outside the suggested groups. The [TuskDB namespace study](../namespace.md) tests this distinction alongside SFS value discovery and [Sparklis query focus](https://ceur-ws.org/Vol-1272/paper_39.pdf). [primary, read 2026-12-22]
- Gifford's result directories contain symlinks to real files in a real tree. A design where *all* paths are virtual over content-addressed blobs is the "limiting case" the paper only speculated about.
- The 1991 failure mode "users failed to find files for which no transducer had yet been installed" is a direct warning for design point (3): coverage of transducers determines what is findable.
- The historical reasons tag file systems stalled (manual tagging, app rewrites, performance) apply weakly to an agent store where attributes are extracted automatically and the consumer is an LLM that already speaks `ls`/`cat`; that is an inference, not something the sources state.

### Gaps
- **TagFS and NHFS**: I did not retrieve any source on these two systems; nothing is claimed about them here.
- No authoritative Microsoft post-mortem on WinFS was found; the reasons above are anecdotal.
- TMSU's and Tagsistant's commit activity in 2024–2026 was not verified; only the releases-page snippet was seen.
- Whether Gifford's virtual directories were writable is not stated in the text I extracted.

---

## 2. Plan 9 wikifs: serving a wiki as a file system, versioning and conflict handling

### Takeaway
wikifs (Plan 9, section 4) is the clearest precedent for design points (5) and (7): every page is a directory, every past version is a sub-directory named by its timestamp, and writes use an optimistic timestamp check that rejects a stale save but still records it in history as a "conflicting write". It has no queries, no search and no multi-page transactions.

### Cited Findings
All from the manual page [primary, read] — [wikifs(4), plan9.io](https://plan9.io/magic/man2html/4/wikifs)

- Tree: top level has one directory per page (title with spaces as underscores; the page number also resolves) plus a `new` file. Each page directory contains `current` (raw data), `index.html`/`index.txt`, `edit.html`, `history.html`/`history.txt`, `diff.html` and `werror.html`. — [wikifs(4)](https://plan9.io/magic/man2html/4/wikifs)
- History as directories: sub-directories "named by decimal time stamp" hold each historical version and contain only `current`, `index.html`, `index.txt`. `diff.html` "lists the contents of every version of the page that has ever appeared on the wiki". — [wikifs(4)](https://plan9.io/magic/man2html/4/wikifs)
- Write protocol: write to `new` "a title line, metadata lines, and page contents" (content lines start with `#`), ending with "a final zero-length message"; then read `new` to obtain the canonical title. Metadata letters: `D` date (decimal seconds), `A` author, `X` marks a submission rejected for a conflicting write. — [wikifs(4)](https://plan9.io/magic/man2html/4/wikifs)
- Conflict handling: the editor notes the page's timestamp when reading and submits it with the edit; if the page changed meanwhile "the write will fail" (the error is returned on the final zero-length write). The rejected text is not discarded: "The submission is still saved in the history, so that the user can compare the page he submitted" with the intervening changes. Web users receive `werror.html`. — [wikifs(4)](https://plan9.io/magic/man2html/4/wikifs)
- Storage: per page number *n*, a file `n` (current version), `n.hist` (append-only history of every submitted version) and `Ln` (lock file, held while reading or writing `n` and `n.hist`); a `map` file with lock `L.map` maps numbers to titles. "The lock files allow multiple instances of wikifs to coexist peacefully." — [wikifs(4)](https://plan9.io/magic/man2html/4/wikifs)
- Titles cannot contain slashes because they are presented as file names. — [wikifs(4)](https://plan9.io/magic/man2html/4/wikifs)
- The page documents no query or search facility, no cross-page atomic update, and no whole-wiki snapshot view. (Absent from the man page.) — [wikifs(4)](https://plan9.io/magic/man2html/4/wikifs)

### Inferences
- Design point (7)'s `/history/<page>/c44.md` is the wikifs layout with commit ids instead of timestamps; design point (5)'s optimistic conflict detection is the wikifs timestamp check with a database commit behind it.
- wikifs's choice to *keep* the losing submission in history (flagged `X`) is a concrete, long-standing answer to "what happens to the agent's text when a save conflicts"; a design that simply returns an error and drops the text would be a regression relative to this decades-old practice.
- wikifs uses a special `new` file with an explicit end-of-message marker rather than plain file overwrite, which sidesteps the editor temp-file/rename problem discussed in section 7.

### Gaps
- The man page copy I read has no BUGS section; I did not locate usage or failure reports for wikifs.
- Scale characteristics (number of pages, concurrency) are not documented.

---

## 3. AIOS LSFS ("From Commands to Prompts: LLM-based Semantic File System for AIOS", ICLR 2025)

### Takeaway
LSFS is a prompt-driven API layer plus vector index on top of a normal file system, not a path-based semantic file system: it has no virtual directories, no FUSE/POSIX surface and no transactions. Its evaluation is tiny (at most 120 files), and the standalone repository has been dormant since March 2025, with development folded into the main AIOS project.

### Cited Findings
Paper details [primary, read] — [arXiv 2410.11843v4](https://arxiv.org/html/2410.11843v4); venue — [ICLR 2025 proceedings](https://proceedings.iclr.cc/paper_files/paper/2025/hash/517eb19e99947f60afff0cf93e451825-Abstract-Conference.html)

- Architecture: a layer "on top of traditional file systems" with three parts — natural-language APIs, syscalls for file and database operations, and a supervisor that periodically scans target directories and syncs changes into LSFS. Semantic index: all-MiniLM-L6-v2 embeddings stored through LlamaIndex. — [arXiv](https://arxiv.org/html/2410.11843v4)
- Syscalls include `create_or_get_file`, `add_`, `overwrite`, `del_`, `keywords_retrieve`, `semantic_retrieve`, `lock_file`/`unlock_file`, `group_semantic`, `group_keywords`, `integrated_retrieve`, `file_join`, `rollback`, `compare_change`, `generate_link`. APIs: Retrieve-Summary, Change-Summary, Rollback, Link. — [arXiv](https://arxiv.org/html/2410.11843v4)
- Versioning/rollback: a "version recorder" keyed by filename stores prior content and metadata; rollback is by date or by number of versions back, with the LLM parsing the target from the prompt. Where the recorder is stored is not specified. — [arXiv](https://arxiv.org/html/2410.11843v4)
- Safety: parsed API calls are shown to the user for confirmation before execution; a process lock handles concurrent access. No transaction mechanism is described. — [arXiv](https://arxiv.org/html/2410.11843v4)
- No FUSE, POSIX or virtual-directory interface is described. — [arXiv](https://arxiv.org/html/2410.11843v4)
- Results — semantic retrieval accuracy without → with LSFS: Gemini-1.5-flash 75.0% → 95.0% (10 files), 35.2% → 92.9% (120 files); GPT-4o-mini 80% → 95.0% (10 files), 63.8% → 92.9% (120 files). Time at 120 files: 605.59 s → 48.08 s (Gemini), 938.68 s → 88.93 s (GPT-4o-mini). — [arXiv](https://arxiv.org/html/2410.11843v4)
- Results — prompt-to-API parser accuracy averaged about 90% (30 samples per API, four LLMs); keyword retrieval F1 0.891/0.900/0.909 for 10/20/40 files versus 1.000 for a correctly written grep baseline ("TFS-grep\*"); rollback under one minute for 5–40 versions; file-sharing success 100% on 20 prompts; user study with 10 PhD students: 27.59 s (LSFS) vs 212.16 s (commands). — [arXiv](https://arxiv.org/html/2410.11843v4)
- Stated limitations: "primarily supports operations on text files"; other formats are future work; parser accuracy is below 100%. — [arXiv](https://arxiv.org/html/2410.11843v4)
- Independent characterisation: the Acropolis paper (2026) says LSFS "operates on text-only corpora at toy scale (10–40 files), implements only basic lock/unlock permissions", has "no agent-facing tool surface" and "commits to a single retrieval engine". — [Acropolis paper, §II](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Status [snippet]: `agiresearch/AIOS-LSFS` last commit 9 March 2025, no tagged releases, about 57 stars, MIT. LSFS was merged into `agiresearch/AIOS` as a terminal UI (PR #436, merged 13 February 2025); the main AIOS repo showed activity to June 2026 (~6k stars). — [AIOS-LSFS repo](https://github.com/agiresearch/AIOS-LSFS), [AIOS PR #436](https://github.com/agiresearch/AIOS/pull/436), [agiresearch repositories](https://github.com/orgs/agiresearch/repositories)

### Inferences
- LSFS shares the phrase "semantic file system" with Gifford but not the mechanism. Against the seven points it offers only a weak form of (4) (vector retrieval as an API call) and (7) (per-file rollback); points (1), (2), (5), (6) are absent.
- Its own keyword-retrieval table shows a correctly written grep scoring F1 1.000 versus LSFS's ~0.9, which undercuts any claim that an LLM-parsed API beats plain file tools for exact lookups.

### Gaps
- Whether the LSFS terminal inside AIOS is still maintained in late 2026 was not verified.
- No independent replication of the paper's numbers was found.

---

## 4. AgentFS (Turso)

### Takeaway
AgentFS is a per-agent POSIX-like file system, key-value store and tool-call audit log stored in one SQLite file, mountable via FUSE (Linux) or NFS (macOS), used mainly as a copy-on-write sandbox overlay. It is still labelled BETA in December 2026. Snapshot means copying the database file; it has no query-as-path, no search directory, no per-file history directories and no conflict detection (sync is last-push-wins).

### Cited Findings
- Self-description: "AgentFS is a filesystem explicitly designed for AI agents." Three interfaces: a "POSIX-like filesystem", a "key-value store for agent state and context", and a "toolcall audit trail". SDKs in TypeScript, Python, Rust; a CLI; an "SQLite-based agent filesystem specification". [primary, read] — [github.com/tursodatabase/agentfs](https://github.com/tursodatabase/agentfs)
- Status: README says "This software is in BETA. It may still contain bugs and unexpected behavior." Repo showed 3.6k stars, 757 commits, MIT licence; the Releases section was empty in the page as fetched. [primary, read 2026-12-21] — [github.com/tursodatabase/agentfs](https://github.com/tursodatabase/agentfs). The docs carry the same BETA warning. [vendor, read] — [docs.turso.tech/agentfs](https://docs.turso.tech/agentfs/introduction)
- A December 2026 third-party comparison also lists AgentFS as beta and describes it as a copy-on-write SQLite overlay "with no automatic merging of changes". [snippet] — [agentscamp.com comparison](https://agentscamp.com/guides/comparisons/best-branching-databases-for-ai-agents-2026)
- Snapshots: "Snapshot an agent's state at any point with cp agent.db snapshot.db"; "SQLite's write-ahead log enables snapshotting and time-travel forking by capturing every filesystem change". No separate fork command is described in the README. [primary, read] — [README](https://github.com/tursodatabase/agentfs)
- Mounting: "Mount AgentFS on host filesystem with FUSE on Linux and NFS on macOS." [primary, read] — [README](https://github.com/tursodatabase/agentfs). The FUSE blog says each file-system write is tied to a database transaction. [snippet] — [turso.tech/blog/agentfs-fuse](https://turso.tech/blog/agentfs-fuse)
- Overlay: `agentfs run` wraps a program; writes go to a per-session SQLite delta via copy-up, host files are untouched; writes limited to the overlaid working directory plus an allowlist. [snippet] — [turso.tech/blog/agentfs-overlay](https://turso.tech/blog/agentfs-overlay)
- Audit: "Query your agent's complete history with SQL to debug issues, analyze behavior, or meet compliance requirements." [primary, read] — [README](https://github.com/tursodatabase/agentfs)
- Internals (Pekka Enberg, 11 January 2026): inode/dentry tables, a whiteout table for overlay deletions; "The database file represents the committed state; the WAL represents in-flight changes." [primary, read] — [penberg.org](https://penberg.org/blog/disaggregated-agentfs.html)
- Limits named by the same author: "SQLite has a single-writer model, which limits write concurrency"; "A single-byte change still writes a whole page to the WAL"; periodic WAL checkpointing adds latency; multi-gigabyte blobs fit poorly in SQLite pages (large files may need to go directly to S3). MVCC "allows multiple writers... but needs to be enabled in AgentFS". [primary, read] — [penberg.org](https://penberg.org/blog/disaggregated-agentfs.html)
- Multi-agent conflicts in the proposed object-storage design: "last-push-wins by default, or custom merge logic via transform hooks when needed". [primary, read] — [penberg.org](https://penberg.org/blog/disaggregated-agentfs.html)
- Underlying engine context [snippet]: Turso's MVCC went beta in v0.5.0 (4 March 2026) and a December 2026 guide puts the engine at v0.8.4, pre-1.0; WAL remains the default write mode with MVCC opt-in. — [turso.tech/blog/turso-0.5.0](https://turso.tech/blog/turso-0.5.0), [releasebot.io/updates/turso](https://releasebot.io/updates/turso), [agentscamp.com](https://agentscamp.com/guides/comparisons/best-branching-databases-for-ai-agents-2026)
- Query-as-path, search directory, per-file history directory: none are mentioned in the README or docs. (Absent.) — [README](https://github.com/tursodatabase/agentfs), [docs](https://docs.turso.tech/agentfs/introduction)

### Inferences
- AgentFS answers a different question (isolating and auditing one agent's scratch work) from a shared knowledge store. Against the seven points it covers only a coarse form of (7) (whole-database copy) and the FUSE-over-SQLite half of (5), without conflict detection.
- AgentFS is nonetheless direct evidence that "SQLite as the metadata store behind a FUSE mount" is workable, and its maintainer's own list of limits (single writer, page-level write amplification, large blobs do not belong in SQLite pages) supports keeping blobs in object storage and treating SQLite as a single-node default rather than a multi-writer backend.

### Gaps
- No AgentFS version number, release date, adoption figures or production users were found; whether MVCC is now enabled by default in AgentFS is unknown.
- The overlay and FUSE blog posts were not opened; their claims are from search summaries.

---

## 5. Acropolis (IEEE eScience 2026)

### Takeaway
Acropolis adds ingest-time, per-format extraction and LLM summaries to an HPC tiered storage runtime and exposes one MCP tool, `semantic_query(prompt, k)`. It reports the same accuracy as a grep/glob agent (70/70 vs 69/70) at about 3.1× fewer tokens. It has no query-as-path, no versioning, no transactions; its file system mount is a plain ingest path. It is the best peer-reviewed 2026 data point that a search tool *alongside* file tools reduces agent cost.

### Cited Findings
All from the paper [primary, read in full] — [Pawar, Logan, Cernuda Garcia, Sun, Kougkas, "Acropolis: A Portable, AI-Driven Semantic Search System for HPC", 2026 IEEE eScience, pp. 319–327, DOI 10.1109/eScience70237.2026.00045](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf); abstract page — [grc.iit.edu](https://grc.iit.edu/gnosis/publications/pawar-2026-acropolis-1f2a/)

- Problem statement: agents "locate files by issuing speculative regex queries through glob, grep, and file reads—a guess-and-check loop expensive in tool calls and tokens". — [paper](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Design: built on CLIO, an existing multi-tiered I/O runtime. Producers mount it through a libfuse adapter and write normally; on each `write()` a path-pattern configuration decides whether to schedule a background ingest; "the `write()` call returns as soon as the bytes are durable"; indexing is asynchronous. — [paper §III-A](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Data model: a *Blob* is a named binary payload; a *Tag* groups related Blobs. One Tag per file holds the content, a `description` Blob and a `summary` Blob. — [paper §III-A](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Per-format extraction: handlers are "selected by the file's extension" (HDF5 via `H5Lvisit`, netCDF, a generic fallback); "A new file format is added by registering a new handler keyed on the extension". — [paper §III-B](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Adaptive depth: L0 path only; L1 adds structural metadata and an embedding; L2 adds a head/tail 4 KB content sample and the LLM summary. Per-file overrides via extended attributes `user.acropolis.depth` and `user.acropolis.depth_recursive`. — [paper §III-C](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Idempotency: an `input_hash` over (input bytes, configuration entry, operator version) is stored with the summary; a matching hash skips the model call, so "the pipeline therefore behaves as a content-addressable cache". — [paper §III-C](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Search back ends behind one `QueryEngine` interface (`Add`, `Update`, `Remove`, `Search`): in-process BM25, Elasticsearch (keyword, vector, RRF hybrid), Qdrant, Neo4j (keyword, vector, RRF). One engine per deployment; results are not merged across engines. — [paper §III-D](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Agent interface: a single MCP tool `semantic_query(prompt, k)` returning ranked paths, scores and (at L2) summaries. No virtual-directory or path-as-query interface is described. — [paper §III-E](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Ingest cost on 1,886 source files: L0 228.8 s, L1 404 s, L2 2,958 s; metadata extraction plus search-engine indexing is "under 7% of total ingest cost at every level" — the LLM summary dominates. — [paper §IV-B](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Retrieval: on 149 CMIP6 files (67 GB), L0→L1 is flat; L1→L2 raises recall at k=5 from below 40% to about 80% for the best keyword/hybrid engines; every engine plateaus by k≈10; "the keyword family climbs to the plateau fastest, the dense family climbs slowest". — [paper §IV-C](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Agent result (Claude Code, 70 queries): accuracy 70/70 (Acropolis) vs 69/70 (shell tools only) vs 67/70 (Chroma context-1 model in a custom harness) — reported "as a match rather than a win"; tool calls per query ≈1.00 vs 1.50 vs 1.89; tokens per query 3,574 vs 11,219 vs 11,327 ("a 3.1× reduction versus the baseline"). — [paper §IV-G](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Summariser sensitivity: Qwen2.5-Coder 14B 70/70, Gemma2 27B 66/70, Qwen2.5 7B 61/70; summary length 4→10 sentences moves accuracy 61/70→70/70. — [paper §IV-D, IV-E](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Limitations stated: one domain; queries "authored by the same team that assembled the corpus"; 1–4 query differences are below the benchmark's resolution; end-to-end results on a single node; ingest cost measured only at thousand-file scale. — [paper §V](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Related-work claims in the paper (not independently checked): VAST Data, WEKA NeuralMesh and IBM Storage Scale Content-Aware Storage embed vector search in the storage layer and are closed source; IBM's uses Docling parsing and propagates file-system ACLs to search results. — [paper §II](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Versioning, snapshots, transactions, conflict handling: not described anywhere in the paper. (Absent.) — [paper](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)

### Inferences
- Acropolis is the modern version of Gifford's transducer + asynchronous indexer, with an MCP tool in place of virtual directories. It supports design point (3) (extension-keyed handlers, hash-based idempotent re-extraction) and (4)/(6) (hybrid BM25+vector search exposed through MCP), and gives no support or counter-evidence for (1), (5), (7).
- The measured benefit is token and call efficiency, not accuracy: a capable agent with grep already hit the ceiling on 149 files. Any claim that a search folder improves *correctness* would need a larger or harder corpus than this.
- The finding that keyword engines reach the plateau fastest and that LLM summaries, not embeddings of raw structure, carried the gain suggests BM25 over good extracted text is the high-value component of a hybrid search folder.

### Gaps
- No code repository link for Acropolis was found.
- The PDF host's TLS certificate had expired on the access date; the paper was retrieved over plain HTTP from the authors' institutional page.

---

## 6. Other 2025–2026 agent file systems and virtual file systems: which offer query-as-path, transactional writes, snapshots or search-as-directory?

### Takeaway
By late 2026 "a file system for agents" is a crowded category, but products cluster into four groups — database-backed virtual file systems (TigerFS, AgentFS, Cloudflare Computer, ChromaFs), versioned/branching file systems (Mesa, Archil, lakeFS Mount, Letta MemFS, git-backed mounts), object-store mounts (S3 Files, Mountpoint, JuiceFS) and context stores with a file metaphor (OpenViking, Supermemory SMFS, Anthropic memory tool, Skills). Only TigerFS offers query-as-path pushed down to SQL; only lakeFS Mount documents commit-pinned reads; none was found that exposes ranked hybrid search as a directory, shows distinct entry counts in structured value listings, or translates file content into verified records on save.

### Cited Findings

**TigerFS (Timescale / Tiger Data)** — closest overall; see also section 8
- "A versioned filesystem backed by PostgreSQL, and a filesystem interface to PostgreSQL. Built for agents." "Every file is a real PostgreSQL row. Directories are tables. File contents are columns." FUSE on Linux, NFS on macOS. MIT. v0.7.0 at access date; 729 stars; "TigerFS is early, but the core idea is stable." [primary, read] — [github.com/timescale/tigerfs](https://github.com/timescale/tigerfs)
- Announced by Mike Freedman on X ("Agents don't need fancy APIs or SDKs, they love the file system"; post date not shown in the result); InfoQ coverage is filed under April 2026. [snippet] — [X post](https://x.com/michaelfreedman/status/2034291102346326416), [InfoQ](https://www.infoq.com/news/2026/04/tigerfs-postgresql-filesystem)
- Query-as-path ("data-first" mode): dot-directories `.by/`, `.filter/`, `.order/`, `.first/`, `.last/`, `.sample/`, `.columns/`, `.export/` can be chained and "push down to a single optimized SQL query", e.g. `.by/customer_id/123/.order/created_at/.last/10/.export/json`. "Every path resolves to optimized SQL pushed down to the database." [primary, read] — [README](https://github.com/timescale/tigerfs)
- Markdown mapping ("file-first" mode): "Frontmatter becomes columns, body becomes text." [primary, read] — [README](https://github.com/timescale/tigerfs)
- Writes: README claims atomic writes and "full ACID guarantees"; directory moves are "atomic database operations". It does not state that one save equals one transaction, and describes no isolation level or conflict detection. [primary, read] — [README](https://github.com/timescale/tigerfs)
- History: `.history/<file>/` lists timestamped versions (e.g. `2026-02-24T150000.123Z-abc123def`), `.history/.by/<file_id>/` survives renames; `.log/` records every create/edit/rename/delete; `.savepoint/` named bookmarks (auto after 30 minutes idle); `.undo/` by log id, to log id, or to savepoint, applied with `touch .apply`. [primary, read] — [docs/history.md](https://github.com/timescale/tigerfs/blob/main/docs/history.md)
- History requires TimescaleDB: "Will not work on vanilla PostgreSQL." History applies to file-first workspaces only; data-first tables get no history, and writes through `.tables/` bypass the history trigger. [primary, read] — [docs/history.md](https://github.com/timescale/tigerfs/blob/main/docs/history.md)
- Not present: a read-only point-in-time view of the whole tree; conflict detection ("if two users interleave edits on the same file, undoing one user's changes also reverts the other user's interleaved edits"); full-text or vector search (only `grep`, `.by/`, `.filter/`). "No branches, no merges, no conflicts." [primary, read] — [docs/history.md](https://github.com/timescale/tigerfs/blob/main/docs/history.md), [README](https://github.com/timescale/tigerfs)
- Editor behaviour: "Atomic editors can produce 2-3 entries per logical save." [primary, read] — [docs/history.md](https://github.com/timescale/tigerfs/blob/main/docs/history.md)

**Mintlify ChromaFs** [vendor, read; post dated 24 March 2026]
- A virtual file system that intercepts UNIX commands and turns them into queries on the existing Chroma collection; built on Vercel Labs' `just-bash` and its pluggable `IFileSystem`. Commands: `grep`, `cat`, `ls`, `find`, `cd`. — [mintlify.com blog](https://www.mintlify.com/blog/how-we-built-a-virtual-filesystem-for-our-assistant)
- Read-only: "Every write operation throws an `EROFS` (Read-Only File System) error." — [mintlify.com blog](https://www.mintlify.com/blog/how-we-built-a-virtual-filesystem-for-our-assistant)
- Grep is two-phase: flags are converted to a Chroma `$contains`/`$regex` filter ("Chroma acts as a coarse filter"), matching chunks are prefetched into Redis, then grep runs in memory as the fine filter. The whole tree is one gzipped JSON document (`__path_tree__`) so `ls`/`cd`/`find` need no network call. Access control prunes the tree per user. — [mintlify.com blog](https://www.mintlify.com/blog/how-we-built-a-virtual-filesystem-for-our-assistant)
- Numbers: p90 session creation about 46 s (sandbox) vs about 100 ms; marginal cost about $0.0137 per conversation vs about $0; "30,000+ conversations a day". No answer-quality comparison against RAG is given; no versioning or snapshots. — [mintlify.com blog](https://www.mintlify.com/blog/how-we-built-a-virtual-filesystem-for-our-assistant)

**Vercel just-bash / bash-tool** [snippet]
- `just-bash` is a TypeScript bash reimplementation with an in-memory/pluggable file system; `bash-tool` is Vercel's open-source sandboxed file-system tool for agents. Vercel reports its internal text-to-SQL agent d0 became 3.5× faster with 37% fewer tokens after replacing 80% of its tools with bash over semantic-layer files. — [vercel.com: filesystems and bash](https://vercel.com/blog/how-to-build-agents-with-filesystems-and-bash), [vercel.com KB](https://vercel.com/kb/architecture/agents). A third-party explainer notes the often-quoted accuracy gain rests on five test queries. — [rapidfire.ai](https://www.rapidfire.ai/learn/agent-harness)

**Cloudflare** [snippet]
- `@cloudflare/computer` (open-source preview 3 August 2026; older repo `cloudflare/workspace`): SQLite inside a Durable Object is the source of truth for the file system (about 10 GB ceiling); three execution back ends share it — a Worker running `just-bash`, a container where a daemon exposes the SQLite state as a FUSE mount, and a dynamic Worker. R2 is a read-only mount source. — [github.com/cloudflare/workspace](https://github.com/cloudflare/workspace), [cloudflare/computer docs](https://github.com/cloudflare/computer/blob/main/docs/README.md)
- ArtifactFS mounts a Git repository as a local file system and hydrates content on demand. [via vendor blog, read] — [Freestyle blog, 2 May 2026](https://www.freestyle.sh/blog/engineering/agent-filesystems-git)
- Cloudflare Containers have had "Native FUSE support since 2025-11-21". [vendor, read] — [agent-fs FUSE compatibility](https://agent-fs.dev/docs/fuse-compat)

**Archil** [vendor; all figures self-reported]
- Managed POSIX file system on replicated SSD with optional two-way sync to S3/GCS/R2; the same disk is reachable through mounts and an S3-compatible API. [snippet] — [archil.com comparison](https://archil.com/compare/best-storage-for-ai-agents)
- "The unit of atomicity for agents is a task, a goal, or a turn." Copy-on-write checkpoints "before and after a turn" and branches; merge is not delivered ("requires that the file system, as a primitive, continues to evolve" toward a database); conflict detection is mentioned without a mechanism. Notes a TextEdit save is a "5-step process". [vendor, read; post by Hunter Leath, 1 May 2026] — [archil.com post](https://archil.com/post/building-file-system-transactions-for-agents)
- Checkpoints/branches generally available per a 3 November 2026 article; median about 13 ms per checkpoint and 33 ms per branch; individual branches/checkpoints cannot be deleted; not available on bring-your-own-bucket mounts per the docs (other pages say Enterprise only — sources conflict). [snippet] — [archil.com guide](https://archil.com/guides/storage-for-agents/copies-and-references), [docs.archil.com](https://docs.archil.com/guides/storage/mount-existing-bucket)

**Mesa** [snippet]
- Launched 28 April 2026 as "a versioned filesystem for agents": POSIX-compatible, FUSE mount on Linux or an in-process sandboxed bash via SDK; branching instead of locks; advertises Git compatibility and branch/diff/merge under 50 ms; sparse materialisation; per-agent access control. YC S24. — [mesa.dev launch post](https://www.mesa.dev/blog/introducing-mesa-filesystem-for-agents), [mesa.dev file storage](https://www.mesa.dev/features/file-storage)

**lakeFS Mount (Everest)** [vendor docs, read]
- "In read-only mode, lakeFS Mount pins a specific commit ID." "If you provide a branch name, it will resolve to the HEAD commit at the time of mounting." It "will not reflect subsequent commits to that branch unless you unmount and remount." — [docs.lakefs.io/mount](https://docs.lakefs.io/mount/)
- Write mode: changes reach lakeFS "only after they are committed using the `everest commit` command"; "The new commit is merged to the original branch using a `source-wins` strategy"; "Writes to a mount directory during a commit operation may be lost." — [docs.lakefs.io/mount](https://docs.lakefs.io/mount/)
- Write-mode limits: "File and directory rename operations are not supported." "Temporary files are not supported." "Hard links and symbolic links are not supported." "POSIX file locks (`lockf`) are not supported." — [docs.lakefs.io/mount](https://docs.lakefs.io/mount/)
- "Available in lakeFS Enterprise." Default protocol NFS (macOS NFS v3; Windows CFAPI); FUSE appears for the mount-server and the Kubernetes CSI driver. — [docs.lakefs.io/mount](https://docs.lakefs.io/mount/)

**Amazon S3 Files, Mountpoint, S3 Vectors, S3 Metadata** [snippet]
- S3 Files: generally available 7 April 2026; mounts a bucket over NFS v4.1/4.2 on an EFS-based back end with about 1 ms latency on active data; bidirectional sync with the S3 API (NFS writes are visible through S3 "after sync"); file locking and POSIX permissions; requires bucket versioning. — [InfoQ](https://www.infoq.com/news/2026/04/aws-s3-files/), [AWS What's New](https://aws.amazon.com/about-aws/whats-new/2026/04/amazon-s3-files/)
- Mountpoint for Amazon S3: no rename emulation on general-purpose buckets, no overwrite/random write/append to existing files, no symlinks or locking. A Daytona issue reports `EINVAL`/`EXDEV` failures from the write-temp-then-rename pattern used by SQLite and JSON config writers and proposes replacing mount-s3 with JuiceFS. — [llms3.com: Mountpoint](https://llms3.com/node/mountpoint-for-amazon-s3), [Daytona issue #5006](https://github.com/daytonaio/daytona/issues/5006)
- S3 Vectors: generally available around December 2025; about 100 ms queries; up to 50 metadata keys per vector. Sources conflict on the per-index ceiling (2 billion vs 1 billion). It is an API (`query-vectors`), not a path interface. — [AWS blog](https://aws.amazon.com/blogs/aws/amazon-s3-vectors-now-generally-available-with-increased-scale-and-performance/), [InfoQ](https://www.infoq.com/news/2026/01/aws-s3-vectors-ga/)
- S3 Metadata: generally available 27 January 2025; object metadata lands in managed Iceberg tables (journal, inventory, annotation) queried with SQL through Athena/Redshift/Spark — query by SQL, not by path. — [AWS What's New](https://aws.amazon.com/about-aws/whats-new/2025/01/amazon-s3-metadata-generally-available), [AWS docs: system tables](https://docs.aws.amazon.com/AmazonS3/latest/userguide/use-amazon-s3-system-tables.html)

**JuiceFS** [snippet]
- POSIX file system whose metadata lives in a pluggable engine (Redis, PostgreSQL, TiKV, SQLite, …) and whose data is numbered block objects under `chunks/` in object storage. SQLite suits a single client; shared mounts need Redis or PostgreSQL. The bucket alone cannot rebuild the namespace. — [microsandbox docs](https://docs.microsandbox.dev/examples/data/juicefs-s3), [llms3.com: POSIX over S3](https://llms3.com/guides/posix-over-s3)

**DuckDB Hive partitioning** [snippet]
- Folder names containing a partition key, an equals sign and its value are recognised as Hive partitions by default; predicates on partition keys are pushed down to prune files; works over `s3://` globs; `glob()` previews matches. These directories are physical object-key prefixes. TuskDB computes entry membership on demand. — [DuckDB documentation PDF](https://blobs.duckdb.org/docs/duckdb-docs.pdf), [duckdblab.org](https://duckdblab.org/en/post/duckdb-parquet-partition-pruning/)

**Letta memory file system (MemFS / Context Repositories)** [snippet]
- "Context Repositories: Git-based Memory for Coding Agents" launched February 2026: one git repository per agent, Markdown with YAML frontmatter, a commit behind each edit; the `system/` folder is loaded every turn and other files are read on demand; background memory sub-agents work in git worktrees. Keyword/semantic search is a separate add-on. Letta's "Next Phase" post deprecates the older server memory tools in favour of file operations. — [letta.com: next phase](https://www.letta.com/blog/our-next-phase/), [meshnote.io](https://meshnote.io/blog/letta-code-memory), [arXiv 2612.15556](https://arxiv.org/pdf/2612.15556)

**Anthropic memory tool** [primary docs, read]
- Status "stable" on the Claude API and cloud platforms; tool type `memory_20250818`; no beta header required. Six commands: `view`, `create`, `str_replace`, `insert`, `delete`, `rename`, all under `/memories`. — [platform.claude.com memory tool](https://platform.claude.com/docs/en/agents-and-tools/tool-use/memory-tool)
- "The memory tool operates client-side: Claude requests file operations, and your application runs them." "The `/memories` path is a prefix that your handler maps onto real storage, such as a per-user directory or keys in a database." — [memory tool docs](https://platform.claude.com/docs/en/agents-and-tools/tool-use/memory-tool)
- The API injects "ALWAYS VIEW YOUR MEMORY DIRECTORY BEFORE DOING ANYTHING ELSE". The docs require path-traversal validation and mention nothing about versioning, search, or transactions (absent). — [memory tool docs](https://platform.claude.com/docs/en/agents-and-tools/tool-use/memory-tool)

**Agent Skills directories** [snippet; third-party guides only]
- A skill is a folder with a `SKILL.md`; about 100 tokens of metadata are loaded per skill and the body is read on demand ("progressive disclosure"). Anthropic released the format in October 2025 and published it as an open standard on 18 December 2025; Codex and Cursor adopted it (December 2025, January 2026). One pair of sources says governance moved to the Linux Foundation's Agentic AI Foundation on 22 October 2026 (not verified). — [dev.to](https://dev.to/destiny_studio/the-agent-skills-open-standard-one-skillmd-many-agents-248h), [getlockstep.dev](https://www.getlockstep.dev/blog/agent-skills-open-standard)

**OpenViking (Volcengine/ByteDance)** [snippet]
- Open-source "context database" with a `viking://{scope}/{path}` virtual file system (scopes: resources, user, agent) navigated with ls/tree/read/write/grep; tiered loading L0 abstract, L1 directory overview, L2 full content; searches can be scoped to a directory subtree; "Live Context" places a remote MCP tool at a path. — [github.com/volcengine/OpenViking](https://github.com/volcengine/OpenViking), [viking URI doc](https://github.com/volcengine/OpenViking/blob/main/docs/en/concepts/04-viking-uri.md), [arXiv 2606.16903](https://arxiv.org/pdf/2606.16903)

**Supermemory SMFS** [vendor, read; 28 May 2026]
- "Agentic Filesystem powered by FUSE"; "Grep and some other commands are replaced to give the agent an option to do semantic search as well"; OCR text for images; auto-generated `/profile.md`. Implementation details, write semantics and versioning are not described in the post. — [supermemory.ai blog](https://supermemory.ai/blog/smfs-making-agentic-retrieval-55-cheaper-and-more-accurate/)

**AGFS (c4pt0r)** [snippet]
- "Aggregated File System", a Plan 9 tribute open-sourced 16 December 2025 by PingCAP's CTO: plugins `queuefs`, `kvfs`, `s3fs`, `sqlfs`/`sqlfs2`, `heartbeatfs`, `memfs` behind an HTTP API, a shell and a Linux FUSE mount. `sqlfs2` uses a Plan 9-style session: read a `ctl` file for a session id, then use `query`/`execute` files. A "VectorFS" appears only as a hypothetical in a third-party blog; not confirmed as shipped. — [github.com/c4pt0r/agfs](https://github.com/c4pt0r/agfs), [deepwiki](https://deepwiki.com/c4pt0r/agfs)

**Others seen only in passing** [snippet]
- `jtmthf/agent-fs`: "agent-native, object-backed, versioned filesystem" with FUSE, block-device and ConnectRPC access, backed by S3-compatible objects plus PostgreSQL. — [github.com/jtmthf/agent-fs](https://github.com/jtmthf/agent-fs)
- BranchFS: a small Rust FUSE research prototype in "Fork, Explore, Commit: OS Primitives for Agentic Exploration". — [arXiv 2602.08199](https://arxiv.org/pdf/2602.08199)
- ragfs: FUSE project with `.ragfs/.similar` / `.semantic/.similar` paths and directory-scoped vector search; behaviour of those paths not confirmed. — [ragfs PR #60](https://github.com/Venere-Labs/ragfs/pull/60)
- US patent 11080235 describes remote search hits surfaced as virtual files in a mounted sub-tree via a FUSE handler (prior art for search-as-directory). — [USPTO](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/11080235)
- Sandbox FUSE availability (E2B yes; Modal no; Fly.io no; hosted Codespaces no) is covered in section 7. — [agent-fs FUSE compatibility](https://agent-fs.dev/docs/fuse-compat)

**Capability matrix** (cells summarise the findings above; "—" means not documented in the sources read, not proven absent)

| System | Query-as-path | Transactional file writes | Snapshots / history | Search via the file interface | Status (Dec 2026) |
|---|---|---|---|---|---|
| Gifford SFS (1991) | Yes: `field:/value`, conjunctive | — (symlinks to real files) | — | `text:/word` paths, unranked | Research prototype |
| Plan 9 wikifs | — | Per page, optimistic timestamp check | Per-page timestamp directories | — | Part of Plan 9 |
| TMSU / Tagsistant | Yes: tag paths, boolean | — | — | — | Last releases years old |
| LSFS | — | — (process lock) | Per-file rollback API | — (API call) | Standalone repo dormant since Mar 2025 |
| AgentFS | — | Writes tied to SQLite transactions | Copy the `.db` file; WAL | — | BETA |
| Acropolis | — | — | — | — (one MCP tool) | Peer-reviewed prototype |
| TigerFS | Yes: `.by/.filter/.order/...` → one SQL | "full ACID" claimed; no conflict detection | `.history/<file>/<ts>`, `.log`, `.savepoint`, `.undo` (TimescaleDB only) | grep and column filters only | v0.7.0, "early" |
| ChromaFs | — | Read-only (`EROFS`) | — | grep → Chroma filter | In production at Mintlify |
| lakeFS Mount | — | Explicit `everest commit`, source-wins | Read mount pinned to commit ID | — | Enterprise only |
| Archil | — | Checkpoint per turn; no merge | Checkpoints, branches | — | GA Nov 2026 (vendor) |
| Mesa | — | — | Branches, diff, merge | — | Launched Apr 2026 |
| Letta MemFS | — | One git commit per edit | git history | Add-on | Built into Letta Code |
| S3 Files | — | — | S3 object versioning | — | GA Apr 2026 |
| SMFS | — | — | — | grep replaced by semantic grep | Vendor product |
| OpenViking | — | — | — | Directory-scoped search API | Open source |
| Anthropic memory tool | — | Client's choice | Client's choice | — | Stable |

### Inferences
- Of the seven design points, the ones with multiple live precedents are (5)'s "mount a database as files" (TigerFS, AgentFS, Cloudflare Computer), (7)'s history directories (TigerFS, wikifs) and (6)'s dual file/S3 access (Archil, S3 Files). The ones with a single precedent are (1) query-as-path to SQL (TigerFS) and commit-pinned reads (lakeFS Mount). No 2025–2026 precedent was found for distinct entry counts in structured value listings, a ranked text search directory, or content-to-record translation on save.
- "SQLite or PostgreSQL metadata plus object storage" has a mature structural precedent in JuiceFS's pluggable metadata engine (SQLite for a single client, PostgreSQL for shared mounts). TigerFS shows the cost of the opposite choice: its history feature is tied to one PostgreSQL extension ("Will not work on vanilla PostgreSQL").
- Mounts on macOS use NFS, not FUSE, in every product that documents it (AgentFS, TigerFS, lakeFS Mount, agent-fs). A design that says "FUSE mount" needs an NFS (or equivalent) path for macOS to match the field.
- ChromaFs and Cloudflare's Worker back end show a third option besides FUSE and MCP: an in-process virtual shell (`just-bash`) whose file-system calls are answered by the store. That gives agents `ls`/`grep`/`cat` semantics with no kernel mount and no sandbox privileges.
- TigerFS's remark that "Atomic editors can produce 2-3 entries per logical save" and lakeFS's "Temporary files are not supported" are direct evidence that "one save = one commit" is not automatic over a POSIX mount.

### Gaps
- **Fireworks**: no file-system offering was found; nothing is claimed.
- **Daytona, E2B**: only FUSE availability (E2B) and the mount-s3 issue (Daytona) were found; no first-party agent file-system product was examined.
- JuiceFS trash, clone and snapshot behaviour, and its S3 gateway, were not retrieved from primary docs.
- Mesa, Letta MemFS, OpenViking, AGFS, Cloudflare Computer, S3 Files and Archil GA details come from search summaries; primary pages were not opened.
- Whether AGFS ships a vector-search plugin and what ragfs's `.similar` paths return are unconfirmed.
- I did not search for systems that convert file content (such as a footnote) into verified structured records on save, because describing that feature in a query would disclose the private design. TigerFS's frontmatter-to-columns mapping is the nearest thing seen.

---

## 7. Evidence that file/grep interfaces help agents versus vector/graph retrieval APIs, and known pitfalls of FUSE for agents

### Takeaway
The 2025–2026 evidence supports "agents do well with file and grep tools" but does not support "files beat structured queries": the one controlled comparison against SQL (Vercel/Braintrust) had SQL at 100% and bash-over-files at 52.7% before fixes, with a hybrid winning; grep's lead over vectors is real with inline tool results and vanishes or reverses in other harnesses (PwC); and the two best-measured systems (Acropolis, SMFS) show a search tool *added to* file tools cuts tokens by half to two-thirds. FUSE specifically is unavailable in several common agent sandboxes and interacts badly with editor save patterns.

### Cited Findings

**Evidence for file/grep interfaces**
- Letta, "Benchmarking AI Agent Memory: Is a Filesystem All You Need?" (12 August 2025): an agent with file tools (`grep`, `search_files`, open/close) over uploaded conversation files scored 74.0% on LoCoMo with GPT-4o mini versus 68.5% reported by Mem0 for its best graph variant. Letta attributes this to models being trained on coding-style file tools and concludes agent design matters more than the memory tool. [snippet; the Letta page returned HTTP 403] — [letta.com](https://www.letta.com/blog/benchmarking-ai-agent-memory/), [signals.aktagon.com summary](https://signals.aktagon.com/articles/2026/02/benchmarking-ai-agent-memory-is-a-filesystem-all-you-need/)
- Criticism of that comparison [snippet]: both figures are self-reported from different pipelines; a later critique says about 6.4% of the LoCoMo answer key is wrong and the GPT-4o mini judge passed about 63% of deliberately wrong answers; Zep reports 75.1% for itself. — [QingyaFan blog issue #277](https://github.com/QingyaFan/blog/issues/277), [Medium critique (author discloses a commercial stake)](https://medium.com/@nicoloboschi/file-based-agent-memory-great-demo-good-luck-in-prod-02316bf1611e)
- Sen et al. (PwC), "Is Grep All You Need? How Agent Harnesses Reshape Agentic Search", arXiv 2605.15184 (14 May 2026): 116 LongMemEval questions across a custom harness (Chronos), Claude Code, Codex CLI and Gemini CLI, with tool results delivered inline or as files. Grep "generally outperforms vector retrieval" in experiment 1, but scores "depend strongly on the harness and tool-calling style". [primary abstract, read] — [arXiv abstract](https://arxiv.org/abs/2605.15184)
- Numbers from that paper [snippet, via secondary write-ups]: inline, grep won all ten harness–model pairs (e.g. 93.1% vs 83.6% for Claude Opus 4.6 on Chronos; 93.1% vs 75.9% for GPT-5.4 on Codex CLI). With file-based delivery, half of the ten pairs favoured vectors (e.g. Claude Code + Opus 4.6: grep 68.1%, vector 79.3%). The same model on inline grep scored 16.4 points lower in Claude Code than in Chronos. — [arXiv PDF](https://arxiv.org/pdf/2605.15184), [latenteval.ai](https://latenteval.ai/research/is-grep-all-you-need)
- Anthropic, "Effective context engineering for AI agents" (29 September 2025): describes "just in time" context loaded through tools; credits glob and grep in Claude Code with avoiding stale indexes; treats folder layout, names and timestamps as usable metadata; frames this as a hybrid, not a replacement for retrieval. [snippet] — [anthropic.com](https://www.anthropic.com/research/effective-context-engineering-for-ai-agents)
- Claude Code lead Boris Cherny is quoted secondhand saying agentic search "out-performed RAG for the kinds of things people use Code for"; exact wording and venue differ between sources. [snippet, secondhand] — [vadim.blog](https://vadim.blog/claude-code-no-indexing/)
- Mintlify replaced chunk retrieval with a virtual file system so the assistant can "search for exact strings, read full pages, and traverse the structure on its own"; no quality numbers given. [vendor, read] — [mintlify.com](https://www.mintlify.com/blog/how-we-built-a-virtual-filesystem-for-our-assistant)

**Evidence that structure or search on top of files matters**
- Vercel/Braintrust, "Testing if 'bash is all you need'" (22 January 2026; Ankur Goyal, Andrew Qu; Claude Sonnet 4.5; GitHub issues/PRs, about 68,000 JSON files vs the same data in SQLite). Initial run: SQL 100% accuracy, 155,531 tokens, $0.51, 45 s; bash 52.7%, 1,062,031 tokens, $3.34, 401 s; file-system (search + read tools only) 63.0%, 1,275,871 tokens, $3.89, 126 s. After fixing `just-bash` performance (`stat()` over 68,000 files caused 10-second timeouts) and five flawed expected answers, "the performance gap narrowed considerably" (no post-fix table published). A hybrid bash + SQLite agent "consistently hits 100% accuracy" at about twice the tokens of SQL alone. Conclusion: SQL "remains the most direct path" for structured questions; bash is valuable for verification. [vendor, read] — [vercel.com](https://vercel.com/blog/testing-if-bash-is-all-you-need), [braintrust.dev](https://www.braintrust.dev/evals/bash-agent-evals)
- Acropolis (peer-reviewed): shell tools alone 69/70 at 11,219 tokens and 1.50 calls per query; with one semantic search tool added 70/70 at 3,574 tokens and 1.00 calls. [primary, read] — [Acropolis paper](http://cs.iit.edu/~scs/assets/files/pawar2026acropolis.pdf)
- Supermemory SMFS (vendor-built benchmark "xAFS", 220 + 220 trials): at about 10,000 files a plain file-system agent "collapses to 69%" while SMFS holds 81%; total cost "$2,103 vs $946. 55% cheaper"; 53.8% fewer tokens. The same company built both the benchmark and the system. [vendor, read] — [supermemory.ai](https://supermemory.ai/blog/smfs-making-agentic-retrieval-55-cheaper-and-more-accurate/)
- Agentic grep is expensive per query: the LMEB paper's appendix reports about 80K tokens (single-hop) and 209K tokens (multi-hop) per LoCoMo query for agentic grep. [snippet] — [arXiv 2603.12572](https://arxiv.org/pdf/2603.12572)
- LSFS's own table: a correctly written grep reaches F1 1.000 on keyword retrieval where the LLM-driven API reaches about 0.9. [primary, read] — [arXiv 2410.11843](https://arxiv.org/html/2410.11843v4)
- Related code-search papers exist (arXiv 2611.20455 "Embeddings vs. Grep: Rethinking the Dense Advantage in Code Search"; arXiv 2608.01507 on repository-level code QA) but their results were not retrieved. [snippet, titles only] — [arXiv 2611.20455](https://arxiv.org/pdf/2611.20455), [arXiv 2608.01507](https://arxiv.org/pdf/2608.01507)

**FUSE pitfalls for agents**
- Requirements: "FUSE requires `/dev/fuse` and the `SYS_ADMIN` capability inside the container." [vendor docs, read; page last checked 2026-05] — [agent-fs.dev FUSE compatibility](https://agent-fs.dev/docs/fuse-compat)
- Where FUSE does not work (same source): gVisor/runsc ("stub FUSE client only"; affects GKE Sandbox and Cloud Run gen1); Kubernetes restricted Pod Security Standard ("Direct FUSE mounts are not possible"); GKE Autopilot; hosted GitHub Codespaces (ignores `--device`); Modal sandboxes (no `/dev/fuse` for user code); Fly.io Machines (kernel lacks `CONFIG_FUSE_FS`). Conditional: rootless Podman, Kubernetes baseline. Works: rootful Docker/Podman with flags, privileged Kubernetes, Cloudflare Containers, E2B (Firecracker), Kata, Apple Container. macOS host: "a local NFS server instead of FUSE". Universal fallback: "the CLI / MCP / HTTP API paths are always available." — [agent-fs.dev FUSE compatibility](https://agent-fs.dev/docs/fuse-compat)
- macOS uses NFS rather than FUSE in AgentFS, TigerFS and lakeFS Mount as well. — [AgentFS README](https://github.com/tursodatabase/agentfs), [TigerFS README](https://github.com/timescale/tigerfs), [lakeFS Mount docs](https://docs.lakefs.io/mount/)
- Editor save patterns: TigerFS records that "Atomic editors can produce 2-3 entries per logical save". — [TigerFS docs/history.md](https://github.com/timescale/tigerfs/blob/main/docs/history.md). Archil's founder calls a TextEdit save a "5-step process" and notes "File systems make it possible that any of these intermediate states are viewable." — [archil.com post](https://archil.com/post/building-file-system-transactions-for-agents)
- Rename and temp files on object-backed mounts: lakeFS write mode — "File and directory rename operations are not supported." "Temporary files are not supported." — [lakeFS Mount docs](https://docs.lakefs.io/mount/). Mountpoint for S3 fails the write-temp-then-rename pattern with `EINVAL`/`EXDEV` [snippet] — [Daytona issue #5006](https://github.com/daytonaio/daytona/issues/5006)
- Inode identity: an editor's temp-file-plus-rename save replaced a file's inode and silently invalidated a Landlock rule in a running agent sandbox (a sandbox, not FUSE, bug — but the same save pattern). [snippet] — [team-agents issue #950](https://github.com/mateusz-szczyrzyca/team-agents/issues/950)
- Performance cliffs in virtual file systems: `stat()` calls across about 68,000 files caused 10-second timeouts in `just-bash` until optimised. — [vercel.com](https://vercel.com/blog/testing-if-bash-is-all-you-need)
- Architecture warning: "The trap is making the FUSE layer both the interface and the source of truth." If the mount is authoritative you must answer versioning, review, merging and "proving what the agent saw". "FUSE is an excellent presentation layer." [vendor, read; Freestyle sells hosted Git] — [freestyle.sh blog, 2 May 2026](https://www.freestyle.sh/blog/engineering/agent-filesystems-git)
- BeFS live queries: a watcher can open a file that "isn't fully created yet" because index insertion fires the notification — an old instance of the half-written-file hazard. [snippet] — [Practical File System Design](https://archive.org/stream/practical-file-system-design/practical-file-system-design_djvu.txt)
- Query-path semantics versus POSIX: Tagsistant needed an explicit `@/` terminator so recursive scans (e.g. `find`, `grep -r`) stop descending infinite query paths. [snippet] — [Tagsistant manual](https://tagsistant.net/docs/manual_081/)

### Inferences
- The evidence favours offering *both* a file-shaped surface and structured/ranked query tools. A design that makes structured queries reachable as paths (point 1) and search reachable as a folder (point 4) is consistent with the "hybrid wins" results from Vercel/Braintrust, Acropolis and SMFS, but none of those studies tested a path-encoded query or a search directory against an equivalent MCP tool call. That specific question is untested in the literature I found.
- The PwC finding that the harness changes outcomes more than the retrieval method implies that how results are delivered (inline text versus files to be read) matters; a search *folder* delivers results as files to open, which is the delivery mode in which grep lost its advantage in that study. This is a risk to check, not a proven defect.
- Because FUSE is unavailable in gVisor, Modal, Fly.io, hosted Codespaces and restricted Kubernetes, MCP (or an in-process virtual shell, or the S3 gateway) must be a first-class path rather than a fallback for any deployment into common agent sandboxes. Design point (6) is therefore load-bearing, not optional.
- "One save = one commit" needs explicit handling of temp-file + rename, truncate-then-write, and multi-`write()` sequences; otherwise a single logical save becomes two or three commits (TigerFS) or fails (lakeFS write mode, Mountpoint). wikifs avoided the problem with a dedicated `new` file and an explicit end marker.
- Recursive walkers can generate unbounded combinations of query directories. Tagsistant uses a terminator and TMSU hides empty combinations. TuskDB enumerates a bounded layout and member files. Clients explicitly look up `.fields/` for available actions. Its descriptor files terminate recursion. Conditions joined by `/` constrain the same entry until a bare relation changes the subject.

### Gaps
- No study was found comparing a path-encoded query or search directory with the same capability offered as a tool call.
- No study was found comparing file/grep interfaces with *graph* retrieval APIs specifically, beyond the Letta-versus-Mem0-graph comparison, which is not controlled.
- Post-fix numbers for the Vercel bash agent were not published.
- The "FUSE is All You Need" post (jakobemmerling.de) could not be fetched (DNS failure), and the Letta post returned HTTP 403; both are cited only through search summaries.
- The gVisor FUSE status comes from one vendor's compatibility page (checked 2026-05); I did not verify it against gVisor's issue tracker.

---

## 8. Does any existing system combine query-as-path views with commit-pinned snapshots and transactional file saves? The closest

### Takeaway
I found no existing system that combines all three. **TigerFS** is the closest single system (query paths pushed down to one SQL query, database-backed atomic file writes, per-file history directories) but lacks commit-pinned whole-tree views, conflict detection, and any ranked/semantic search, and its query paths and its history live in two separate modes. The remaining pieces exist separately: commit-pinned mounts in lakeFS Mount, optimistic conflict detection with history directories in Plan 9 wikifs, and query-as-path with transducers in Gifford's SFS.

### Cited Findings
- TigerFS has query-as-path: chained segments "push down to a single optimized SQL query". — [TigerFS README](https://github.com/timescale/tigerfs)
- TigerFS has database-backed writes ("full ACID guarantees") and per-file history at `.history/<file>/<timestamp>`. — [TigerFS README](https://github.com/timescale/tigerfs), [docs/history.md](https://github.com/timescale/tigerfs/blob/main/docs/history.md)
- TigerFS's two halves do not overlap: history is "file-first only"; "data-first tables don't get history". The path-pipeline segments are listed under data-first mode. — [docs/history.md](https://github.com/timescale/tigerfs/blob/main/docs/history.md), [README](https://github.com/timescale/tigerfs)
- TigerFS documents no read-only point-in-time view of the whole tree, no conflict detection for interleaved edits, and no full-text or vector search; it says "No branches, no merges, no conflicts". History needs TimescaleDB. Version 0.7.0, "early". — [docs/history.md](https://github.com/timescale/tigerfs/blob/main/docs/history.md), [README](https://github.com/timescale/tigerfs)
- lakeFS Mount has commit pinning ("pins a specific commit ID") and an explicit commit step with a `source-wins` merge, but no query paths, no rename or temp-file support in write mode, and is Enterprise-only. — [lakeFS Mount docs](https://docs.lakefs.io/mount/)
- Plan 9 wikifs has optimistic conflict detection on save and history as timestamp directories, with no query facility. — [wikifs(4)](https://plan9.io/magic/man2html/4/wikifs)
- Gifford's SFS has query-as-path, value enumeration and transducers with eventual consistency and no versions. — [SFS paper](https://web.mit.edu/6.826/archive/S97/13-Gifford-Semantic-file-systems-paper.pdf)
- AgentFS has SQLite-backed transactional writes and whole-database snapshots by file copy, with no query paths. — [AgentFS README](https://github.com/tursodatabase/agentfs)
- Archil frames per-turn checkpoints as "file system transactions" but has no merge and no specified conflict mechanism. — [archil.com post](https://archil.com/post/building-file-system-transactions-for-agents)
- A targeted search for "search results as a directory" for agents returned no 2026 project that exposes semantic search results as a query-named virtual directory; the nearest are SMFS (semantic grep), ChromaFs (grep translated to a store filter) and older work (SemFS, BeagleFS, US patent 11080235). [snippet] — [supermemory.ai](https://supermemory.ai/blog/smfs-making-agentic-retrieval-55-cheaper-and-more-accurate/), [mintlify.com](https://www.mintlify.com/blog/how-we-built-a-virtual-filesystem-for-our-assistant), [SemFS](https://citeseerx.ist.psu.edu/document?doi=be4bc5c3f26c1f9e77b27010c323d4e79af90d70&repid=rep1&type=pdf)

**Mapping of the seven design points to the nearest existing precedent**

| Design point | Nearest precedent found | What the precedent lacks |
|---|---|---|
| (1) Property and relation conditions, traversal and discovery over one snapshot. One query per page with distinct counts for conditions | TigerFS path pipelines (one SQL); Gifford field/value directories; lakeFS commit pinning | The reviewed examples do not show both commit-pinned listings and counts of distinct matching entries per condition |
| (2) Content-addressed blobs, all paths virtual | Git-backed mounts (ArtifactFS, Mesa, Letta MemFS); Acropolis hash-keyed summaries; Gifford's "limiting case" | Git paths are real tree entries, not computed views |
| (3) Representations supplied by external extractors | Gifford transducers; Acropolis extension-keyed handlers + summary operator | Acropolis validated only LLM summaries, not structural extraction, as a retrieval gain |
| (4) Ranked read-only text search folder | Acropolis hybrid RRF behind an MCP tool; SMFS semantic grep; ChromaFs | None exposes ranked text results as a directory |
| (5) One session per mount, one commit per changed save. The file codec translates paragraph markers into a block map and new citation footnotes into checked records. | TigerFS and AgentFS (DB-backed mount); wikifs (optimistic check, losing write kept); TigerFS frontmatter → columns | No snapshot-session mount; no conflict detection in TigerFS/AgentFS; no verified-record translation anywhere |
| (6) Same paths over MCP and a later S3 gateway | Archil (mount + S3 API); S3 Files (NFS + S3 API); agent-fs (mount + CLI/MCP/HTTP); OpenViking | None combines file mount, MCP and S3 over one virtual query namespace |
| (7) History as directories; time travel by commit | wikifs timestamp directories; TigerFS `.history/`; lakeFS commit-ID URIs; Archil `mount --branch` | TigerFS has no whole-tree point-in-time view; lakeFS has no per-entry history directory |

### Inferences
- The combination in the assessed design appears to be novel as a combination as of December 2026; each individual mechanism has prior art. That is a claim about what my searches surfaced, not proof that nothing exists — small or unpublished projects could have been missed, and the private features could not be searched for directly.
- The differentiators with *no* located precedent are: commit-pinned (reproducible) query listings, distinct entry counts in structured value listings, a ranked text search directory, and conversion of citation footnotes into revision-pinned citations after a successful quote check. These are where a state-of-the-art claim would rest, and also where there is no external evidence yet that the feature helps agents.
- TigerFS is the system to benchmark against and to watch: it is open source (MIT), backed by a database vendor, and already ships query pipelines, history, savepoints and undo. Its weaknesses relative to the assessed design are concrete and documented: PostgreSQL-only, history tied to TimescaleDB, no snapshot isolation for readers described, last-writer behaviour on interleaved edits, no semantic search.
- The category leaders that emphasise versioning (Mesa, Archil, Letta MemFS, Freestyle) all chose *branch-and-merge* or *checkpoint* models rather than optimistic per-save conflict detection. wikifs is the only precedent for the latter. Whether optimistic rejection suits agents better than branching is not addressed by any source found.

### Gaps
- No exhaustive survey exists that I could cite; "no system combines all three" rests on several dozen searches and page reads on 2026-12-21.
- TigerFS's transaction boundaries (is one save one transaction? what isolation level do readers get?) are not documented in the pages read; the code was not inspected.
- lakeFS's storage model (content addressing) and Mesa's internals were not examined in primary sources.
- Dolt-, Nessie- or Iceberg-based file mounts were not investigated.
