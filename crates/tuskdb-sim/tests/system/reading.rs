//! The wiki as readers use it: names, selections, pages, snapshots and history.

use serde_json::{Value, json};
use tuskdb_contracts::v1::ErrorKind;
use tuskdb_core::Metadata;

use crate::deployment::{Deployment, Refused};
use crate::scenario::{Cast, REPORT, base64, kind, once, open_session, read, text, write};

fn slugs(page: &Value) -> Vec<String> {
    let entries = page["entries"].as_array().into_iter().flatten();
    entries.map(|entry| text(&entry["slug"])).collect()
}

fn filter(namespace: &str, name: Option<&str>, value: &str) -> Value {
    json!({"filter": {"namespace": namespace, "name": name, "value": value}})
}

fn seq(at: &Value) -> u64 {
    text(&at["seq"]).parse().expect("sequence")
}

/// Follow the cursors of a listing to its end.
async fn pages<M: Metadata>(
    tusk: &Deployment<M>,
    key: &str,
    operation: &str,
    mut request: Value,
) -> Vec<Value> {
    let mut pages = Vec::new();
    loop {
        let page = tusk.call(key, operation, request.clone()).await;
        let page = page.unwrap_or_else(|refused| panic!("{operation}: {refused:?}"));
        request["cursor"] = page["next_cursor"].clone();
        let last = request["cursor"].is_null();
        pages.push(page);
        if last {
            return pages;
        }
    }
}

pub async fn the_wiki_is_read<M: Metadata>(tusk: &Deployment<M>, cast: &Cast, report: &str) {
    let partners = json!([
        {"put": {"slug": "aurora-motors", "kind": "Entity", "properties": {"country": "DE"}}},
        {"put": {"slug": "borealis-grid", "kind": "Entity", "properties": {"country": "CA"}}},
        {"add_relation": {"type": "works_with", "from": {"name": "aurora-motors"},
            "to": {"name": "northwind-energy"}}},
        {"add_relation": {"type": "works_with", "from": {"name": "northwind-energy"},
            "to": {"name": "borealis-grid"}}}
    ]);
    write(tusk, &cast.writer, partners).await.expect("partners");
    names_and_selections(tusk, cast, report).await;
    pages_do_not_mix_states(tusk, cast).await;
    a_session_reads_its_own_writes(tusk, cast).await;
    history_tells_who_and_when(tusk, cast).await;
}

async fn names_and_selections<M: Metadata>(tusk: &Deployment<M>, cast: &Cast, report: &str) {
    let ask =
        async |operation: &str, request: Value| tusk.call(&cast.reader, operation, request).await;
    let found = ask("resolve", json!({"entry": {"name": "northwind-energy"}})).await;
    let found = found.expect("company");
    assert_eq!(found["matched_as"], "slug");
    let company = &found["entry_id"];
    let by_id = ask("resolve", json!({"entry": {"entry_id": company}})).await;
    let by_id = by_id.expect("company");
    assert_eq!(
        (&by_id["entry_id"], &by_id["matched_as"]),
        (company, &Value::Null)
    );

    // Who works with Northwind in Canada, and which pages are about a partner of Aurora?
    let works_with = |slug| filter("outgoing", Some("works_with"), slug);
    let select = async |steps: Value| {
        let page = ask("query", json!({ "steps": steps })).await;
        slugs(&page.expect("selection"))
    };
    let country = filter("property", Some("country"), "CA");
    let partners = json!([works_with("northwind-energy")]);
    assert_eq!(select(partners).await, ["aurora-motors", "borealis-grid"]);
    let canadian = json!([works_with("northwind-energy"), country]);
    assert_eq!(select(canadian).await, ["borealis-grid"]);
    let follow =
        |direction: &str, name: &str| json!({"follow": {"direction": direction, "name": name}});
    let about = json!([works_with("aurora-motors"), follow("incoming", "about")]);
    assert_eq!(select(about).await, ["battery-roadmap"]);
    let citing = json!([filter("system", Some("cited_source_id"), report)]);
    assert_eq!(select(citing).await, ["battery-roadmap"]);
    let relations = read(tusk, cast, "northwind-energy", &["relations"]).await;
    assert_eq!(relations["relations"].as_array().map(Vec::len), Some(3));

    // Every edition stays readable, and the newest is the default.
    let source = json!({ "entry_id": report });
    let request = json!({"entry": source, "parts": ["revisions", "raw"]});
    let both = ask("read", request).await.expect("source");
    let numbers = both["revisions"].as_array().expect("revisions").iter();
    let numbers: Vec<_> = numbers.map(|found| text(&found["revision"])).collect();
    assert_eq!(numbers, [format!("{report}/r2"), format!("{report}/r1")]);
    assert_eq!(both["raw"], base64(REPORT[1]));

    for (operation, request) in [
        ("read", json!({"entry": source, "parts": ["everything"]})),
        ("read", json!({"entry": source, "parts": ["text"]})),
        (
            "read",
            json!({"entry": {"name": "aurora-motors"}, "parts": ["raw"],
            "revision": format!("{report}/r1")}),
        ),
        ("read", json!({})),
        (
            "query",
            json!({"steps": [filter("nonsense", Some("x"), "y")]}),
        ),
        ("query", json!({"page_size": 0})),
        ("history", json!({})),
        ("provenance", json!({})),
        (
            "lookup_quote",
            json!({"source": report, "revision": format!("{report}/r1"),
            "quote": " "}),
        ),
    ] {
        let refused = ask(operation, request.clone()).await;
        assert_eq!(
            kind(refused),
            ErrorKind::InvalidQuery,
            "{operation} {request}"
        );
    }
    for request in [
        json!({"entry": source, "parts": ["raw"], "revision": format!("{report}/r9")}),
        json!({"entry": {"name": "aurora-motors"}, "parts": ["raw"]}),
    ] {
        assert_eq!(kind(ask("read", request).await), ErrorKind::NotFound);
    }
}

/// A listing, and everything opened from it, shows the state of its first page.
async fn pages_do_not_mix_states<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) {
    let request = json!({"steps": [filter("kind", None, "Entity")], "page_size": 1});
    let first = tusk.call(&cast.reader, "query", request.clone()).await;
    let first = first.expect("first page");
    assert_eq!(slugs(&first), ["aurora-motors"]);
    let edit = json!([
        {"set_properties": {"entry": {"name": "borealis-grid"}, "patch": {"country": "FR"}}},
        {"put": {"slug": "aurora-power", "kind": "Entity"}}
    ]);
    let edited = write(tusk, &cast.writer, edit).await.expect("edit");

    let mut next = request.clone();
    next["cursor"] = first["next_cursor"].clone();
    let rest = pages(tusk, &cast.reader, "query", next.clone()).await;
    let seen: Vec<_> = rest.iter().flat_map(slugs).collect();
    assert_eq!(seen, ["borealis-grid", "northwind-energy"]);
    assert!(rest.iter().all(|page| page["at"] == first["at"]));
    let country = async |options: Value| {
        let request = json!({"entry": {"name": "borealis-grid"}, "parts": ["properties"],
            "options": options});
        let page = tusk.call(&cast.reader, "read", request).await;
        page.map(|page| text(&page["properties"]["country"]))
    };
    let snapshot = &first["snapshot"];
    assert_eq!(
        country(json!({ "snapshot": snapshot })).await,
        Ok("CA".into())
    );
    let at = json!({"id": first["at"]["id"]});
    assert_eq!(country(json!({ "at": at })).await, Ok("CA".into()));
    assert_eq!(
        country(json!({"min_commit": {"id": edited["commit"]["id"]}})).await,
        Ok("FR".into())
    );
    let fresh = pages(tusk, &cast.reader, "query", request).await;
    assert_eq!(fresh.iter().flat_map(slugs).count(), 4);

    // A cursor belongs to its request, a snapshot to its history, and time only passes.
    next["page_size"] = 2.into();
    let changed = tusk.call(&cast.reader, "query", next).await;
    assert_eq!(kind(changed), ErrorKind::InvalidCursor);
    let refused = async |options: Value| country(options).await.expect_err("refused");
    let nonsense = refused(json!({"snapshot": "snap_53"})).await;
    assert_eq!(nonsense.kind, ErrorKind::InvalidCursor);
    let both = refused(json!({"snapshot": snapshot, "at": {"seq": 1}})).await;
    assert_eq!(both.kind, ErrorKind::InvalidQuery);
    let early = refused(json!({"min_commit": {"seq": 100_000}})).await;
    assert_eq!(early.kind, ErrorKind::NotYetApplied);
    assert_eq!(early.detail["applied"], edited["commit"]);
    assert_eq!(
        refused(json!({"at": {"seq": 1}})).await.kind,
        ErrorKind::NotFound
    );
}

/// A session keeps its base, and adds what it wrote itself.
async fn a_session_reads_its_own_writes<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) {
    let session = open_session(tusk, &cast.writer).await;
    let theirs = json!([{"put": {"slug": "theirs", "kind": "Entity"}}]);
    write(tusk, &cast.editor, theirs)
        .await
        .expect("another writer");
    let mine = json!([{"put": {"slug": "mine-too", "kind": "Entity"}}]);
    let request = once(json!({"session": session, "updates": mine}));
    tusk.call(&cast.writer, "commit", request)
        .await
        .expect("own write");
    let open = async |key: &str, slug: &str, options: Value| {
        let request = json!({"entry": {"name": slug}, "options": options});
        let found = tusk.call(key, "resolve", request).await;
        found.map(|_| ()).map_err(|refused: Refused| refused.kind)
    };
    let within = json!({ "session": session });
    assert_eq!(open(&cast.writer, "mine-too", within.clone()).await, Ok(()));
    assert_eq!(
        open(&cast.writer, "theirs", within.clone()).await,
        Err(ErrorKind::NotFound)
    );
    assert_eq!(open(&cast.writer, "theirs", Value::Null).await, Ok(()));

    // A listing freezes the session as it was, also after a refresh.
    let request = json!({ "session": session });
    let listed = tusk.call(&cast.writer, "query", request.clone()).await;
    let snapshot = json!({"snapshot": listed.expect("listing")["snapshot"]});
    tusk.call(&cast.writer, "refresh_session", request)
        .await
        .expect("refresh");
    assert_eq!(open(&cast.writer, "theirs", within.clone()).await, Ok(()));
    assert_eq!(
        open(&cast.writer, "theirs", snapshot.clone()).await,
        Err(ErrorKind::NotFound)
    );
    assert_eq!(
        open(&cast.writer, "mine-too", snapshot.clone()).await,
        Ok(())
    );

    // Neither the session nor its snapshot works for anyone else, or after its end.
    for options in [&within, &snapshot] {
        assert!(open(&cast.editor, "theirs", options.clone()).await.is_err());
    }
    let close = json!({ "session": session });
    tusk.call(&cast.writer, "close_session", close)
        .await
        .expect("close");
    for options in [within, snapshot] {
        let refused = open(&cast.writer, "mine-too", options).await;
        assert_eq!(refused, Err(ErrorKind::SessionExpired));
    }
}

async fn history_tells_who_and_when<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) {
    let said = async |message: &str, updates: Value| {
        let session = open_session(tusk, &cast.writer).await;
        let request = once(json!({"session": session, "message": message, "updates": updates}));
        let made = tusk.call(&cast.writer, "commit", request).await;
        made.expect("commit")["commit"].clone()
    };
    let edit =
        |slug: &str| json!({"set_properties": {"entry": {"name": slug}, "patch": {"seen": true}}});
    let open = said("Checked Aurora", json!([edit("aurora-motors")])).await;
    let hidden = said(
        "Merger with Aurora",
        json!([edit("aurora-motors"), edit("merger")]),
    )
    .await;

    let of_page = json!({"entry": {"name": "aurora-motors"}, "page_size": 2});
    let by = |at: &Value| json!({"id": at["id"]});
    let ranged = json!({"range": {"first": by(&open), "last": by(&hidden)}});
    for (key, secret) in [(&cast.reader, true), (&cast.guest, false)] {
        for request in [&of_page, &ranged] {
            let page = tusk.call(key, "history", request.clone()).await;
            let page = page.expect("history");
            let [last, first] = &page["commits"].as_array().expect("commits")[..] else {
                panic!("two commits: {page}");
            };
            assert_eq!((&last["commit"], &first["commit"]), (&hidden, &open));
            assert_eq!(first["message"], "Checked Aurora");
            assert_eq!(last["message"] == "Merger with Aurora", secret);
            assert_eq!(last["message"].is_null(), !secret);
            assert_eq!(last["principal"], first["principal"]);
            assert!(!first["created_at"].is_null());
        }
    }

    // The whole history, page by page, without a gap.
    let all = pages(
        tusk,
        &cast.reader,
        "history",
        json!({"range": {}, "page_size": 7}),
    )
    .await;
    let all = all
        .iter()
        .flat_map(|page| page["commits"].as_array().expect("commits"));
    let all: Vec<_> = all.map(|made| seq(&made["commit"])).collect();
    assert!(all.iter().copied().eq((1..=seq(&hidden)).rev()));
    let page = pages(tusk, &cast.reader, "history", of_page).await;
    let touched = page
        .iter()
        .flat_map(|page| page["commits"].as_array().expect("commits"));
    assert_eq!(touched.count(), 3);
}
