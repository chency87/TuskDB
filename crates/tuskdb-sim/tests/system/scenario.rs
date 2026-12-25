//! The Northwind story: a battery report is captured, read by an extractor, cited by two
//! writers and then replaced by a new version.

use std::collections::BTreeMap;
use std::path::Path;

use prost::Message;
use serde_json::{Value, json};
use tuskdb_common::model::{Caller, TenantId};
use tuskdb_contracts::v1::{ErrorKind, PageBox, TextLayout};
use tuskdb_core::Metadata;
use tuskdb_store::model::{AnchorScope, PageRequest};
use tuskdb_store::traits::Read;

use crate::administration;
use crate::audit;
use crate::deployment::{Deployment, Refused, address, deadline};
use crate::reading;

const ORIGIN: &str = "raw/reports/northwind-battery-2026.pdf";
/// TuskDB never opens a file, so any bytes will do.
pub const REPORT: [&[u8]; 2] = [
    b"%PDF-1.7 \x00\xff first edition",
    b"%PDF-1.7 \x00\xff second edition",
];
/// What an extractor makes of each edition: ligatures, broken lines and split words.
const TEXT: [&str; 2] = [
    "Northwind Energy\nBattery roadmap\n\nOur e\u{fb03}cient solid-state cells tar-\nget 450 \
     Wh/kg\ncells by 2028. Pilot lines start in 2027.\n",
    "Northwind Energy\nBattery roadmap\n\nWe now target 500 Wh/kg cells by 2029. Pilot lines \
     start in 2027.\n",
];

/// Every operation, update and administrative change that is built. The story uses each.
const BUILT: [&str; 36] = [
    "capture",
    "change_catalog create_principal",
    "change_catalog define_kind",
    "change_catalog define_label",
    "change_catalog define_relation",
    "change_catalog disable_principal",
    "change_catalog grant",
    "change_catalog issue_credential",
    "change_catalog retire_label",
    "change_catalog retire_relation",
    "change_catalog revoke_credential",
    "change_catalog revoke_grant",
    "change_catalog set_setting",
    "close_session",
    "commit add_relation",
    "commit cite",
    "commit put",
    "commit put_representation",
    "commit remove_relation",
    "commit set_properties",
    "commit uncite",
    "get_setting",
    "history",
    "lookup_quote",
    "manage_tenant create",
    "manage_tenant delete",
    "manage_tenant issue_admin_key",
    "manage_tenant resume",
    "manage_tenant suspend",
    "open_session",
    "provenance",
    "put_blob",
    "query",
    "read",
    "refresh_session",
    "resolve",
];

/// The keys of everyone in the story.
pub struct Cast {
    operator: String,
    tenant: String,
    pub admin: String,
    /// Uploads files. It may write and read nothing.
    pub connector: String,
    /// Reads sources and inserts text. It may write nothing else.
    pub extractor: String,
    pub writer: String,
    pub editor: String,
    /// Reads and writes, but has no access to what is confidential.
    pub guest: String,
    /// Reads everything and writes nothing.
    pub reader: String,
    pub auditor: Caller,
}

/// A request that is its own, not a retry.
pub fn once(mut body: Value) -> Value {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let key = NEXT.fetch_add(1, Ordering::Relaxed);
    body["idempotency_key"] = format!("call-{key}").into();
    body
}

pub fn kind(result: Result<Value, Refused>) -> ErrorKind {
    result.expect_err("refused").kind
}

pub fn text(value: &Value) -> String {
    value.as_str().expect("text").to_owned()
}

/// Commit on the newest state, as a client does that has just read it.
pub async fn write<M: Metadata>(
    tusk: &Deployment<M>,
    key: &str,
    updates: Value,
) -> Result<Value, Refused> {
    let session = open_session(tusk, key).await;
    let commit = once(json!({"session": session, "updates": updates}));
    tusk.call(key, "commit", commit).await
}

pub async fn open_session<M: Metadata>(tusk: &Deployment<M>, key: &str) -> String {
    let opened = tusk.call(key, "open_session", json!({"ttl": "600s"})).await;
    text(&opened.expect("session")["session"])
}

/// Read parts of an entry as the reader's account sees them.
pub async fn read<M: Metadata>(
    tusk: &Deployment<M>,
    cast: &Cast,
    slug: &str,
    parts: &[&str],
) -> Value {
    let request = json!({"entry": {"name": slug}, "parts": parts});
    let found = tusk.call(&cast.reader, "read", request).await;
    found.unwrap_or_else(|refused| panic!("{slug}: {refused:?}"))
}

/// States of a page's citations, by anchor.
async fn states<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) -> BTreeMap<String, String> {
    let page = read(tusk, cast, "battery-roadmap", &["citations"]).await;
    let citations = page["citations"].as_array().expect("citations").iter();
    let states = citations.map(|found| (text(&found["anchor"]), text(&found["state"])));
    states.collect()
}

/// Upload text with its pages and insert it as the output of one extractor version.
async fn extract<M: Metadata>(
    tusk: &Deployment<M>,
    key: &str,
    revision: &str,
    (edition, version): (usize, &str),
) -> Result<Value, Refused> {
    let session = open_session(tusk, key).await;
    let body = TEXT[edition];
    let split = body.find("\n\n").expect("title") as u64 + 2;
    let part = |start, end, page| PageBox {
        start: Some(start),
        end: Some(end),
        page,
        x: 0.1,
        y: 0.1,
        width: 0.8,
        height: 0.8,
    };
    let layout = TextLayout {
        boxes: vec![part(0, split, 1), part(split, body.len() as u64, 4)],
    };
    let made = json!({"put_representation": {
        "revision": revision, "producer": "pdf-text", "producer_version": version,
        "config_hash": "7e1c",
        "text": tusk.upload(key, &session, body.as_bytes()).await,
        "layout": tusk.upload(key, &session, &layout.encode_to_vec()).await,
        "extracted": {"title": "Battery roadmap", "page_count": 18}}});
    let commit = once(json!({"session": session, "updates": [made]}));
    tusk.call(key, "commit", commit).await
}

/// Run the whole story on one database, which `open` opens again for each chapter.
pub async fn northwind<M: Metadata>(files: &Path, open: impl AsyncFn() -> M) {
    let tusk = Deployment::new(open().await, files);
    let cast = a_tenant_is_set_up(&tusk).await;
    let mut seen = audit::check(&tusk, &cast.auditor, &[]).await.revisions;
    let mut used = tusk.used();
    drop(tusk);

    let chapters = 8;
    let mut report = String::new();
    for chapter in 1..=chapters {
        let tusk = Deployment::new(open().await, files);
        match chapter {
            1 => report = a_file_becomes_a_source(&tusk, &cast).await,
            2 => a_page_cites_its_source(&tusk, &cast, &report).await,
            3 => two_writers_meet(&tusk, &cast).await,
            4 => the_report_is_replaced(&tusk, &cast, &report).await,
            5 => what_is_confidential_stays_so(&tusk, &cast).await,
            6 => reading::the_wiki_is_read(&tusk, &cast, &report).await,
            7 => administration::the_rules_change(&tusk, &cast).await,
            _ => tenants_do_not_meet(&tusk, &cast).await,
        }
        seen = audit::check(&tusk, &cast.auditor, &seen).await.revisions;
        used.extend(tusk.used());
    }
    assert!(used.iter().eq(BUILT), "{used:?}");
    // Two editions of the report, two of the notes and one confidential file.
    assert_eq!(seen.len(), 5);
}

/// From an empty database to a tenant with its definitions and accounts.
pub async fn a_tenant_is_set_up<M: Metadata>(tusk: &Deployment<M>) -> Cast {
    let operator = tusk.operator_key().await;
    let expires = "2100-01-01T00:00:00Z";
    let create = json!({"create": {"name": "acme", "admin_key_expires_at": expires}});
    let made = tusk.call(&operator, "manage_tenant", once(create)).await;
    let made = made.expect("tenant");
    let (tenant, admin) = (text(&made["tenant_id"]), text(&made["admin_key"]));

    let change = async |change: Value| {
        let changed = tusk
            .call(&admin, "change_catalog", once(change.clone()))
            .await;
        changed.unwrap_or_else(|refused| panic!("{change}: {refused:?}"))
    };
    let known = json!({"type": "object", "properties": {"country": {"type": "string"}}});
    for (kind, schema, interfaces) in [
        ("Entity", known, json!([])),
        ("Concept", json!({"type": "object"}), json!([])),
        ("Summary", json!({"type": "object"}), json!([])),
        ("Source", json!({"type": "object"}), json!(["Source"])),
    ] {
        change(
            json!({"define_kind": {"kind": kind, "schema": schema, "mode": "enforce",
            "interfaces": interfaces}}),
        )
        .await;
    }
    change(json!({"define_label": "confidential"})).await;
    change(
        json!({"define_relation": {"name": "about", "from_kinds": ["Summary"],
        "to_kinds": ["Entity"], "strength": "strong"}}),
    )
    .await;
    change(
        json!({"define_relation": {"name": "works_with", "from_kinds": ["Entity"],
        "to_kinds": ["Entity"], "strength": "weak", "symmetric": true}}),
    )
    .await;

    // Without this setting a capture does not know what to create.
    let account = async |name: &str, permissions: &[&str], scopes: &[Value]| {
        let created = change(json!({"create_principal": {"display_name": name}})).await;
        let id = text(&created["assigned_id"]);
        for permission in permissions {
            for scope in scopes {
                let mut grant = scope.clone();
                grant["principal_id"] = id.as_str().into();
                grant["permission"] = (*permission).into();
                change(json!({ "grant": grant })).await;
            }
        }
        let listed = permissions.iter().map(|name| json!({ "permission": name }));
        let issued = change(json!({"issue_credential": {"principal_id": id,
            "permissions": listed.collect::<Value>(), "expires_at": expires}}));
        (id, text(&issued.await["issued_credential"]))
    };
    let all = [json!({"tenant": true})];
    let (_, connector) = account("Connector", &["write"], &all).await;
    let early = json!({"files": [{"origin": ORIGIN, "media_type": "application/pdf",
        "data": ""}]});
    let refused = tusk.call(&connector, "capture", once(early)).await;
    assert_eq!(kind(refused), ErrorKind::InvalidUpdate);
    change(json!({"set_setting": {"name": "capture.source_kind", "value": "Source"}})).await;

    let (_, extractor) = account("Extractor", &["read", "represent"], &all).await;
    let (_, writer) = account("Writer", &["read", "write"], &all).await;
    let (_, editor) = account("Editor", &["read", "write"], &all).await;
    let open = [
        json!({"kind": "Entity"}),
        json!({"kind": "Concept"}),
        json!({"kind": "Summary"}),
        json!({"kind": "Source"}),
    ];
    let (_, guest) = account("Guest", &["read", "write"], &open).await;
    let (auditor, reader) = account("Auditor", &["read"], &all).await;
    Cast {
        auditor: audit::reader(&tenant, &auditor),
        operator,
        tenant,
        admin,
        connector,
        extractor,
        writer,
        editor,
        guest,
        reader,
    }
}

/// W1: capture a file and insert the text that an extractor made from it.
async fn a_file_becomes_a_source<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) -> String {
    let tenant = cast.auditor.tenant;
    let session = open_session(tusk, &cast.connector).await;
    // An upload that is not what it says leaves nothing behind.
    let wrong = (REPORT[0], REPORT[1]);
    let refused = tusk
        .put_blob(&cast.connector, &session, (wrong.0, wrong.0.len()), wrong.1)
        .await;
    assert_eq!(kind(refused), ErrorKind::InvalidUpdate);
    let file = |upload: String| json!({"files": [{"origin": ORIGIN, "media_type": "application/pdf", "upload": upload}]});
    let missing = tusk
        .call(&cast.connector, "capture", once(file(address(REPORT[0]))))
        .await;
    assert_eq!(kind(missing), ErrorKind::BlobMissing);

    let blob = tusk.upload(&cast.connector, &session, REPORT[0]).await;
    let request = once(file(blob.clone()));
    let captured = tusk.call(&cast.connector, "capture", request.clone()).await;
    let captured = captured.expect("capture");
    let source = text(&captured["files"][0]["source"]);
    let revision = format!("{source}/r1");
    assert_eq!(captured["files"][0]["revision"], revision);
    assert_eq!(captured["files"][0]["created"], true);

    // A retry repeats the answer. The same file again is no change and no commit.
    let commits = audit::feed(tusk, tenant).await.len();
    assert_eq!(
        tusk.call(&cast.connector, "capture", request).await,
        Ok(captured)
    );
    let again = once(file(blob.clone()));
    let unchanged = tusk.call(&cast.connector, "capture", again.clone()).await;
    let unchanged = unchanged.expect("unchanged file");
    assert_eq!(unchanged["files"][0]["created"], false);
    assert_eq!(unchanged["files"][0]["revision"], revision);
    assert_eq!(unchanged["commit"], Value::Null);
    assert_eq!(
        tusk.call(&cast.connector, "capture", again).await,
        Ok(unchanged)
    );
    let mut twice = file(blob.clone());
    let first = twice["files"][0].clone();
    twice["files"].as_array_mut().expect("files").push(first);
    let refused = tusk.call(&cast.connector, "capture", once(twice)).await;
    assert_eq!(kind(refused), ErrorKind::InvalidUpdate);
    let refused = tusk
        .call(&cast.extractor, "capture", once(file(blob)))
        .await;
    assert_eq!(kind(refused), ErrorKind::PermissionDenied);
    let feed = audit::feed(tusk, tenant).await;
    assert_eq!(feed.len(), commits);

    // The extractor learns of the file from the feed and reads the bytes as they came.
    let event = &feed.last().expect("commit")[1]["source_revised"];
    assert_eq!(event["revision"], revision);
    assert_eq!(event["media_type"], "application/pdf");
    let open = async |key: &str, mut request: Value| {
        request["entry"] = json!({ "entry_id": source });
        tusk.call(key, "read", request).await
    };
    let raw = json!({"parts": ["raw"], "revision": revision});
    assert_eq!(
        kind(open(&cast.connector, raw.clone()).await),
        ErrorKind::PermissionDenied
    );
    let raw = open(&cast.extractor, raw).await.expect("the file");
    assert_eq!(raw["raw"], base64(REPORT[0]));
    assert_eq!(raw["revisions"][0]["blob"], event["blob"]);

    // Only an extractor inserts text, and only for a revision that exists.
    let refused = extract(tusk, &cast.writer, &revision, (0, "3")).await;
    assert_eq!(kind(refused), ErrorKind::PermissionDenied);
    let absent = extract(tusk, &cast.extractor, &format!("{source}/r2"), (0, "3")).await;
    assert_eq!(kind(absent), ErrorKind::NotFound);
    let made = extract(tusk, &cast.extractor, &revision, (0, "3"))
        .await
        .expect("text");
    let representation = text(&made["representation_ids"][0]);
    let feed = audit::feed(tusk, tenant).await;
    let ready = &feed.last().expect("commit")[0]["representation_ready"];
    assert_eq!(ready["representation_id"], representation.as_str());
    let request = json!({"parts": ["text", "layout"], "representation_id": representation});
    let inserted = open(&cast.reader, request).await.expect("the text");
    let inserted = &inserted["representations"][0];
    assert_eq!(inserted["text"], TEXT[0]);
    assert_eq!(inserted["layout"]["boxes"][1]["page"], 4);
    assert_eq!(inserted["extracted"]["title"], "Battery roadmap");
    // The same text again changes nothing. Other text under the same key is refused.
    let same = extract(tusk, &cast.extractor, &revision, (0, "3"))
        .await
        .expect("same text");
    assert_eq!(same["representation_ids"][0], representation.as_str());
    assert_eq!(same["commit"], Value::Null);
    let other = extract(tusk, &cast.extractor, &revision, (1, "3")).await;
    assert_eq!(kind(other), ErrorKind::RepresentationExists);

    // The form of a text is checked, not what it says.
    let session = open_session(tusk, &cast.extractor).await;
    let good = tusk.upload(&cast.extractor, &session, b"some text").await;
    let broken = tusk.upload(&cast.extractor, &session, b"\xff\xfe").await;
    let outside = PageBox {
        start: Some(0),
        end: Some(90),
        page: 1,
        width: 1.0,
        height: 1.0,
        ..PageBox::default()
    };
    let outside = TextLayout {
        boxes: vec![outside],
    };
    let outside = tusk
        .upload(&cast.extractor, &session, &outside.encode_to_vec())
        .await;
    for (text, layout) in [
        (&broken, None),
        (&good, Some(&broken)),
        (&good, Some(&outside)),
    ] {
        let made = json!([{"put_representation": {"revision": revision, "producer": "other",
            "producer_version": "1", "config_hash": "0", "text": text, "layout": layout}}]);
        let refused = write(tusk, &cast.extractor, made).await;
        assert_eq!(kind(refused), ErrorKind::InvalidUpdate);
    }
    assert_eq!(audit::feed(tusk, tenant).await.len(), feed.len());
    source
}

/// W2: write a page whose claim is tied to the words of the report.
async fn a_page_cites_its_source<M: Metadata>(tusk: &Deployment<M>, cast: &Cast, report: &str) {
    let body = "Northwind targets 450 Wh/kg cells by 2028.";
    let cite = |words: &str| {
        json!({"cite": {"entry": {"name": "battery-roadmap"}, "block": "b7", "quote":
            {"source": report, "revision": format!("{report}/r1"), "quote": words}}})
    };
    let page = json!({"put": {"slug": "battery-roadmap", "kind": "Summary", "body": body,
        "blocks": [{"id": "b7", "start": 0, "end": body.len()}]}});
    let about = json!({"add_relation": {"type": "about", "from": {"name": "battery-roadmap"},
        "to": {"name": "northwind-energy"}}});
    let company = json!({"put": {"slug": "northwind-energy", "kind": "Entity",
        "properties": {"country": "CA"}}});

    // One wrong quote, and nothing of the commit is written.
    let commits = audit::feed(tusk, cast.auditor.tenant).await.len();
    let invented = json!([company, page, about, cite("target 700 Wh/kg cells")]);
    let refused = write(tusk, &cast.writer, invented).await;
    assert_eq!(kind(refused), ErrorKind::QuoteNotFound);
    assert_eq!(audit::feed(tusk, cast.auditor.tenant).await.len(), commits);

    // The passage can be looked up first. What the lookup returns can be cited.
    let look = async |words: &str| {
        let request = json!({"source": report, "revision": format!("{report}/r1"),
            "quote": words});
        tusk.call(&cast.writer, "lookup_quote", request).await
    };
    assert_eq!(
        kind(look("target 700 Wh/kg cells").await),
        ErrorKind::QuoteNotFound
    );
    let several = look("s").await.expect_err("many passages");
    assert_eq!(several.kind, ErrorKind::AmbiguousQuote);
    let candidates = several.detail["candidates"].as_array().expect("candidates");
    assert!(candidates.len() > 1);
    let proposal = look("target 450 Wh/kg cells by 2028")
        .await
        .expect("passage")["proposal"]
        .clone();

    // The writer quotes what a person sees. The text has a split word and a line break.
    let good = json!([company, page, about, cite("target 450 Wh/kg cells by 2028")]);
    let made = write(tusk, &cast.writer, good).await.expect("cited page");
    let anchor = text(&made["anchors"][0]);
    let subjects = [
        json!({"block": {"entry": {"name": "battery-roadmap"}, "block": "b7"}}),
        json!({ "anchor": anchor }),
    ];
    for subject in subjects {
        let traced = tusk.call(&cast.reader, "provenance", subject).await;
        let traced = traced.expect("provenance");
        let [found] = &traced["citations"].as_array().expect("citations")[..] else {
            panic!("one citation: {traced}");
        };
        assert_eq!(found["raw"], ORIGIN);
        assert_eq!(found["proposal"], proposal);
        assert_eq!(found["anchor"], anchor.as_str());
        assert_eq!(found["commit"], made["commit"]);
    }
    let selectors = &proposal["selectors"];
    assert_eq!(selectors[0]["value"], "page=4");
    assert_eq!(selectors[2]["exact"], "tar-\nget 450 Wh/kg\ncells by 2028");
    let id = &made["entries"]["battery-roadmap"];
    let states = async || states(tusk, cast).await;
    assert_eq!(states().await[&anchor], "current");

    // An edit makes the citation stale, a lost block drops it, the old text brings it back,
    // and a writer who checked the source confirms new text.
    let edit = |body: &str, block: &str| {
        json!({"put": {"entry_id": id, "kind": "Summary", "body": body,
            "blocks": [{"id": block, "start": 0, "end": body.len()}]}})
    };
    let shorter = "The target is 450 Wh/kg.";
    for (body, block, state) in [
        (shorter, "b7", "stale"),
        (shorter, "b8", "dropped"),
        (body, "b7", "current"),
        (shorter, "b7", "stale"),
    ] {
        write(tusk, &cast.writer, json!([edit(body, block)]))
            .await
            .expect("edit");
        assert_eq!(states().await[&anchor], state, "{body} {block}");
    }
    let confirm = json!([{"cite": {"entry": {"name": "battery-roadmap"}, "block": "b7",
        "anchor": anchor}}]);
    write(tusk, &cast.writer, confirm).await.expect("confirm");
    assert_eq!(states().await[&anchor], "current");
}

/// W3: two writers change one page from the same base.
async fn two_writers_meet<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) {
    let commit = async |key: &str, context: (&str, &Value), country: &str| {
        let mut request = once(json!({"updates": [{"set_properties": {
            "entry": {"name": "northwind-energy"}, "patch": {"country": country}}}]}));
        request[context.0] = context.1.clone();
        let answer = tusk.call(key, "commit", request.clone()).await;
        (request, answer)
    };
    let mine: Value = open_session(tusk, &cast.writer).await.into();
    let theirs: Value = open_session(tusk, &cast.editor).await.into();
    let (_, first) = commit(&cast.editor, ("session", &theirs), "US").await;
    let first = first.expect("first writer");
    let (_, second) = commit(&cast.writer, ("session", &mine), "DE").await;
    let second = second.expect_err("second writer");
    assert_eq!(second.kind, ErrorKind::WriteConflict);
    assert_eq!(second.detail["changed_at"], first["commit"]["seq"]);
    let country = async || {
        read(tusk, cast, "northwind-energy", &["properties"]).await["properties"]["country"].clone()
    };
    assert_eq!(country().await, "US");

    // After a refresh the writer has seen the change. Its answer carries its own commits.
    let refresh = json!({ "session": mine });
    tusk.call(&cast.writer, "refresh_session", refresh)
        .await
        .expect("refresh");
    let (_, again) = commit(&cast.writer, ("session", &mine), "DE").await;
    let again = again.expect("after a refresh");
    let (request, third) = commit(&cast.writer, ("snapshot", &again["snapshot"]), "FR").await;
    assert_eq!(tusk.call(&cast.writer, "commit", request).await, third);
    assert!(third.is_ok());
    assert_eq!(country().await, "FR");

    // Many writers at once: each repeats until its change lands, and none is lost.
    let add = async |key: &str, name: String| {
        loop {
            let session = open_session(tusk, key).await;
            let request = json!({"entry": {"name": "northwind-energy"},
                "parts": ["properties"], "options": {"session": session}});
            let page = tusk.call(key, "read", request).await.expect("page");
            let names = page["properties"]["names"].as_array();
            let mut names = names.cloned().unwrap_or_default();
            names.push(name.as_str().into());
            let edit = json!([{"set_properties": {"entry": {"name": "northwind-energy"},
                "patch": {"names": names}}}]);
            let request = once(json!({"session": session, "updates": edit}));
            match tusk.call(key, "commit", request).await {
                Ok(_) => break,
                Err(refused) => assert_eq!(refused.kind, ErrorKind::WriteConflict),
            }
        }
    };
    let keys = [&cast.writer, &cast.editor, &cast.writer, &cast.editor];
    let writers = keys
        .into_iter()
        .zip(1..)
        .map(|(key, n)| add(key, format!("n{n}")));
    futures_util::future::join_all(writers).await;
    let company = read(tusk, cast, "northwind-energy", &["properties"]).await;
    let names = &company["properties"]["names"];
    let mut names: Vec<_> = names.as_array().expect("names").iter().map(text).collect();
    names.sort();
    assert_eq!(names, ["n1", "n2", "n3", "n4"]);
}

/// W4: a new edition arrives. Nothing that was written changes by itself.
async fn the_report_is_replaced<M: Metadata>(tusk: &Deployment<M>, cast: &Cast, report: &str) {
    let page = async || {
        let parts = ["body", "properties", "relations", "citations"];
        let mut page = read(tusk, cast, "battery-roadmap", &parts).await;
        page.as_object_mut().expect("page").remove("at");
        page
    };
    let before = page().await;
    let cited = states(tusk, cast).await;
    // Small enough to travel in the call.
    let files = json!({"files": [{"origin": ORIGIN, "media_type": "application/pdf",
        "data": base64(REPORT[1])}]});
    let captured = tusk.call(&cast.connector, "capture", once(files)).await;
    let revision = format!("{report}/r2");
    assert_eq!(
        captured.expect("new edition")["files"][0]["revision"],
        revision
    );
    extract(tusk, &cast.extractor, &revision, (1, "3"))
        .await
        .expect("its text");

    // One request with an unchanged and a new file. Its retry repeats that answer even
    // after the new file has changed.
    let notes = |text: &str| {
        json!({"origin": "raw/notes.txt", "media_type": "text/plain",
            "data": base64(text.as_bytes())})
    };
    let same = json!({"origin": ORIGIN, "media_type": "application/pdf",
        "data": base64(REPORT[1])});
    let batch = once(json!({"files": [same, notes("first")]}));
    let first = tusk.call(&cast.connector, "capture", batch.clone()).await;
    let answer = first.clone().expect("batch");
    let created = |n: usize| &answer["files"][n]["created"];
    assert_eq!((created(0), created(1)), (&json!(false), &json!(true)));
    let changed = once(json!({"files": [notes("second")]}));
    tusk.call(&cast.connector, "capture", changed)
        .await
        .expect("changed notes");
    assert_eq!(tusk.call(&cast.connector, "capture", batch).await, first);

    // What is waiting to be compared is found by looking, not by remembering.
    let head = tusk
        .store
        .applied_head(cast.auditor.tenant, deadline())
        .await;
    let snapshot = tuskdb_common::model::Snapshot {
        tenant: cast.auditor.tenant,
        base: head.expect("head").expect("commit").seq,
        own: vec![],
    };
    let read = Read {
        snapshot: &snapshot,
        caller: &cast.auditor,
    };
    let first = PageRequest {
        after: None,
        limit: 10,
    };
    let matcher = tuskdb_common::model::Name::new("1").expect("matcher");
    let waiting = tusk
        .store
        .anchor_inputs(read, &AnchorScope::All, &matcher, first, deadline());
    let waiting = waiting.await.expect("comparisons").items;
    let waiting = waiting
        .iter()
        .map(|input| (input.key.anchor.0.to_string(), input.key.revision));
    let expected = cited.keys().map(|anchor| (anchor.clone(), 2));
    assert!(waiting.eq(expected));

    assert_eq!(page().await, before);

    // The writer brings the page up to date with a passage of the new edition.
    let body = "Northwind targets 500 Wh/kg cells by 2029.";
    let id = &before["entry"]["entry_id"];
    let update = json!([
        {"put": {"entry_id": id, "kind": "Summary", "body": body,
            "blocks": [{"id": "b7", "start": 0, "end": body.len()}]}},
        {"cite": {"entry": {"entry_id": id}, "block": "b7", "quote": {"source": report,
            "revision": revision, "quote": "target 500 Wh/kg cells by 2029"}}}
    ]);
    let updated = write(tusk, &cast.writer, update).await.expect("update");
    let new = text(&updated["anchors"][0]);
    let after = states(tusk, cast).await;
    assert_eq!(after[&new], "current");
    assert!(cited.keys().all(|anchor| after[anchor] == "stale"));

    // Then the writer drops the old citations and dates the relation.
    let about = &before["relations"][0];
    let mut updates = vec![
        json!({"remove_relation": about["relation_id"]}),
        json!({"add_relation": {"type": about["type"], "from": {"entry_id": about["from"]},
            "to": {"entry_id": about["to"]}, "properties": {"since": 2026}}}),
    ];
    updates.extend(cited.keys().map(
        |anchor| json!({"uncite": {"entry": {"entry_id": id}, "block": "b7", "anchor": anchor}}),
    ));
    let cleaned = write(tusk, &cast.writer, updates.into()).await;
    let relation = &cleaned.expect("clean-up")["assigned_ids"][0];
    let after = states(tusk, cast).await;
    assert_eq!(after.keys().collect::<Vec<_>>(), [&new]);
    let relations = page().await["relations"].take();
    assert_eq!(relations.as_array().map(Vec::len), Some(1));
    assert_eq!(&relations[0]["relation_id"], relation);
    assert_eq!(relations[0]["properties"]["since"], 2026.0);
}

/// Confidential pages and sources look to a guest as if they did not exist.
async fn what_is_confidential_stays_so<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) {
    let secret = "Merger talks start in May.";
    let files = json!({"access_label": "confidential", "files": [{"origin": "mail/merger",
        "media_type": "text/plain", "data": base64(secret.as_bytes())}]});
    let captured = tusk
        .call(&cast.connector, "capture", once(files.clone()))
        .await;
    let source = text(&captured.expect("confidential source")["files"][0]["source"]);
    let page = json!([{"put": {"slug": "merger", "kind": "Summary", "body": secret,
        "access_label": "confidential"}}]);
    write(tusk, &cast.writer, page)
        .await
        .expect("confidential page");

    let edit = |slug: &str| json!([{"set_properties": {"entry": {"name": slug}, "patch": {}}}]);
    let hidden = write(tusk, &cast.guest, edit("merger")).await;
    assert_eq!(hidden, write(tusk, &cast.guest, edit("no-such-page")).await);
    assert_eq!(kind(hidden), ErrorKind::NotFound);
    let captured = tusk.call(&cast.guest, "capture", once(files)).await;
    assert_eq!(kind(captured), ErrorKind::NotFound);
    // Every way to ask gives the answer for something that does not exist.
    let nobody = "00000000-0000-0000-0000-0000000000ff";
    let asks = |slug: &str, source: &str| {
        let entry = json!({ "name": slug });
        [
            ("resolve", json!({ "entry": entry })),
            ("read", json!({"entry": entry, "parts": ["body"]})),
            (
                "read",
                json!({"entry": {"entry_id": source}, "parts": ["raw"]}),
            ),
            ("history", json!({ "entry": entry })),
            (
                "provenance",
                json!({"block": {"entry": entry, "block": "b1"}}),
            ),
            (
                "lookup_quote",
                json!({"source": source, "revision": format!("{source}/r1"),
                "quote": "Merger"}),
            ),
            (
                "query",
                json!({"steps": [{"filter": {"namespace": "system",
                "name": "access_label", "value": "confidential"}}]}),
            ),
        ]
    };
    for ((operation, hidden), (_, absent)) in asks("merger", &source)
        .into_iter()
        .zip(asks("no-such-page", nobody))
    {
        assert!(
            tusk.call(&cast.reader, operation, hidden.clone())
                .await
                .is_ok()
                || operation == "lookup_quote",
            "{operation}"
        );
        let hidden = tusk.call(&cast.guest, operation, hidden).await;
        assert_eq!(
            hidden,
            tusk.call(&cast.guest, operation, absent).await,
            "{operation}"
        );
        match hidden {
            Ok(found) => assert_eq!(found["entries"], Value::Null),
            Err(refused) => assert_eq!(refused.kind, ErrorKind::NotFound, "{operation}"),
        }
    }
    let cite = json!([
        {"put": {"slug": "rumour", "kind": "Summary", "body": "May",
            "blocks": [{"id": "b1", "start": 0, "end": 3}]}},
        {"cite": {"entry": {"name": "rumour"}, "block": "b1", "quote": {"source": source,
            "revision": format!("{source}/r1"), "quote": "Merger"}}}
    ]);
    assert_eq!(
        kind(write(tusk, &cast.guest, cite).await),
        ErrorKind::NotFound
    );
    // Someone who saw the hash before the page was closed cannot open its text with it.
    let request = json!({"entry": {"name": "merger"}});
    let seen = tusk.call(&cast.reader, "read", request).await;
    let hash = text(&seen.expect("reader")["blob"]);
    let named = async |upload: &str| {
        let page = json!([{"put": {"slug": "leak", "kind": "Summary", "upload": upload}}]);
        write(tusk, &cast.guest, page).await
    };
    let unknown = address(b"never stored");
    for hash in [&hash, &unknown] {
        assert_eq!(kind(named(hash).await), ErrorKind::BlobMissing);
    }
    // Who sent the bytes can pass them on, whoever commits them.
    let session = open_session(tusk, &cast.connector).await;
    let upload = tusk.upload(&cast.connector, &session, b"for the guest");
    named(&upload.await).await.expect("bytes from someone else");
    let label = json!([{"put": {"slug": "mine", "kind": "Summary",
        "access_label": "confidential"}}]);
    assert_eq!(
        kind(write(tusk, &cast.guest, label).await),
        ErrorKind::PermissionDenied
    );
    let open = json!([{"put": {"slug": "mine", "kind": "Summary"}}]);
    write(tusk, &cast.guest, open)
        .await
        .expect("a page of its own");
}

/// A second tenant uses the same names and files. The operator closes the first one.
async fn tenants_do_not_meet<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) {
    let manage = async |action: Value| {
        tusk.call(&cast.operator, "manage_tenant", once(action))
            .await
    };
    let expires = "2100-01-01T00:00:00Z";
    let create = |name: &str| json!({"create": {"name": name, "admin_key_expires_at": expires}});
    assert_eq!(kind(manage(create("acme")).await), ErrorKind::NameTaken);
    let other = manage(create("other")).await.expect("second tenant");
    let other_id: TenantId = TenantId(text(&other["tenant_id"]).parse().expect("ID"));
    assert_eq!(audit::feed(tusk, other_id).await.len(), 1);
    // Its administrator reaches nothing of the first tenant.
    let session = open_session(tusk, &cast.writer).await;
    let foreign = json!({ "session": session });
    let refused = tusk
        .call(&text(&other["admin_key"]), "refresh_session", foreign)
        .await;
    assert_eq!(kind(refused), ErrorKind::SessionExpired);

    let commits = audit::feed(tusk, cast.auditor.tenant).await.len();
    manage(json!({ "suspend": cast.tenant }))
        .await
        .expect("suspend");
    let page = json!([{"put": {"slug": "late", "kind": "Summary"}}]);
    let request = once(json!({"session": session, "updates": page}));
    for key in [&cast.writer, &cast.admin, &cast.extractor] {
        let refused = tusk.call(key, "commit", request.clone()).await;
        assert_eq!(kind(refused), ErrorKind::Unauthenticated);
    }
    manage(json!({ "resume": cast.tenant }))
        .await
        .expect("resume");
    assert_eq!(audit::feed(tusk, cast.auditor.tenant).await.len(), commits);
    tusk.call(&cast.writer, "commit", request)
        .await
        .expect("open again");
    let parties = (cast.operator.as_str(), cast.tenant.as_str());
    administration::the_operator_steps_in(tusk, parties, &text(&other["tenant_id"])).await;
}

pub fn base64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
