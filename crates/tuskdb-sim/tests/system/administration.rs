//! What administrators and the operator change while the wiki is in use.

use serde_json::{Value, json};
use tuskdb_contracts::v1::ErrorKind;
use tuskdb_core::Metadata;

use crate::deployment::{Deployment, Refused};
use crate::scenario::{Cast, kind, once, open_session, text, write};

const EXPIRES: &str = "2100-01-01T00:00:00Z";

async fn change<M: Metadata>(
    tusk: &Deployment<M>,
    admin: &str,
    change: Value,
) -> Result<Value, Refused> {
    tusk.call(admin, "change_catalog", once(change)).await
}

/// Accounts, definitions and access change under the pages that depend on them.
pub async fn the_rules_change<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) {
    let setting = json!({"name": "capture.source_kind"});
    let setting = tusk.call(&cast.admin, "get_setting", setting).await;
    assert_eq!(setting.expect("setting")["setting"]["value"], "Source");
    a_stranger_learns_nothing(tusk, &cast.reader).await;
    access_is_withdrawn(tusk, &cast.admin).await;
    definitions_are_retired(tusk, cast).await;
    an_upload_is_misstated(tusk, cast).await;
    history_follows_the_links(tusk, cast).await;
    a_grant_opens_one_kind_with_one_label(tusk, cast).await;
    a_page_moves_to_a_closed_kind(tusk, cast).await;
}

/// The key is checked before the request is read, whatever the operation.
async fn a_stranger_learns_nothing<M: Metadata>(tusk: &Deployment<M>, reader: &str) {
    for operation in [
        "manage_tenant",
        "change_catalog",
        "commit",
        "capture",
        "query",
        "read",
    ] {
        let broken = json!({"no_such_field": true});
        let refused = tusk.call("tusk_wrong", operation, broken.clone()).await;
        assert_eq!(kind(refused), ErrorKind::Unauthenticated, "{operation}");
        let known = tusk.call(reader, operation, broken).await;
        let malformed = match operation {
            "query" | "read" => ErrorKind::InvalidQuery,
            _ => ErrorKind::InvalidUpdate,
        };
        assert_eq!(kind(known), malformed, "{operation}");
    }
}

async fn access_is_withdrawn<M: Metadata>(tusk: &Deployment<M>, admin: &str) {
    let done = async |request: Value| {
        let made = change(tusk, admin, request.clone()).await;
        made.unwrap_or_else(|refused| panic!("{request}: {refused:?}"))
    };
    let account = done(json!({"create_principal": {"display_name": "Temp"}})).await;
    let account = text(&account["assigned_id"]);
    let grant = json!({"grant": {"principal_id": account, "permission": "write", "tenant": true}});
    let issue = json!({"issue_credential": {"principal_id": account,
        "permissions": [{"permission": "write"}], "expires_at": EXPIRES}});
    let granted = text(&done(grant.clone()).await["assigned_id"]);
    let first = done(issue.clone()).await;
    let key = text(&first["issued_credential"]);

    let page = once(
        json!({"base": {"seq": 0}, "updates": [{"put": {"slug": "temp", "kind": "Summary"}}]}),
    );
    let made = tusk.call(&key, "commit", page.clone()).await;
    assert_eq!(tusk.call(&key, "commit", page.clone()).await, made);
    made.expect("page");
    done(json!({"revoke_grant": {"principal_id": account, "grant_id": granted}})).await;
    // Not even the answer to an old request is left.
    let refused = tusk.call(&key, "commit", page.clone()).await;
    assert_eq!(kind(refused), ErrorKind::PermissionDenied);

    done(grant).await;
    let second = text(&done(issue).await["issued_credential"]);
    let first = json!({"principal_id": account, "credential_id": first["assigned_id"]});
    done(json!({ "revoke_credential": first })).await;
    let refused = tusk.call(&key, "commit", page.clone()).await;
    assert_eq!(kind(refused), ErrorKind::Unauthenticated);
    tusk.call(&second, "commit", page.clone())
        .await
        .expect("the other key");
    done(json!({ "disable_principal": account })).await;
    let refused = tusk.call(&second, "commit", page).await;
    assert_eq!(kind(refused), ErrorKind::Unauthenticated);
}

async fn definitions_are_retired<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) {
    let used = change(tusk, &cast.admin, json!({"retire_label": "confidential"})).await;
    assert_eq!(kind(used), ErrorKind::InvalidUpdate);
    for step in [
        json!({"define_label": "brief"}),
        json!({"retire_label": "brief"}),
        json!({"define_relation": {"name": "mentions", "from_kinds": ["Summary"],
            "to_kinds": ["Entity"], "strength": "weak"}}),
    ] {
        change(tusk, &cast.admin, step).await.expect("definition");
    }
    let page = |slug: &str| {
        json!([{"put": {"slug": slug, "kind": "Summary"}},
            {"add_relation": {"type": "mentions", "from": {"name": slug},
                "to": {"name": "northwind-energy"}}}])
    };
    write(tusk, &cast.writer, page("mention"))
        .await
        .expect("relation");
    let retire = json!({"retire_relation": "mentions"});
    change(tusk, &cast.admin, retire).await.expect("retire");
    let late = write(tusk, &cast.writer, page("late-mention")).await;
    assert_eq!(kind(late), ErrorKind::NotFound);
}

async fn an_upload_is_misstated<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) {
    let session = open_session(tusk, &cast.writer).await;
    let bytes = b"bytes that someone described wrongly";
    let wrong = tusk
        .put_blob(&cast.writer, &session, (bytes, bytes.len() + 1), bytes)
        .await;
    assert_eq!(kind(wrong), ErrorKind::InvalidUpdate);
    tusk.upload(&cast.editor, &open_session(tusk, &cast.editor).await, bytes)
        .await;
}

async fn history_follows_the_links<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) {
    let link = |to: &str| {
        json!([{"add_relation": {"type": "works_with", "from": {"name": "alpha"},
            "to": {"name": to}}}])
    };
    let pages = json!([
        {"put": {"slug": "alpha", "kind": "Entity"}},
        {"put": {"slug": "beta", "kind": "Entity"}},
        {"put": {"slug": "gamma", "kind": "Entity", "access_label": "confidential"}}
    ]);
    let mut made = Vec::new();
    for updates in [pages, link("beta"), link("gamma")] {
        let commit = write(tusk, &cast.writer, updates).await.expect("commit");
        made.insert(0, commit["commit"].clone());
    }
    // The guest does not learn that there is a link to a page it cannot see.
    for (key, expected) in [(&cast.reader, &made[..]), (&cast.guest, &made[1..])] {
        let request = json!({"entry": {"name": "alpha"}});
        let page = tusk.call(key, "history", request).await.expect("history");
        let commits = page["commits"].as_array().expect("commits").iter();
        let commits: Vec<_> = commits.map(|found| found["commit"].clone()).collect();
        assert_eq!(commits, expected);
    }
}

/// Someone who may read confidential entities does not see other confidential pages.
async fn a_grant_opens_one_kind_with_one_label<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) {
    let page = |slug: &str, kind: &str, label: &str| json!({"put": {"slug": slug, "kind": kind, "access_label": label, "properties": {"part": "deal"}}});
    let pages = json!([
        page("deal-entity", "Entity", "default"),
        page("deal-secret-entity", "Entity", "confidential"),
        page("deal-secret-summary", "Summary", "confidential"),
        page("deal-summary", "Summary", "default")
    ]);
    write(tusk, &cast.writer, pages).await.expect("pages");
    let done = async |request: Value| {
        change(tusk, &cast.admin, request)
            .await
            .expect("administration")
    };
    let made = done(json!({"create_principal": {"display_name": "Analyst"}})).await;
    let account = made["assigned_id"].clone();
    for (kind, label) in [("Summary", None), ("Entity", Some("confidential"))] {
        done(
            json!({"grant": {"principal_id": account, "permission": "read", "kind": kind,
            "access_label": label}}),
        )
        .await;
    }
    let key = done(json!({"issue_credential": {"principal_id": account,
        "permissions": [{"permission": "read"}], "expires_at": EXPIRES}}));
    let key = text(&key.await["issued_credential"]);
    let deal = json!({"filter": {"namespace": "property", "name": "part", "value": "deal"}});
    let found = tusk.call(&key, "query", json!({ "steps": [deal] })).await;
    let found = found.expect("query");
    let entries = found["entries"].as_array().expect("entries").iter();
    let slugs: Vec<_> = entries.map(|entry| text(&entry["slug"])).collect();
    assert_eq!(slugs, ["deal-secret-entity", "deal-summary"]);
}

async fn a_page_moves_to_a_closed_kind<M: Metadata>(tusk: &Deployment<M>, cast: &Cast) {
    let define = json!({"define_kind": {"kind": "Record", "schema": {"type": "object"},
        "mode": "enforce"}});
    change(tusk, &cast.admin, define).await.expect("kind");
    let page = json!([{"put": {"slug": "plan", "kind": "Summary", "body": "Hire ten people."}}]);
    let made = write(tusk, &cast.writer, page).await.expect("page");
    let id = &made["entries"]["plan"];
    let then = json!({"entry": {"entry_id": id}, "parts": ["body"], "options": {"at": {"id": made["commit"]["id"]}}});
    let open = tusk.call(&cast.guest, "read", then.clone()).await;
    open.expect("open to all so far");
    let moved = json!([{"put": {"entry_id": id, "kind": "Record", "body": "Hire ten people."}}]);
    write(tusk, &cast.writer, moved).await.expect("move");
    // The guest has no grant on the new kind, so the old version is closed too.
    let closed = tusk.call(&cast.guest, "read", then.clone()).await;
    assert_eq!(kind(closed), ErrorKind::NotFound);
    let read = tusk.call(&cast.reader, "read", then).await;
    assert_eq!(read.expect("reader")["kind"], "Summary");
}

/// The operator helps one tenant back in and gives the name of another away.
pub async fn the_operator_steps_in<M: Metadata>(
    tusk: &Deployment<M>,
    (operator, tenant): (&str, &str),
    other: &str,
) {
    let manage = async |action: Value| {
        let made = tusk.call(operator, "manage_tenant", once(action)).await;
        made.expect("operator")
    };
    let issue = json!({"tenant_id": tenant, "admin_key_expires_at": EXPIRES});
    let made = manage(json!({ "issue_admin_key": issue })).await;
    let label = json!({"define_label": "reopened"});
    change(tusk, &text(&made["admin_key"]), label)
        .await
        .expect("a new administrator");

    let made = manage(json!({ "delete": other })).await;
    assert_eq!(made["state"], "deleting");
    let create = json!({"create": {"name": "other", "admin_key_expires_at": EXPIRES}});
    assert_ne!(manage(create).await["tenant_id"], other);
}
