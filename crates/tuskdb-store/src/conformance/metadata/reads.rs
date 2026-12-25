use std::sync::Arc;

use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    BlockId, CommitRef, ConflictKey, CredentialId, Deadline, EntryId, PrincipalId, Seq, SessionId,
};
use tuskdb_common::query::{EntryQuery, Field, Scalar, Selection, Step, System};
use tuskdb_security::policy::{Access, IssuedCredential};
use uuid::Uuid;

use crate::feed::{ConsumerName, FeedError};
use crate::model::{EntryRef, PageRequest, Resolved, Row, RowChange, RowKey, VersionedRow};
use crate::traits::{CommitTx, Read, StoreError};

use super::{
    AUTHOR, BODY, CREDENTIAL, FORMER, HOUR, OTHER, PAGE, Provider, SOURCE, TENANT, access, at,
    caller, catalog, deadline, direct, event, former, locked, name, page, publish, put, record,
    snapshot, source, stage, uses, version,
};

pub(super) async fn snapshots(store: &impl Provider, session: SessionId, d: Deadline) {
    let user = caller();
    let mut overlay = snapshot(2);
    overlay.own = store
        .own_commits(TENANT, session, overlay.base, d)
        .await
        .expect("overlay");
    assert_eq!(overlay.own, [Seq(4)]);
    let base = Read {
        caller: &user,
        snapshot: &snapshot(2),
    };
    let own = Read {
        caller: &user,
        snapshot: &overlay,
    };
    let head = Read {
        caller: &user,
        snapshot: &snapshot(4),
    };
    assert_eq!(
        store.entry(base, PAGE, d).await,
        Ok(Some(version(2, page(0))))
    );
    assert_eq!(
        store.entry(own, PAGE, d).await,
        Ok(Some(version(4, page(4))))
    );
    assert_eq!(
        store.entry(own, SOURCE, d).await,
        Ok(Some(version(2, source("report"))))
    );
    assert_eq!(
        store.entry(head, SOURCE, d).await,
        Ok(Some(version(3, source("revised"))))
    );
    let alias = EntryRef::Name(name("latest"));
    assert_eq!(
        store.resolve(own, &alias, d).await,
        Ok(Some(direct(SOURCE)))
    );
    assert_eq!(store.resolve(head, &alias, d).await, Ok(None));
    overlay_queries(store, own, head, d).await;
    let [old, revised] = [version(2, source("report")), version(3, source("revised"))];
    listing(store, base, &[version(2, page(0)), old.clone()], d).await;
    listing(store, own, &[version(4, page(4)), old], d).await;
    listing(store, head, &[version(4, page(4)), revised], d).await;

    let mut forged = user.clone();
    forged.principal.id = PrincipalId(Uuid::from_u128(777));
    let denied = Read {
        caller: &forged,
        ..own
    };
    assert_eq!(store.entry(denied, PAGE, d).await, Err(StoreError::Denied));
}

/// List every entry one page at a time. Superseded slugs and aliases are not listed.
async fn listing(store: &impl Provider, read: Read<'_>, expected: &[VersionedRow], d: Deadline) {
    for descending in [false, true] {
        let selection = Selection::Entries {
            member_slug: None,
            descending,
        };
        let query = EntryQuery::new(vec![], selection).expect("plain listing");
        let mut rows = Vec::with_capacity(expected.len());
        let mut after = None;
        loop {
            let request = PageRequest { after, limit: 1 };
            let page = store
                .run(read, &query, request, d)
                .await
                .expect("one entry");
            rows.extend(page.items);
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        if descending {
            rows.reverse();
        }
        assert_eq!(rows, expected);
    }
}

async fn overlay_queries(store: &impl Provider, own: Read<'_>, head: Read<'_>, d: Deadline) {
    let one = |after| PageRequest { after, limit: 1 };
    let descending = Selection::Entries {
        member_slug: None,
        descending: true,
    };
    let list = EntryQuery::new(
        vec![
            Step::Filter(Field::Kind, Scalar::String("Page")),
            Step::Filter(Field::System(System::AccessLabel), Scalar::String("public")),
        ],
        descending.clone(),
    )
    .expect("descending entries");
    let start = store
        .run(own, &list, one(None), d)
        .await
        .expect("first slug");
    assert_eq!(start.items, [version(2, source("report"))]);
    assert_eq!(start.next, Some(name("report")));
    let rest = store
        .run(own, &list, one(start.next), d)
        .await
        .expect("second slug");
    assert_eq!(rest.items, [version(4, page(4))]);
    assert_eq!(rest.next, None);

    // The alias exists in the overlay but a different writer removed it at the head.
    let path = EntryQuery::new(
        vec![
            Step::Filter(Field::Outgoing("uses"), Scalar::String("latest")),
            Step::Follow(Field::Outgoing("uses")),
            Step::Follow(Field::Incoming("uses")),
        ],
        descending.clone(),
    )
    .expect("resolve alias then follow both directions");
    let own_rows = store
        .run(own, &path, one(None), d)
        .await
        .expect("overlay traversal");
    assert_eq!(own_rows.items, [version(4, page(4))]);
    assert!(
        store
            .run(head, &path, one(None), d)
            .await
            .expect("alias deleted")
            .items
            .is_empty()
    );

    // A text comparison must not match the boolean property of the same spelling.
    let typed = EntryQuery::new(
        vec![Step::Filter(
            Field::Property("active"),
            Scalar::String("true"),
        )],
        descending,
    )
    .expect("text filter");
    assert!(
        store
            .run(own, &typed, one(None), d)
            .await
            .expect("typed result")
            .items
            .is_empty()
    );
}

pub(super) async fn outbox(store: &impl Provider, d: Deadline) {
    assert_eq!(store.oldest_retained(TENANT, d).await, Ok(Seq(2)));
    assert_eq!(
        store.read(TENANT, Seq(1), 1, d).await,
        Err(FeedError::Truncated { oldest: Seq(2) })
    );
    assert_eq!(store.commit_id(TENANT, Seq(1), d).await, Ok(Some(at(1).id)));
    assert_eq!(
        store.read(TENANT, Seq(2), 2, d).await,
        Ok(vec![event(2), event(3)])
    );
    assert_eq!(store.read(TENANT, Seq(4), 2, d).await, Ok(vec![event(4)]));
    let consumer = ConsumerName(name("index"));
    assert_eq!(
        store.get(TENANT, AUTHOR, &consumer, d).await,
        Ok(Some(at(3)))
    );
}

pub(super) async fn cursors(store: &impl Provider, d: Deadline) {
    let consumer = ConsumerName(name("index"));
    let stranger = PrincipalId(Uuid::from_u128(11));
    assert_eq!(store.get(TENANT, stranger, &consumer, d).await, Ok(None));
    assert_eq!(store.get(OTHER, AUTHOR, &consumer, d).await, Ok(None));
    assert_eq!(
        store
            .get(TENANT, AUTHOR, &ConsumerName(name("backup")), d)
            .await,
        Ok(None)
    );
    assert_eq!(
        store.acknowledge(TENANT, AUTHOR, &consumer, at(1), d).await,
        Ok(at(3))
    );
    for seq in [Seq(2), Seq(4)] {
        let divergent = CommitRef { seq, id: at(1).id };
        assert_eq!(
            store
                .acknowledge(TENANT, AUTHOR, &consumer, divergent, d)
                .await,
            Err(FeedError::Truncated { oldest: Seq(2) })
        );
    }
    assert_eq!(
        store.get(TENANT, AUTHOR, &consumer, d).await,
        Ok(Some(at(3)))
    );
    assert_eq!(
        store.acknowledge(TENANT, AUTHOR, &consumer, at(4), d).await,
        Ok(at(4))
    );
}

fn first<K>(limit: usize) -> PageRequest<K> {
    PageRequest { after: None, limit }
}

pub(super) async fn pages(store: &impl Provider, d: Deadline) {
    let read = Read {
        caller: &caller(),
        snapshot: &snapshot(4),
    };
    let entries = store
        .export(read, first(2), d)
        .await
        .expect("first two rows");
    assert_eq!(
        entries.items,
        [version(4, page(4)), version(3, source("revised"))]
    );
    assert_eq!(entries.next, Some(RowKey::Entry(SOURCE)));
    let rest = PageRequest {
        after: entries.next,
        limit: 2,
    };
    let edges = store.export(read, rest, d).await.expect("remaining row");
    assert_eq!(edges.items.len(), 1);
    assert_eq!(edges.items[0].row.as_ref(), &Row::Relation(uses()));
    assert_eq!(edges.next, None);
    assert_eq!(
        store.export(read, first(0), d).await,
        Err(StoreError::InvalidQuery)
    );
    let query = EntryQuery::new(
        vec![
            Step::Filter(Field::Property("active"), Scalar::Boolean(true)),
            Step::Follow(Field::Outgoing("uses")),
        ],
        Selection::Entries {
            member_slug: None,
            descending: false,
        },
    )
    .expect("valid traversal");
    let result = store
        .run(read, &query, first(1), d)
        .await
        .expect("visible target");
    assert_eq!(result.items, [version(3, source("revised"))]);

    let newest = store
        .entry_history(read, PAGE, first(1), d)
        .await
        .expect("latest change");
    assert_eq!(newest.items, [at(4)]);
    let rest = PageRequest {
        after: newest.next,
        limit: 1,
    };
    let oldest = store
        .entry_history(read, PAGE, rest, d)
        .await
        .expect("original entry");
    assert_eq!(oldest.items, [at(2)]);
    assert_eq!(oldest.next, None);
}

/// Positions above the signed 64-bit range are valid input. Nothing follows them and
/// everything precedes them.
pub(super) async fn unrepresentable_positions(
    store: &impl Provider,
    session: SessionId,
    d: Deadline,
) {
    let last = Seq(u64::MAX);
    assert_eq!(
        store.own_commits(TENANT, session, last, d).await,
        Ok(vec![])
    );
    let read = Read {
        caller: &caller(),
        snapshot: &snapshot(4),
    };
    let request = PageRequest {
        after: Some(last),
        limit: 2,
    };
    let history = store
        .entry_history(read, PAGE, request, d)
        .await
        .expect("history before the largest position");
    assert_eq!(history.items, [at(4), at(2)]);
    assert_eq!(history.next, None);
    let mut overlay = snapshot(4);
    overlay.own = vec![last];
    let unknown = Read {
        caller: &caller(),
        snapshot: &overlay,
    };
    assert_eq!(
        store.entry(unknown, PAGE, d).await,
        Err(StoreError::NotFound)
    );
}

pub(super) async fn merged(store: &impl Provider, session: SessionId, d: Deadline) {
    let user = caller();
    let (older, before_merge, head) = (snapshot(3), snapshot(5), snapshot(6));
    let read = |snapshot| Read {
        caller: &user,
        snapshot,
    };
    assert_eq!(
        store.entry(read(&older), SOURCE, d).await,
        Ok(Some(version(3, source("revised"))))
    );
    assert_eq!(
        store.entry(read(&before_merge), FORMER, d).await,
        Ok(Some(version(5, former())))
    );
    let mut overlay = snapshot(2);
    overlay.own = store
        .own_commits(TENANT, session, overlay.base, d)
        .await
        .expect("overlay");
    assert_eq!(
        store.entry(read(&overlay), PAGE, d).await,
        Ok(Some(version(4, page(4))))
    );

    let rows = store
        .export(read(&head), first(2), d)
        .await
        .expect("first two rows");
    assert_eq!(
        rows.items,
        [version(4, page(4)), version(3, source("revised"))]
    );
    assert_eq!(rows.next, Some(RowKey::Entry(SOURCE)));
    let slug = EntryQuery::new(
        vec![],
        Selection::Entries {
            member_slug: Some("northwind"),
            descending: false,
        },
    )
    .expect("slug lookup");
    let found = store
        .run(read(&head), &slug, first(1), d)
        .await
        .expect("page by slug");
    assert_eq!(found.items, [version(4, page(4))]);
    assert_eq!(
        store.resolve(read(&head), &EntryRef::Id(FORMER), d).await,
        Ok(Some(Resolved {
            entry: PAGE,
            redirects: vec![FORMER],
        }))
    );
    let newest = store
        .entry_history(read(&head), PAGE, first(1), d)
        .await
        .expect("merge commit");
    assert_eq!(newest.items, [at(6)]);
    assert_eq!(newest.next, Some(Seq(6)));
}

async fn properties_preserve_citation_target(store: &impl Provider, d: Deadline) {
    let mut edited = page(4);
    edited.properties.insert("active".into(), false.into());
    let mut tx = locked(store, 4, d).await;
    tx.reserve_blobs(&[BODY]).await.expect("same body and map");
    stage(&mut tx, &record(5), &[put(Row::Entry(edited))]).await;
    tx.commit().await.expect("publish metadata change");

    let mut tx = locked(store, 5, d).await;
    let entry = ConflictKey::Entry(PAGE);
    let block = ConflictKey::Block(PAGE, BlockId(name("b7")));
    assert_eq!(
        tx.changed_after(&[entry.clone(), block], Seq(4), &[]).await,
        Ok(vec![(entry, Seq(5))])
    );
}

async fn merged_history(store: &impl Provider, d: Deadline) {
    let mut former = source("former");
    let id = EntryId(Uuid::from_u128(14));
    former.id = id;
    publish(store, 11, &[put(Row::Entry(former))], d).await;
    let merge = [
        RowChange::Delete(RowKey::Entry(id)),
        put(Row::Redirect(id, PAGE)),
    ];
    publish(store, 12, &merge, d).await;
    for (base, merged) in [(11, false), (12, true)] {
        let read = Read {
            caller: &caller(),
            snapshot: &snapshot(base),
        };
        let history = store
            .entry_history(read, PAGE, first(20), d)
            .await
            .expect("history");
        assert_eq!(history.items.contains(&at(11)), merged);
        assert_eq!(
            store
                .entry(read, id, d)
                .await
                .expect("former entry")
                .is_none(),
            merged
        );
        assert_eq!(
            store.resolve(read, &EntryRef::Id(id), d).await,
            Ok(Some(if merged {
                Resolved {
                    entry: PAGE,
                    redirects: vec![id],
                }
            } else {
                direct(id)
            }))
        );
    }
}

pub(super) async fn current_visibility(store: &impl Provider, clock: &impl Clock) {
    let d = deadline(clock);
    let old = Read {
        caller: &caller(),
        snapshot: &snapshot(2),
    };
    properties_preserve_citation_target(store, d).await;
    publish(store, 6, &[RowChange::Redact(PAGE, Seq(2))], d).await;
    let redacted = store
        .entry(old, PAGE, d)
        .await
        .expect("read redaction")
        .expect("audit row");
    assert!(redacted.redacted);
    let Row::Entry(entry) = redacted.row.as_ref() else {
        panic!("expected entry")
    };
    assert!(entry.body.is_none() && entry.blocks.is_empty() && entry.properties.is_empty());
    // Later versions still hold this same object.
    assert_eq!(store.claim_blob(BODY, HOUR, d).await, Ok(false));
    let remaining = [
        RowChange::Redact(PAGE, Seq(4)),
        RowChange::Redact(PAGE, Seq(5)),
    ];
    publish(store, 7, &remaining, d).await;
    assert_eq!(store.claim_blob(BODY, HOUR, d).await, Ok(true));

    let mut restricted = source("revised");
    restricted.label = name("restricted");
    publish(store, 8, &[put(Row::Entry(restricted))], d).await;
    assert_eq!(store.entry(old, SOURCE, d).await, Ok(None));
    let rows = store
        .export(old, first(10), d)
        .await
        .expect("historical export");
    assert_eq!(rows.items, [redacted]);
    publish(store, 9, &[put(Row::Entry(source("revised")))], d).await;
    assert_eq!(
        store.entry(old, SOURCE, d).await,
        Ok(Some(version(2, source("report"))))
    );
    publish(store, 10, &[RowChange::Erase(SOURCE)], d).await;
    assert_eq!(store.entry(old, SOURCE, d).await, Ok(None));

    merged_history(store, d).await;

    // Access changes without a new version of the definitions.
    let mut issued = IssuedCredential {
        scopes: caller().principal.scopes,
        expires: clock.wall_time() + HOUR,
        revoked: false,
        fingerprint: None,
    };
    let other = CredentialId(Uuid::from_u128(41));
    let save = |credential, issued: &IssuedCredential| {
        RowChange::Credential(AUTHOR, credential, Arc::new(issued.clone()))
    };
    publish(
        store,
        13,
        &[save(CREDENTIAL, &issued), save(other, &issued)],
        d,
    )
    .await;
    let with = |credential| Access {
        credential,
        ..access()
    };
    let found = store.access(TENANT, AUTHOR, CREDENTIAL, d).await;
    assert_eq!(found, Ok(Some(with(Some(issued.clone())))));
    assert!(store.entry(old, PAGE, d).await.is_ok());
    // One credential ends. The account and its other credential stay as they are.
    let valid = issued.clone();
    issued.revoked = true;
    publish(store, 14, &[save(CREDENTIAL, &issued)], d).await;
    assert_eq!(store.catalog(TENANT, d).await, Ok(Arc::new(catalog())));
    for (credential, expected) in [(CREDENTIAL, issued), (other, valid)] {
        let found = store.access(TENANT, AUTHOR, credential, d).await;
        assert_eq!(found, Ok(Some(with(Some(expected)))));
    }
    // Nobody finds a credential through another account.
    let mut tx = locked(store, 14, d).await;
    let stranger = PrincipalId(Uuid::from_u128(11));
    assert_eq!(tx.access(stranger, Some(other)).await, Ok(None));
    assert_eq!(tx.access(AUTHOR, None).await, Ok(Some(access())));
    drop(tx);
    assert_eq!(store.entry(old, PAGE, d).await, Err(StoreError::Denied));
}
