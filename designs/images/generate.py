"""Regenerates the figures of the TuskDB design documents.

Each figure is built as SVG and rendered to PNG by headless Chrome (google-chrome must be on the PATH).
Run:  python3 generate.py            # writes the PNG files next to this script
"""
import html, pathlib, subprocess, sys, datetime

import tempfile
OUT = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else pathlib.Path(__file__).resolve().parent
TMP = pathlib.Path(tempfile.mkdtemp(prefix="tuskdb-figs-"))

INK, SUB, FOOT = "#1b1b1b", "#555555", "#666666"
LINE, ACC, ACCFILL, MUTED = "#c6c4b6", "#2f7de1", "#e4eef9", "#ececea"
FONT = "'Liberation Sans', Arial, sans-serif"


def esc(s):
    return html.escape(s, quote=False)


class Fig:
    def __init__(self, name, h, title, sub=None, w=1340):
        self.name, self.w, self.h, self.o = name, w, h, []
        self.text(42, 54, title, 27, INK, "bold")
        if sub:
            self.text(42, 86, sub, 20, SUB)

    def text(self, x, y, t, size=20, color=SUB, weight="normal", anchor="start"):
        self.o.append(f'<text x="{x}" y="{y}" font-size="{size}" fill="{color}" font-weight="{weight}" text-anchor="{anchor}">{esc(t)}</text>')

    def box(self, x, y, w, h, title=None, lines=(), kind="plain", align="center", tsize=22, lsize=20, bold=True, rx=14, tcolor=None):
        fill, stroke, sw, dash = "#ffffff", LINE, 2, ""
        if kind == "accent":
            fill, stroke, sw = ACCFILL, ACC, 3
        elif kind == "muted":
            fill = MUTED
        elif kind == "dashed":
            dash = ' stroke-dasharray="7 6"'
        elif kind == "ghost":
            dash, stroke = ' stroke-dasharray="5 5"', "#dddbd0"
        self.o.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{rx}" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"{dash}/>')
        rows = ([(title, tsize, tcolor or INK, "bold" if bold else "normal")] if title else []) + [(l, lsize, SUB if title else (tcolor or INK), "normal") for l in lines]
        if not rows:
            return
        lh = [r[1] * 1.38 for r in rows]
        total = sum(lh)
        cy = y + (h - total) / 2
        for (t, size, color, weight), step in zip(rows, lh):
            cy += step
            if align == "center":
                self.text(x + w / 2, cy - step * 0.28, t, size, color, weight, "middle")
            else:
                self.text(x + 28, cy - step * 0.28, t, size, color, weight, "start")

    def group(self, x, y, w, h, label=None, right=False):
        self.o.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="16" fill="{MUTED}" stroke="{LINE}" stroke-width="2"/>')
        if label:
            if right:
                self.text(x + w - 28, y + 36, label, 20, INK, "bold", "end")
            else:
                self.text(x + 28, y + 42, label, 22, INK, "bold")

    def dgroup(self, x, y, w, h, label=None):
        self.o.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="16" fill="#ffffff" stroke="{LINE}" stroke-width="2" stroke-dasharray="7 6"/>')
        if label:
            self.text(x + 28, y + 42, label, 22, INK, "bold")

    def arrow(self, pts, dash=None, head=True, color=LINE, width=2.2, label=None, lpos=None, lanchor="start", lcolor=SUB, lweight="normal"):
        d = "M" + " L".join(f"{x},{y}" for x, y in pts)
        da = {"short": ' stroke-dasharray="5 5"', "long": ' stroke-dasharray="11 7"', None: ""}[dash]
        mk = f' marker-end="url(#{"ha" if color == ACC else "h"})"' if head else ""
        self.o.append(f'<path d="{d}" fill="none" stroke="{color}" stroke-width="{width}"{da}{mk}/>')
        if label and lpos:
            self.text(lpos[0], lpos[1], label, 20, lcolor, lweight, lanchor)

    def foot(self, y, lines, dark_first=False):
        for i, l in enumerate(lines):
            self.text(42, y + i * 34, l, 20, INK if (dark_first and i == 0) else FOOT)

    def save(self):
        svg = (f'<svg xmlns="http://www.w3.org/2000/svg" width="{self.w}" height="{self.h}" font-family="{FONT}">'
               f'<defs><marker id="h" markerUnits="userSpaceOnUse" markerWidth="13" markerHeight="13" refX="11" refY="6.5" orient="auto" viewBox="0 0 12 12"><path d="M0,0 L12,6 L0,12 z" fill="{LINE}"/></marker>'
               f'<marker id="ha" markerUnits="userSpaceOnUse" markerWidth="13" markerHeight="13" refX="11" refY="6.5" orient="auto" viewBox="0 0 12 12"><path d="M0,0 L12,6 L0,12 z" fill="{ACC}"/></marker></defs>'
               f'<rect width="100%" height="100%" fill="#ffffff"/>' + "".join(self.o) + "</svg>")
        page = TMP / f"{self.name}.html"
        page.write_text(f'<html><body style="margin:0;background:#fff">{svg}</body></html>', encoding="utf-8")
        png = OUT / f"{self.name}.png"
        subprocess.run(["google-chrome", "--headless=new", "--no-sandbox", "--disable-gpu", "--hide-scrollbars",
                        "--force-device-scale-factor=1", f"--window-size={self.w},{self.h}", f"--screenshot={png}", f"file://{page}"],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=120)
        print("wrote", png.name)


def seq(f, lanes, y0, y1, boxed=True, accent=None):
    for name, x in lanes:
        if boxed:
            f.box(x - 88, 84, 176, 64, name, kind="accent" if name == accent else "plain", tsize=20)
        else:
            f.text(x, 116, name, 21, ACC if name == accent else INK, "bold", "middle")
        f.o.append(f'<line x1="{x}" y1="{y0}" x2="{x}" y2="{y1}" stroke="#dddbd0" stroke-width="2" stroke-dasharray="6 6"/>')


def msg(f, lanes, a, b, y, label, reply=False, accent=False, side=None):
    xa, xb = dict(lanes)[a], dict(lanes)[b]
    f.arrow([(xa, y), (xb + (-2 if xb > xa else 2), y)], dash="long" if reply else None, color=ACC if accent else LINE, width=3 if accent else 2.2)
    if side == "to":
        f.text(xb - 18 if xb > xa else xb + 18, y - 10, label, 20, INK if accent else SUB, "bold" if accent else "normal", "end" if xb > xa else "start")
    elif side == "from":
        f.text(xa + 18 if xb > xa else xa - 18, y - 10, label, 20, INK if accent else SUB, "bold" if accent else "normal", "start" if xb > xa else "end")
    else:
        f.text((xa + xb) / 2, y - 10, label, 20, INK if accent else SUB, "bold" if accent else "normal", "middle")


# ---------------------------------------------------------------- 01 architecture
f = Fig("01-architecture", 790, "The metadata layer is the commit point; storage holds content; the rest is rebuilt")
xs = [42, 364, 686, 1008]
top = [("Entry namespace", "rendered on read", "plain"), ("MCP tools", "query, read, commit", "plain"),
       ("HTTP API", "sessions, commits", "plain"), ("S3 gateway (later)", "ListObjects, GetObject", "dashed")]
for x, (t, s, k) in zip(xs, top):
    f.box(x, 98, 292, 100, t, [s], k)
    f.arrow([(x + 146, 198), (x + 146, 240)], head=False)
f.arrow([(188, 240), (1154, 240)], head=False)
f.arrow([(334, 240), (334, 280)])
f.box(42, 284, 584, 156, "Metadata layer (authoritative)", ["entries, block maps, relations, identity, aliases", "sources, revisions, representations, anchors", "embeddings, heads, commits, change feed"], "accent", align="left")
f.box(668, 284, 294, 128, "Re-anchoring", ["compares stored text", "saves anchor statuses"])
f.arrow([(668, 348), (630, 348)])
f.arrow([(962, 348), (1000, 348)])
f.box(1004, 284, 296, 156, "Object storage", ["bodies, raw bytes", "representations", "immutable, by hash"])
f.arrow([(530, 440), (530, 476), (1152, 476), (1152, 444)], label="fields point to blobs by hash", lpos=(841, 466), lanchor="middle")
f.arrow([(178, 440), (178, 518), (1154, 518)], head=False, label="change feed", lpos=(195, 494))
for x in xs:
    f.arrow([(x + 146, 518), (x + 146, 562)])
bot = [("Text index", "BM25 on entries and blocks", "plain"), ("Vector index", "inserted embeddings", "plain"),
       ("Graph engine (later)", "multi-hop queries", "dashed"), ("Query cache (later)", "query, snapshot, access", "dashed")]
for x, (t, s, k) in zip(xs, bot):
    f.box(x, 566, 292, 100, t, [s], k)
f.foot(714, ["The metadata layer commits changes. Indexes rebuild from a snapshot and the feed. Dashed boxes come later.",
             "Text, layout and embeddings are inserted by the upper layer; TuskDB opens no raw file."])
f.save()

# ---------------------------------------------------------------- 01 sfs mapping
f = Fig("01-sfs-mapping", 960, "One entry namespace for browsing and querying")
f.text(307, 104, "Navigation ideas", 20, SUB, "bold", "middle")
f.text(1035, 104, "TuskDB", 20, SUB, "bold", "middle")
rows = [("SFS field directories", "list every observed value", "Inspect available conditions", ".fields/develops/"),
        ("LISFS conjunction", "combine conditions on the same entry", "Require both topics", "topic=batteries/topic=transport/"),
        ("LISFS refinements", "suggest properties that narrow a set", "Keep one of two partners", "develops=lfp-battery/"),
        ("LISFS directory listings", "group files and show uncovered members", "The application chooses grouping fields", "energy/batteries/ and unclassified files"),
        ("Relation traversal", "change the subject of the query", "List technology pages", "develops/")]
y = 128
for a, b, c, d in rows:
    f.box(42, y, 530, 100, a, [b])
    f.box(770, y, 530, 100, c, [d])
    f.arrow([(572, y + 50), (766, y + 50)])
    y += 128
f.box(42, y, 530, 100, "Any path or structured request", ["one ordered sequence of filters and hops"])
f.box(770, y, 530, 100, "One snapshot per request", ["open by ID and save against the version read"], "accent")
f.arrow([(572, y + 50), (766, y + 50)])
f.foot(y + 152, ["A filter keeps matching entries. A hop follows a relation and returns distinct neighbors."])
f.save()

# ---------------------------------------------------------------- 02 system context
f = Fig("02-system-context", 1030, "Each layer calls only the layer below; only core services reach the stores")
x5 = [70, 315, 560, 805, 1050]
f.dgroup(42, 86, 1258, 154, "Upper layer: outside TuskDB")
for x, t in zip(x5, ["Ingest agents", "Gardener agents", "Extractors, embedders", "Q&A apps", "Connectors"]):
    f.box(x, 156, 222, 62, None, [t], lsize=20)
f.arrow([(672, 240), (672, 280)])
f.group(42, 284, 1258, 154, "Adapters: translate and pass on the credential, no rules")
for x, (t, k) in zip(x5, [("File tree, FUSE", "muted"), ("MCP server", "muted"), ("HTTP / SDK", "muted"), ("S3 gateway (later)", "dashed"), ("SQL (later)", "dashed")]):
    f.box(x, 354, 222, 62, None, [t], k, lsize=21)
f.arrow([(672, 438), (672, 478)])
f.group(42, 482, 1258, 232, "Core: data plane and control plane")
x4 = [70, 374, 678, 982]
f.box(70, 552, 276, 62, "Commit engine", kind="accent", tsize=21)
for x, t in zip(x4[1:], ["Query service", "Feed publisher", "Re-anchoring worker"]):
    f.box(x, 552, 276, 62, None, [t], "muted", lsize=21)
for x, t in zip(x4[:3], ["Projection builders", "Policy library", "Control plane"]):
    f.box(x, 630, 276, 62, None, [t], "muted", lsize=21)
f.arrow([(672, 714), (672, 754)])
f.group(42, 758, 1258, 154, "Stores: reached only by core services")
for x, t in zip([70, 474, 878], ["Metadata DB", "Object storage", "Projections"]):
    f.box(x, 828, 374, 62, None, [t], "muted", lsize=21)
f.foot(958, ["Accent: the only writer of knowledge, source, history and control data. The metadata DB is SQLite by default.",
             "Extractors, embedders and connectors are clients like any other; TuskDB opens no raw file."])
f.save()

# ---------------------------------------------------------------- 02 request order
f = Fig("02-request-order", 1080, "Every request crosses the same boundaries in the same order")
f.box(42, 96, 1258, 84, "Adapter: HTTP, MCP, mount", ["translates the protocol and passes on the credential, unjudged"])
f.group(42, 236, 1258, 292, "Guard: the one entrance to a core service", right=True)
f.arrow([(231, 182), (231, 280)])
f.box(70, 284, 322, 88, "1. Authenticate", ["who is calling?"])
f.box(420, 284, 322, 88, "2. Admit", ["is there room?"])
f.arrow([(394, 328), (416, 328)])
f.text(770, 335, "needs only the credential", 20, SUB)
f.arrow([(581, 374), (581, 392), (231, 392), (231, 412)])
f.box(70, 416, 322, 88, "3. Permission", ["does the credential list it?"], "accent")
f.box(420, 416, 322, 88, "4. Limits", ["is it too large?"])
f.box(770, 416, 322, 88, "5. Form", ["is it valid?"])
f.arrow([(394, 460), (416, 460)])
f.arrow([(744, 460), (766, 460)])
f.box(42, 600, 1258, 84, "6. Operation: commit, query, capture, feed", ["decides which rows and blobs change; accepts only a permit"])
f.arrow([(931, 506), (931, 596)], label="permit", lpos=(947, 572))
f.box(42, 750, 800, 88, "7. Metadata store", ["permission by row: inside the query, or under the commit lock"], "accent")
f.arrow([(442, 686), (442, 746)])
f.box(42, 904, 800, 84, "8. Database engine", ["SQL and transactions"], "muted")
f.arrow([(442, 840), (442, 900)])
f.box(912, 904, 388, 84, "8. Blob storage", ["bytes under a key"], "muted")
f.arrow([(1106, 686), (1106, 900)])
f.foot(1038, ["Accent: where permission is decided, by one set of rules. A refusal at any step ends the request."])
f.save()

# ---------------------------------------------------------------- 02 data plane
f = Fig("02-data-plane", 900, "Synchronous calls only go down; re-anchoring writes back through the commit engine")
f.box(42, 86, 1258, 68, "Adapters: file tree and FUSE, MCP, HTTP; later S3 gateway and SQL", tsize=21)
f.arrow([(236, 154), (236, 222)], label="writes", lpos=(252, 198))
f.arrow([(1106, 154), (1106, 222)], label="reads", lpos=(1122, 198))
f.box(42, 226, 390, 98, "Commit engine", ["capture, sessions, commit"], "accent")
f.box(502, 226, 340, 98, "Policy", ["in-process library"])
f.box(912, 226, 388, 98, "Query service", ["entry queries, search, quotes"])
f.arrow([(434, 275), (500, 275)], dash="short", head=False)
f.arrow([(844, 275), (910, 275)], dash="short", head=False)
f.box(42, 438, 336, 98, "Metadata DB", ["rows and change feed"])
f.box(504, 438, 336, 98, "Object storage", ["immutable blobs"])
f.box(966, 438, 334, 98, "Snapshot reads, projections", ["read side"], tsize=21)
f.arrow([(210, 326), (210, 434)])
f.arrow([(432, 300), (566, 434)])
f.arrow([(912, 312), (778, 434)])
f.arrow([(1133, 326), (1133, 434)])
f.box(42, 650, 336, 98, "Feed publisher", ["ordered, with cursors"])
f.box(504, 650, 336, 98, "Re-anchoring worker", ["compares stored text"])
f.box(966, 650, 334, 98, "Projection builders", ["text and vector indexes"])
f.arrow([(210, 538), (210, 646)], dash="long", label="change feed", lpos=(226, 600))
f.arrow([(380, 699), (500, 699)], dash="long")
f.arrow([(530, 650), (530, 594), (410, 594), (410, 328)], label="anchor statuses", lpos=(398, 392), lanchor="end")
f.arrow([(1133, 650), (1133, 540)])
f.arrow([(210, 750), (210, 798), (1133, 798), (1133, 752)], dash="long")
f.foot(858, ["Solid: synchronous call. Short dashes: in-process library. Long dashes: asynchronous, driven by the feed."])
f.save()

# ---------------------------------------------------------------- 02 change feed
f = Fig("02-change-feed", 560, "Every commit writes the outbox; every consumer reads it through subscribe")
f.group(42, 92, 600, 246, "One commit transaction (c41)")
f.box(70, 162, 544, 64, None, ["Knowledge rows"], "muted", lsize=21)
f.box(70, 248, 544, 64, "Outbox row: c41", kind="accent", tsize=21)
f.box(800, 231, 500, 98, "Feed publisher", ["serves subscribe(from_seq)"])
f.arrow([(616, 280), (796, 280)])
f.arrow([(1050, 329), (1050, 366), (238, 366)], head=False)
for x in (238, 671, 1050):
    f.arrow([(x, 366), (x, 396)])
for x, t in zip((42, 475, 908), ("Re-anchoring worker", "Projection builders", "Upper-layer consumers")):
    f.box(x, 400, 392, 64, None, [t], lsize=21)
f.foot(512, ["A cursor records the sequence and commit ID for one tenant, principal and consumer name. Accent: what makes delivery reliable."])
f.save()

# ---------------------------------------------------------------- 02 write and cite
f = Fig("02-write-and-cite", 800, "A citation is proposed by a read, then re-checked before the commit’s transaction")
L = [("Agent", 127), ("Query service", 346), ("Commit engine", 565), ("Metadata DB", 785), ("Storage", 1004), ("Feed", 1223)]
seq(f, L, 150, 722, accent="Commit engine")
msg(f, L, "Agent", "Query service", 205, "lookup_quote(r1)")
msg(f, L, "Query service", "Storage", 247, "read the text of r1")
msg(f, L, "Query service", "Agent", 297, "proposal: page 4", reply=True)
msg(f, L, "Agent", "Commit engine", 353, "put_blob(body)")
msg(f, L, "Commit engine", "Storage", 392, "put blob if absent")
msg(f, L, "Agent", "Commit engine", 449, "commit: put(body, blocks) + cite")
msg(f, L, "Commit engine", "Storage", 495, "check block ranges and quote")
f.text(580, 541, "policy checked in process", 20, SUB)
msg(f, L, "Commit engine", "Metadata DB", 595, "one transaction", accent=True)
msg(f, L, "Commit engine", "Agent", 643, "c43", reply=True)
msg(f, L, "Metadata DB", "Feed", 700, "change feed delivers c43")
f.foot(764, ["Solid: calls. Dashed: replies. Accent: one transaction writes the rows, anchor A1, head c43 and its outbox row."])
f.save()

# ---------------------------------------------------------------- 03 blob pipeline
f = Fig("03-blob-pipeline", 620, "A backend implements only its own operations; shared stages wrap every backend the same way")
xs5 = [42, 300, 558, 816, 1074]
st = [("Tenant scope", "prefix every key", "plain"), ("Hash, dedupe", "skip if present", "plain"), ("Encrypt", "only if keys are on", "dashed"),
      ("Chunk", "only if size limit", "dashed"), ("Retry, metrics", "timeouts, traces", "plain")]
for x, (t, s, k) in zip(xs5, st):
    f.box(x, 128, 226, 98, t, [s], k)
for x in xs5[:-1]:
    f.arrow([(x + 228, 177), (x + 254, 177)])
f.text(42, 298, "one backend per deployment, chosen in the composition root", 20, SUB)
f.arrow([(1187, 226), (1187, 312), (236, 312)], head=False)
for x in (236, 672, 1106):
    f.arrow([(x, 312), (x, 378)])
f.box(42, 382, 390, 98, "Local file system (default)", ["temp file, fsync, rename"], "accent")
f.box(478, 382, 390, 98, "S3-compatible", ["object_store: S3, GCS, Azure"])
f.box(912, 382, 388, 98, "Database backend", ["blob rows, size limit declared"])
f.foot(538, ["Dashed stages are added only when needed: Encrypt where per-blob keys are on, Chunk when the backend declares a size limit.",
             "Accent: the default backend of the single binary. A get runs the same stages in reverse."])
f.save()

# ---------------------------------------------------------------- 03 commit pipeline
f = Fig("03-commit-pipeline", 690, "Checks that need no lock run first; the transaction holds only what must be atomic")
for x, t in zip((42, 353, 664, 975), ("Decode and check key", "Authorize updates", "Validate schemas", "Check blocks and citations")):
    f.box(x, 106, 284 if x < 975 else 325, 84, None, [t], lsize=21)
for x in (42, 353, 664):
    f.arrow([(x + 286, 148), (x + 308, 148)])
f.group(42, 266, 1258, 168, "One database transaction", right=True)
f.arrow([(1117, 190), (1117, 240), (180, 240), (180, 314)])
xs = (70, 318, 566, 814, 1062)
for x, t in zip(xs, ("Lock, recheck key", "Check conflicts", "Stage updates", "Write and log", "Advance the head")):
    f.box(x, 318, 220, 84, None, [t], "muted", lsize=21)
for x in xs[:-1]:
    f.arrow([(x + 222, 360), (x + 244, 360)])
f.arrow([(676, 402), (676, 492)])
f.arrow([(1172, 402), (1172, 492)])
f.box(452, 496, 448, 84, "Update handlers", ["put, merge, cite, put-representation…"], "accent")
f.box(1026, 496, 274, 84, None, ["Commit and reply"], lsize=21)
f.foot(646, ["Recheck access and preconditions under the lock. A matching retry returns the recorded result without advancing the head."])
f.save()

# ---------------------------------------------------------------- 03 layering
f = Fig("03-layering", 720, "Dependencies point inward: the domain knows nothing about storage or protocols")
f.box(42, 128, 284, 98, "API", ["decode, encode, codecs"])
f.box(368, 128, 318, 98, "Application", ["use cases, pipelines, runners"])
f.box(728, 128, 284, 98, "Domain", ["rules, update handlers"], "accent")
f.box(1054, 128, 246, 98, "Common library", ["pure, deterministic"], "accent")
f.arrow([(328, 177), (364, 177)])
f.arrow([(688, 177), (724, 177)])
f.arrow([(1014, 177), (1050, 177)])
f.arrow([(527, 226), (527, 350)], label="calls through", lpos=(543, 296))
f.box(368, 354, 318, 98, "Provider traits", ["stores, blobs, feed sink"])
f.box(728, 354, 330, 98, "Providers", ["SQLite, DuckDB, PostgreSQL, S3"])
f.arrow([(728, 403), (690, 403)], label="implements", lpos=(708, 476), lanchor="middle")
f.box(42, 532, 1258, 76, None, ["Composition root: chooses providers and backends and wires every layer; nothing depends on it"], "muted", lsize=21)
f.foot(664, ["Arrows show code dependencies. Accent: pure code with no I/O, testable in isolation."])
f.save()

# ---------------------------------------------------------------- 03 module map
f = Fig("03-module-map", 1650, "Every module sits in one component and one layer; components meet only through contracts")
f.box(42, 86, 1258, 62, None, ["Upper layer: agents, extractors, embedders, apps, connectors. Outside TuskDB; never imported."], "dashed", lsize=21, tcolor=SUB)
f.box(42, 178, 1258, 62, None, ["Adapters: file tree and FUSE, MCP, HTTP; later S3 gateway and SQL. Codec plus core API client."], "muted", lsize=21)
f.text(42, 282, "The API calls the application. The application uses domain rules and provider traits.", 20, SUB)
cols = [255, 517, 779, 1041]
for x, t in zip(cols, ("API", "Application", "Domain", "Provider traits")):
    f.text(x + 123, 326, t, 20, INK, "bold", "middle")
mm = [("Commit engine", 170, [["api"], ["sessions", "pipeline", "capture", "anchors, admin", "maintenance"], ["updates (handlers)", "identity", "citations"], ["MetadataStore", "BlobStore", "CatalogReader", "KeyManager (optional)"]]),
      ("Query service", 224, [["api"], ["resolve", "snapshot", "read", "entries, search", "graph, quotes", "history", "system (sys schema)"], None, ["SnapshotStore", "BlobStore", "ProjectionReader"]]),
      ("Feed publisher", 118, [["api (subscribe, ack,", "cursor)"], ["cursors"], [], ["OutboxReader", "CursorStore"]]),
      ("Re-anchoring\nworker", 114, [[], ["runner"], ["match"], ["core API client"]]),
      ("Projection\nbuilders", 90, [[], ["runner"], [], ["Projection (backend)"]]),
      ("Control plane", 90, [["api"], ["distribution"], ["schemas", "settings"], ["CatalogStore"]])]
y = 347
ys = {}
for name, h, cells in mm:
    ys[name] = (y, h)
    for i, part in enumerate(name.split("\n")):
        f.text(42, y + 34 + i * 27, part, 21, INK, "bold")
    for x, c in zip(cols, cells):
        w = 247 if x < 1041 else 261
        if c is None:
            f.box(x, y, w, h, None, ["common library only"], "ghost", tcolor=SUB)
        elif not c:
            f.box(x, y, w, h, kind="ghost")
        else:
            f.o.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="12" fill="#fff" stroke="{LINE}" stroke-width="2"/>')
            for j, t in enumerate(c):
                f.text(x + 18, y + 34 + j * 27, t, 20, INK)
    y += h + 14
yb = y - 14
f.arrow([(640, yb), (640, yb + 28)])
f.arrow([(902, yb), (902, yb + 28)])
y = yb + 32
f.box(42, y, 1258, 92, "Common library: pure, no I/O. Security: policy, authentication, keys", ["common: model, preconditions, anchoring, blocks, query, schema, addressing"], "accent", align="left")
f.box(42, y + 106, 1258, 70, None, ["Contracts include the public API, private RPCs, feed events and SQL schemas."], "muted", lsize=21)
f.box(42, y + 190, 1258, 92, "Providers and backends: implement provider traits", ["SQLite, DuckDB or PostgreSQL drivers, local files or S3, projection engines, keys, identity"], align="left")
cy, ch = ys["Commit engine"]
f.arrow([(1300, y + 236), (1322, y + 236), (1322, cy + 70), (1306, cy + 70)])
ry, rh = ys["Re-anchoring\nworker"]
f.arrow([(253, ry + 57), (240, ry + 57), (240, cy + 70), (251, cy + 70)], dash="long")
f.foot(y + 326, ["Solid arrows: allowed code dependencies (right-hand arrow: providers implement the provider-traits column).",
                 "Dashed arrow: a network call through a contract, not a code dependency (the re-anchoring worker commits statuses",
                 "through the commit engine)."])
f.h = y + 420
f.save()

# ---------------------------------------------------------------- 04 conceptual model
f = Fig("04-conceptual-model", 850, "Identity, versions and citations are separate entities")
f.group(42, 98, 412, 632, "Knowledge (versioned)")
ky = [170, 262, 354, 446, 538, 630]
for yy, t in zip(ky, ("Entry", "Entry version with block map", "Alias", "Redirect", "Relation version", "Embedding")):
    f.box(70, yy, 356, 64, t if t == "Entry" else None, [] if t == "Entry" else [t], "accent" if t == "Entry" else "muted", tsize=21, lsize=21)
f.arrow([(70, 202), (56, 202), (56, 570), (70, 570)], head=False)
for yy in (294, 386, 478):
    f.arrow([(56, yy), (70, yy)], head=False)
f.group(480, 98, 412, 632, "Sources and citations")
for yy, t in zip(ky, ("Source", "Source revision", "Representation", "Anchor", "Anchor status", "Derivation edge")):
    f.box(508, yy, 356, 64, t if t == "Anchor" else None, [] if t == "Anchor" else [t], "accent" if t == "Anchor" else "muted", tsize=21, lsize=21)
f.arrow([(686, 262), (686, 238)])
f.arrow([(686, 354), (686, 330)])
f.arrow([(686, 538), (686, 514)])
f.arrow([(508, 202), (430, 202)], label="is an", lpos=(468, 186), lanchor="middle")
f.arrow([(864, 478), (878, 478), (878, 294), (868, 294)])
f.arrow([(878, 386), (868, 386)])
f.arrow([(508, 656), (494, 656), (494, 478), (504, 478)])
f.arrow([(508, 676), (468, 676), (468, 222), (430, 222)])
f.group(920, 98, 380, 546, "History")
for yy, t in zip(ky[:5], ("Head", "Commit", "Session", "Outbox event", "Unchanged write result")):
    f.box(948, yy, 324, 64, t if t == "Commit" else None, [] if t == "Commit" else [t], "accent" if t == "Commit" else "muted", tsize=21, lsize=21)
f.arrow([(1110, 234), (1110, 258)])
f.arrow([(1272, 386), (1286, 386), (1286, 202), (1276, 202)])
f.arrow([(948, 478), (934, 478), (934, 294), (944, 294)])
f.foot(772, ["Each committed change has a sequence number. Unchanged writes can record a retry result without a commit.",
             "Arrows point from the referencing entity to the one it references. An embedding targets a block, an entry or a span of a representation."], dark_first=True)
f.save()

# ---------------------------------------------------------------- 04 state dynamics
f = Fig("04-state-dynamics", 900, "Stateful entities move forward; reverts are new commits, not rollbacks")


def pill(x, y, t, final=False, w=196):
    f.box(x, y, w, 58, None, [t], "muted" if final else "plain", lsize=21, rx=29)


f.text(42, 164, "Session", 21, INK, "bold")
pill(248, 128, "open"); pill(513, 128, "closed", True); pill(778, 128, "expired", True)
f.arrow([(446, 157), (509, 157)]); f.text(478, 112, "close", 20, SUB, anchor="middle")
f.arrow([(345, 188), (345, 208), (875, 208), (875, 190)])
f.text(610, 234, "no call before expiry; commits allowed while open", 20, SUB, anchor="middle")
f.text(42, 316, "Blob", 21, INK, "bold")
bx = [248, 460, 672, 884, 1096]
for x, t in zip(bx, ("pending", "referenced", "retired", "deleting", "removed")):
    pill(x, 280, t, t == "removed", 176)
for x, t in zip(bx[:-1], ("commit", "retire", "next pass", "deleted")):
    f.arrow([(x + 178, 309), (x + 208, 309)])
    f.text(x + 194, 264, t, 20, SUB, anchor="middle")
f.arrow([(336, 340), (336, 362), (972, 362), (972, 342)])
f.text(654, 388, "every holder expired", 20, SUB, anchor="middle")
f.text(42, 466, "Anchor status", 21, INK, "bold")
pill(248, 430, "exact"); pill(513, 430, "fuzzy"); pill(778, 430, "orphaned")
f.text(1004, 456, "one status per later revision;", 20, SUB)
f.text(1004, 484, "fuzzy saves its candidates", 20, SUB)
f.text(42, 606, "Derivation edge", 21, INK, "bold")
pill(248, 570, "current"); pill(513, 570, "stale"); pill(778, 570, "dropped")
f.arrow([(446, 599), (509, 599)]); f.text(478, 562, "text changed", 20, SUB, anchor="middle")
f.arrow([(610, 570), (610, 532), (345, 532), (345, 566)]); f.text(478, 524, "confirm or restore text", 18, SUB, anchor="middle")
f.arrow([(345, 630), (345, 650), (875, 650), (875, 632)])
f.arrow([(610, 630), (610, 650)], head=False)
f.text(610, 676, "ID removed from the map", 20, SUB, anchor="middle")
f.text(1004, 583, "Restored ID: current if the", 20, SUB)
f.text(1004, 611, "cited hash matches, stale", 20, SUB)
f.text(1004, 639, "otherwise", 20, SUB)
f.text(42, 766, "Entry", 21, INK, "bold")
pill(248, 730, "live"); pill(513, 730, "deleted"); pill(778, 730, "redirected")
f.arrow([(446, 759), (509, 759)]); f.text(478, 714, "delete", 20, SUB, anchor="middle")
f.arrow([(345, 790), (345, 810), (875, 810), (875, 792)])
f.text(610, 836, "merge into another entry", 20, SUB, anchor="middle")
f.foot(872, ["Shaded: final states. A deleted or redirected entry returns to live only through a revert, which is itself a new commit."])
f.save()

# ---------------------------------------------------------------- 06 commit engine crates
f = Fig("06-commit-engine-crates", 900, "The commit engine crates depend downward; only its root sees the providers")
f.box(353, 92, 390, 86, "commit-root (bin)", ["wires one provider per trait"], "accent")
f.box(42, 248, 318, 70, "commit-api"); f.box(418, 248, 318, 70, "runtime-service")
f.box(42, 389, 318, 70, "commit-app"); f.box(418, 389, 318, 70, "contracts-rs")
f.box(42, 531, 318, 70, "commit-domain")
f.box(418, 531, 388, 126, "Trait crates", ["commit-traits", "blob-trait, keys-trait"])
f.box(920, 531, 380, 156, "Providers and backends", ["metadata-sql: SQLite, DuckDB", "or PostgreSQL driver", "blob-localfs or blob-s3, keys (optional)"])
f.box(42, 729, 318, 70, "common-*")
f.arrow([(424, 178), (424, 212), (201, 212), (201, 244)])
f.arrow([(576, 178), (576, 244)])
f.arrow([(745, 134), (1110, 134), (1110, 527)], label="chosen by Cargo feature", lpos=(806, 118))
f.arrow([(362, 283), (414, 283)])
f.arrow([(201, 318), (201, 385)])
f.arrow([(300, 318), (300, 353), (576, 353), (576, 385)])
f.arrow([(201, 459), (201, 527)])
f.arrow([(318, 459), (318, 494), (530, 494), (530, 527)])
f.arrow([(201, 601), (201, 725)])
f.arrow([(495, 657), (495, 692), (300, 692), (300, 725)])
f.arrow([(920, 594), (810, 594)], label="implement", lpos=(864, 576), lanchor="middle")
f.foot(852, ["Every other unit has the same shape; the table below lists each crate’s direct dependencies."])
f.save()

# ---------------------------------------------------------------- 06 deployment units
f = Fig("06-deployment-units", 820, "The commit engine calls no other unit; every arrow that touches it points in")
f.box(42, 92, 1258, 98, "Adapters and client-rs", ["MCP server, HTTP API and the file tree; FUSE and agent SDKs call through client-rs; later S3 and SQL"])
f.box(42, 311, 262, 98, "Control plane", ["schemas, grants"])
f.box(374, 311, 264, 98, "Commit engine", ["writes every commit"], "accent")
f.box(707, 311, 262, 98, "Query service", ["every read"])
f.box(1040, 311, 260, 98, "Feed publisher", ["the change feed"])
f.arrow([(173, 190), (173, 307)], label="admin", lpos=(188, 258))
f.arrow([(506, 190), (506, 307)], label="writes, capture", lpos=(521, 258))
f.arrow([(838, 190), (838, 307)], label="reads", lpos=(853, 258))
f.arrow([(1171, 190), (1171, 307)], label="subscribe", lpos=(1186, 258))
f.arrow([(306, 360), (370, 360)], label="catalog commits", lpos=(339, 440), lanchor="middle")
f.box(346, 566, 320, 98, "Re-anchoring worker", ["compares stored text"])
f.box(983, 566, 317, 98, "Projection builders", ["one per projection"])
f.arrow([(506, 566), (506, 413)], label="anchor statuses", lpos=(494, 500), lanchor="end")
f.arrow([(620, 566), (620, 494), (790, 494), (790, 413)], label="anchors, text", lpos=(705, 484), lanchor="middle")
f.arrow([(1040, 566), (1040, 530), (880, 530), (880, 413)], label="embeddings", lpos=(960, 554), lanchor="middle")
f.arrow([(1200, 566), (1200, 413)], label="subscribe", lpos=(1214, 500))
f.arrow([(600, 664), (600, 704), (1320, 704), (1320, 360), (1304, 360)], label="subscribe", lpos=(960, 728), lanchor="middle")
f.foot(766, ["No arrow leaves the commit engine toward another unit, so a slow reader or worker never stalls a commit.",
             "Extractors and embedders in the upper layer are clients: they come in through the adapters at the top."])
f.save()

# ---------------------------------------------------------------- 06 W1 sequence
f = Fig("06-w1-sequence", 800, "W1: a capture and an inserted representation make two commits, c41 and c42")
L = [("Connector", 110), ("Commit engine", 300), ("Metadata DB", 490), ("Object storage", 680), ("Feed publisher", 870), ("Query service", 1050), ("Extractor", 1235)]
seq(f, L, 136, 760, boxed=False, accent="Commit engine")
msg(f, L, "Connector", "Commit engine", 194, "1 capture")
msg(f, L, "Commit engine", "Object storage", 256, "2 put a1b2", side="from")
msg(f, L, "Commit engine", "Metadata DB", 318, "3 commit c41")
msg(f, L, "Feed publisher", "Extractor", 386, "4 source.revised (c41)", reply=True)
msg(f, L, "Extractor", "Query service", 448, "4 read r1", side="from")
f.text(1228, 502, "extracts the text outside TuskDB", 19, SUB, anchor="end")
msg(f, L, "Extractor", "Commit engine", 556, "5 put_blob b9c0", side="from")
msg(f, L, "Extractor", "Commit engine", 618, "6 put-representation", side="from")
msg(f, L, "Commit engine", "Metadata DB", 680, "6 commit c42")
msg(f, L, "Feed publisher", "Extractor", 742, "7 representation.ready (c42)", reply=True)
f.save()

# ---------------------------------------------------------------- 07 system workflows
f = Fig("07-system-workflows", 940, "Eight workflows drive every component; the checkers judge the stores")
f.box(42, 92, 1258, 76, None, ["Test driver as the upper layer: extractor, embedder, ingest agent, gardener, reviewer, restricted principal"], "dashed", lsize=21)
f.arrow([(236, 168), (236, 236)])
f.arrow([(1106, 168), (1106, 236)])
f.box(42, 240, 390, 112, "Commit engine", ["every write: W1 to W5, W8"], "accent")
f.box(502, 240, 340, 112, "Policy library", ["W6 step 4, security cases"])
f.box(912, 240, 388, 112, "Query service", ["every read: W2, W4, W6"])
f.arrow([(434, 283), (500, 283)], dash="short", head=False)
f.arrow([(844, 283), (910, 283)], dash="short", head=False)
f.box(42, 453, 336, 112, "Metadata DB", ["history, head, outbox"])
f.box(504, 453, 336, 112, "Object storage", ["blobs: W1, W8"])
f.box(966, 453, 334, 112, "Snapshot reads, projections", ["read side: W6"], tsize=21)
f.arrow([(210, 354), (210, 449)])
f.arrow([(434, 325), (468, 325), (468, 402), (584, 402), (584, 449)])
f.arrow([(990, 354), (990, 416), (760, 416), (760, 449)])
f.arrow([(1133, 354), (1133, 449)])
f.box(42, 665, 336, 112, "Feed publisher", ["subscribe, resync: W7"])
f.box(504, 665, 336, 112, "Re-anchoring worker", ["statuses: W4"])
f.box(966, 665, 334, 112, "Projection builders", ["apply, rebuild: W2, W6"])
f.arrow([(210, 567), (210, 661)], dash="long")
f.arrow([(380, 721), (500, 721)], dash="long")
f.arrow([(530, 665), (530, 615), (414, 615), (414, 356)])
f.arrow([(210, 779), (210, 817), (1133, 817), (1133, 781)], dash="long")
f.foot(866, ["Solid: synchronous call. Short dashes: in-process library. Long dashes: driven by the change feed.",
             "Accent: the only writer. The re-anchoring worker commits statuses through it; checkers read the stores in the middle row."])
f.save()

# ---------------------------------------------------------------- 08 gantt
D = datetime.date
pk = [("1.1 Repository, CI, roots", D(2027, 1, 4), D(2027, 1, 29), 0, 1), ("1.2 Contracts", D(2027, 1, 4), D(2027, 2, 12), 1, 1),
      ("1.3 Traits, metadata store", D(2027, 1, 18), D(2027, 2, 26), 0, 1), ("1.4 Protocol models (TLA+)", D(2027, 1, 11), D(2027, 3, 19), 0, 1),
      ("2.1 Common library, part 1", D(2027, 1, 18), D(2027, 3, 12), 0, 2), ("2.2 Common library, part 2", D(2027, 2, 15), D(2027, 4, 23), 0, 2),
      ("3.1 Commit pipeline", D(2027, 2, 15), D(2027, 4, 9), 1, 3), ("3.2 Single binary on SQLite", D(2027, 4, 12), D(2027, 6, 4), 1, 3),
      ("3.3 Capture, representations", D(2027, 5, 17), D(2027, 7, 9), 1, 3), ("3.4 Identity", D(2027, 6, 7), D(2027, 7, 30), 0, 3),
      ("3.5 Erasure and maintenance", D(2027, 7, 12), D(2027, 9, 10), 1, 3), ("3.6 PostgreSQL, distributed", D(2027, 7, 12), D(2027, 9, 17), 0, 3),
      ("4.1 Simulation and checkers", D(2027, 3, 1), D(2027, 5, 7), 0, 4), ("4.2 Staging and scenarios", D(2027, 5, 3), D(2027, 9, 10), 0, 4),
      ("4.3 Faults and consistency", D(2027, 8, 2), D(2027, 10, 29), 0, 4), ("4.4 Performance, upgrades", D(2027, 9, 13), D(2027, 11, 12), 1, 4),
      ("5.1 Query service", D(2027, 4, 12), D(2027, 6, 18), 0, 5), ("5.2 Projections", D(2027, 6, 7), D(2027, 9, 3), 0, 5),
      ("6.1 Feed publisher", D(2027, 4, 26), D(2027, 6, 18), 0, 6), ("6.2 Extractor fixtures", D(2027, 7, 12), D(2027, 7, 23), 0, 6),
      ("6.3 Re-anchoring", D(2027, 7, 5), D(2027, 8, 27), 0, 6), ("6.4 Kafka copy", D(2027, 8, 16), D(2027, 9, 24), 0, 6),
      ("7.1 Control plane", D(2027, 7, 5), D(2027, 9, 17), 0, 7),
      ("8.1 HTTP and MCP", D(2027, 7, 19), D(2027, 9, 3), 0, 8), ("8.2 S3 gateway, SQL endpoint", D(2027, 8, 30), D(2027, 10, 22), 0, 8), ("8.3 FUSE", D(2027, 9, 13), D(2027, 10, 29), 0, 8),
      ("9.1 Operations", D(2027, 8, 2), D(2027, 11, 12), 0, 9), ("9.2 Release and soak", D(2027, 11, 15), D(2027, 12, 17), 1, 9)]
ms = [("M0", D(2027, 2, 26)), ("M1", D(2027, 4, 9)), ("M2", D(2027, 6, 18)), ("M3", D(2027, 8, 27)), ("M4", D(2027, 9, 24)), ("M5", D(2027, 10, 29)), ("M6", D(2027, 11, 12)), ("GA", D(2027, 12, 17))]
X0, X1 = 430, 1290


def gx(d):
    return X0 + (d - D(2027, 1, 1)).days / 365 * (X1 - X0)


row0, step = 236, 31.5
H = int(row0 + step * len(pk) + 110)
f = Fig("08-gantt", H, "Full-scope plan: the critical path runs through the commit engine", "Indicative dates by work package, 2027; to be re-estimated")
for m in range(1, 13):
    x = gx(D(2027, m, 1))
    f.o.append(f'<line x1="{x}" y1="146" x2="{x}" y2="{row0 + step * len(pk) - 6}" stroke="#e4e2d8" stroke-width="1.5"/>')
    f.text(x + 8, 132, D(2027, m, 1).strftime("%b"), 20, SUB)
f.o.append(f'<line x1="{X0}" y1="146" x2="{X1}" y2="146" stroke="{LINE}" stroke-width="2"/>')
for name, d in ms:
    x = gx(d)
    col = ACC if name == "GA" else LINE
    f.o.append(f'<line x1="{x}" y1="206" x2="{x}" y2="{row0 + step * len(pk) - 6}" stroke="#d2d0c4" stroke-width="1.5" stroke-dasharray="4 5"/>')
    f.o.append(f'<path d="M{x},183 l11,12 l-11,12 l-11,-12 z" fill="{col}"/>')
    f.text(x, 172, name, 20, ACC if name == "GA" else INK, "bold", "middle")
prev = None
for i, (name, a, b, crit, ws) in enumerate(pk):
    y = row0 + i * step
    if prev is not None and ws != prev:
        f.o.append(f'<line x1="42" y1="{y - 10}" x2="{X1}" y2="{y - 10}" stroke="#e4e2d8" stroke-width="1.5"/>')
    prev = ws
    f.text(42, y + 8, name, 20, INK, "bold" if crit else "normal")
    f.o.append(f'<rect x="{gx(a)}" y="{y - 7}" width="{gx(b) - gx(a)}" height="17" rx="5" fill="{"#3f86de" if crit else "#e9e8e2"}"/>')
f.foot(int(row0 + step * len(pk) + 30), ["Accent bars and bold names: the critical path. Grey bars have slack.",
                                         "Diamonds: milestones, with dashed lines down to the work they close. Rules separate the nine workstreams."])
f.save()
