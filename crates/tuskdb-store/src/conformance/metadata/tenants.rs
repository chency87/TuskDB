//! Two tenants in one store reuse the same entry IDs, names, commit positions, commit
//! IDs, idempotency keys and consumer names. Every read sees only its own tenant.

use std::sync::Arc;
use std::time::Duration;

use tuskdb_common::clock::Clock;
use tuskdb_common::model::{BlobKey, Caller, ConflictKey, Deadline, Name, Seq, Snapshot, TenantId};
use tuskdb_common::query::{EntryQuery, Selection};
use uuid::Uuid;

use crate::feed::{ChangeEvent, ConsumerName, CursorStore};
use crate::model::{
    CatalogVersion, Entry, EntryRef, PageRequest, Row, RowChange, StoredOutcome, Tenant,
    TenantState, VersionedRow,
};
use crate::traits::{CommitTx, Read, StoreError};

use super::{
    AUTHOR, CREDENTIAL, PAGE, Provider, SOURCE, access, at, caller, catalog, direct, name, page,
    put, record, register, setup,
};

const LEFT: TenantId = TenantId(Uuid::from_u128(21));
const RIGHT: TenantId = TenantId(Uuid::from_u128(22));

pub(super) fn member(tenant: TenantId) -> Caller {
    Caller { tenant, ..caller() }
}

// The same entry and slug in both tenants, told apart by a property.
fn marked(tenant: TenantId) -> Entry {
    let mut entry = Entry {
        body: None,
        blocks: vec![],
        ..page(0)
    };
    entry
        .properties
        .insert("tenant".to_owned(), tenant.0.to_string().into());
    entry
}

fn outcome(tenant: TenantId, n: u64) -> StoredOutcome {
    let mut outcome = record(n).outcome;
    outcome.request_hash = [tenant.0.as_bytes()[15]; 32];
    outcome
}

pub(super) fn event(tenant: TenantId, n: u64) -> ChangeEvent {
    ChangeEvent {
        tenant,
        at: at(n),
        payload: tenant.0.as_bytes().as_slice().into(),
    }
}

pub(super) async fn commit(
    store: &impl Provider,
    tenant: TenantId,
    n: u64,
    changes: &[RowChange],
    d: Deadline,
) {
    commit_blobs(store, tenant, n, (changes, &[]), d).await;
}

/// Commit rows that name `blobs`, which must be held.
pub(super) async fn commit_blobs(
    store: &impl Provider,
    tenant: TenantId,
    n: u64,
    (changes, blobs): (&[RowChange], &[BlobKey]),
    d: Deadline,
) {
    if n == 1 {
        register(store, tenant, d).await;
    }
    let mut tx = store.begin(tenant, d).await.expect("begin");
    assert_eq!(tx.lock_head().await, Ok(Seq(n - 1)));
    tx.reserve_blobs(blobs).await.expect("reserve blobs");
    let mut record = record(n);
    record.outcome = outcome(tenant, n);
    tx.put_commit(&record).await.expect("stage history");
    tx.write(Seq(n), changes).await.expect("stage rows");
    tx.append_outbox(&event(tenant, n))
        .await
        .expect("stage event");
    tx.advance_head(Seq(n)).await.expect("advance");
    tx.commit().await.expect("publish");
}

pub(super) fn first<K>() -> PageRequest<K> {
    PageRequest {
        after: None,
        limit: 10,
    }
}

/// Write overlapping history to two tenants of one fresh store and check that each
/// read path returns only the rows of the requested tenant.
///
/// # Panics
/// Panics if a read returns another tenant's rows or a write collides across tenants.
pub async fn check_tenants(store: &impl Provider, clock: &impl Clock) {
    let d = super::deadline(clock);
    let only = || Name::new("left-only").expect("valid name");
    for tenant in [LEFT, RIGHT] {
        commit(store, tenant, 1, &setup(), d).await;
        commit(store, tenant, 2, &[put(Row::Entry(marked(tenant)))], d).await;
    }
    let left = [put(Row::Entry(marked(LEFT))), put(Row::Alias(only(), PAGE))];
    commit(store, LEFT, 3, &left, d).await;
    let session = store
        .open_session(&member(LEFT), Duration::from_secs(60), d)
        .await
        .expect("left session");
    assert_eq!(
        store.session(&member(RIGHT), session.id, d).await,
        Err(StoreError::SessionExpired)
    );
    let consumer = ConsumerName(name("index"));
    for (tenant, position) in [(LEFT, 3), (RIGHT, 1)] {
        assert_eq!(
            store
                .acknowledge(tenant, AUTHOR, &consumer, at(position), d)
                .await,
            Ok(at(position))
        );
    }

    for (tenant, head) in [(LEFT, 3), (RIGHT, 2)] {
        let user = member(tenant);
        let snapshot = Snapshot {
            tenant,
            base: Seq(head),
            own: vec![],
        };
        let read = Read {
            caller: &user,
            snapshot: &snapshot,
        };
        let current = |row: Row| VersionedRow {
            at: at(head),
            row: Arc::new(row),
            redacted: false,
        };
        let entry = current(Row::Entry(marked(tenant)));
        assert_eq!(store.applied_head(tenant, d).await, Ok(Some(at(head))));
        assert_eq!(
            store.prior_outcome(tenant, &record(2).outcome.key, d).await,
            Ok(Some(outcome(tenant, 2)))
        );
        assert_eq!(store.entry(read, PAGE, d).await, Ok(Some(entry.clone())));
        let slug = EntryRef::Name(name("northwind"));
        assert_eq!(store.resolve(read, &slug, d).await, Ok(Some(direct(PAGE))));
        let exclusive = store.resolve(read, &EntryRef::Name(only()), d).await;
        assert_eq!(exclusive, Ok((tenant == LEFT).then(|| direct(PAGE))));
        let query = EntryQuery::new(
            vec![],
            Selection::Entries {
                member_slug: Some("northwind"),
                descending: false,
            },
        )
        .expect("slug query");
        let selected = store.run(read, &query, first(), d).await.expect("run");
        assert_eq!(selected.items, std::slice::from_ref(&entry));
        let mut rows = vec![entry];
        if tenant == LEFT {
            rows.push(current(Row::Alias(only(), PAGE)));
        }
        let export = store.export(read, first(), d).await.expect("export");
        assert_eq!(export.items, rows);
        let history = store
            .entry_history(read, PAGE, first(), d)
            .await
            .expect("history");
        let positions = (2..=head).rev().map(at).collect::<Vec<_>>();
        assert_eq!(history.items, positions);
        let events = (1..=head).map(|n| event(tenant, n)).collect::<Vec<_>>();
        assert_eq!(store.read(tenant, Seq(1), 10, d).await, Ok(events));
        let acknowledged = if tenant == LEFT { 3 } else { 1 };
        assert_eq!(
            CursorStore::get(store, tenant, AUTHOR, &consumer, d).await,
            Ok(Some(at(acknowledged)))
        );

        let mut tx = store.begin(tenant, d).await.expect("begin");
        assert_eq!(tx.lock_head().await, Ok(Seq(head)));
        let key = ConflictKey::Entry(PAGE);
        assert_eq!(
            tx.changed_after(std::slice::from_ref(&key), Seq(0), &[])
                .await,
            Ok(vec![(key, Seq(head))])
        );
        assert_eq!(
            tx.name_owner(&only()).await,
            Ok((tenant == LEFT).then_some(PAGE))
        );
    }
    let absent = TenantId(Uuid::from_u128(23));
    assert_eq!(store.applied_head(absent, d).await, Ok(None));
}

/// A tenant that is not active is closed to every caller, and nothing else changes.
pub(super) async fn lifecycle(store: &impl Provider, d: Deadline) {
    const MANAGED: TenantId = TenantId(Uuid::from_u128(36));
    commit(store, MANAGED, 1, &setup(), d).await;
    commit(store, MANAGED, 2, &[put(Row::Entry(marked(MANAGED)))], d).await;
    let snapshot = Snapshot {
        tenant: MANAGED,
        base: Seq(2),
        own: vec![],
    };
    let read = Read {
        snapshot: &snapshot,
        caller: &member(MANAGED),
    };
    let mut lease = None;
    for state in [
        TenantState::Active,
        TenantState::Suspended,
        TenantState::Active,
        TenantState::Deleting,
    ] {
        let open = state == TenantState::Active;
        let tenant = Tenant {
            name: name("managed"),
            state,
        };
        let mut tx = store.begin(TenantId::OPERATOR, d).await.expect("begin");
        let next = tx.lock_head().await.expect("operator head").0 + 1;
        let mut record = record(next);
        record.catalog = tx.catalog_version().await.expect("catalog");
        tx.put_commit(&record).await.expect("stage history");
        let change = RowChange::Tenant(MANAGED, tenant.clone());
        tx.write(Seq(next), &[change]).await.expect("stage tenant");
        let event = event(TenantId::OPERATOR, next);
        tx.append_outbox(&event).await.expect("stage event");
        tx.advance_head(Seq(next)).await.expect("advance");
        tx.commit().await.expect("publish");

        let mut tx = store.begin(TenantId::OPERATOR, d).await.expect("begin");
        tx.lock_head().await.expect("operator head");
        assert_eq!(tx.tenant(MANAGED).await, Ok(Some(tenant.clone())));
        // Another tenant can take the name of one that is being deleted.
        let named = (state != TenantState::Deleting).then_some(MANAGED);
        assert_eq!(tx.tenant_named(&name("managed")).await, Ok(named));
        // The name it had before is free.
        let former = name(&MANAGED.0.to_string());
        assert_eq!(tx.tenant_named(&former).await, Ok(None));
        drop(tx);

        let row = store.access(MANAGED, AUTHOR, CREDENTIAL, d).await;
        assert_eq!(row, Ok(open.then(access)));
        let hour = Duration::from_secs(3_600);
        let opened = store.open_session(read.caller, hour, d).await;
        assert_eq!(
            opened.as_ref().err(),
            (!open).then_some(&StoreError::Denied)
        );
        lease = lease.or(opened.ok());
        let id = lease
            .as_ref()
            .expect("opened while the tenant was active")
            .id;
        let moved = store.refresh_session(read.caller, id, d).await;
        assert_eq!(moved.err(), (!open).then_some(StoreError::Denied));
        let entry = store.entry(read, PAGE, d).await;
        assert_eq!(entry.map(|entry| entry.is_some()).unwrap_or(false), open);
        let mut tx = store.begin(MANAGED, d).await.expect("begin");
        assert_eq!(tx.lock_head().await, Ok(Seq(2)));
        let row = tx.access(AUTHOR, Some(CREDENTIAL)).await;
        assert_eq!(row, Ok(open.then(access)));
        assert_eq!(tx.listed().await, Ok(Some(tenant)));
        assert_eq!(tx.label_used(&name("public")).await, Ok(true));
        assert_eq!(tx.label_used(&name("restricted")).await, Ok(false));
    }
}

/// The kind an entry has now decides who reads any of its versions.
pub(super) async fn current_kind(store: &impl Provider, d: Deadline) {
    const MOVED: TenantId = TenantId(Uuid::from_u128(46));
    let page = marked(MOVED);
    let secret = Entry {
        kind: name("Secret"),
        ..page.clone()
    };
    let kinds = [page.clone(), secret, page].map(|entry| put(Row::Entry(entry)));
    commit(store, MOVED, 1, &setup(), d).await;
    for (n, change) in (2..).zip(kinds) {
        commit(store, MOVED, n, &[change], d).await;
        for base in 2..=n {
            let snapshot = Snapshot {
                tenant: MOVED,
                base: Seq(base),
                own: vec![],
            };
            let read = Read {
                snapshot: &snapshot,
                caller: &member(MOVED),
            };
            let found = store.entry(read, PAGE, d).await.expect("read");
            assert_eq!(found.is_some(), n != 3, "version {base} at {n}");
        }
    }
}

/// Positions and versions sort as numbers. As text, 9 would come after 10.
pub(super) async fn positions_are_numbers(store: &impl Provider, d: Deadline) {
    const COUNTED: TenantId = TenantId(Uuid::from_u128(37));
    let caller = member(COUNTED);
    commit(store, COUNTED, 1, &setup(), d).await;
    let lease = Duration::from_secs(60);
    let session = store
        .open_session(&caller, lease, d)
        .await
        .expect("session");
    let early = Entry {
        id: SOURCE,
        slug: name("early"),
        ..marked(COUNTED)
    };
    for n in 2..=12 {
        let mut next = catalog();
        next.version = CatalogVersion(n);
        let mut tx = store.begin(COUNTED, d).await.expect("begin");
        assert_eq!(tx.lock_head().await, Ok(Seq(n - 1)));
        tx.lock_session(&caller, session.id).await.expect("session");
        let mut record = record(n);
        record.catalog = tx.catalog_version().await.expect("catalog version");
        assert_eq!(record.catalog, CatalogVersion(n - 1));
        record.session = Some(session.id);
        record.base = session.base;
        record.seen_own = (2..n).map(Seq).collect();
        tx.put_commit(&record).await.expect("stage history");
        let mut changes = vec![
            RowChange::Catalog(Arc::new(next)),
            put(Row::Entry(marked(COUNTED))),
        ];
        if n <= 8 {
            changes.push(put(Row::Entry(early.clone())));
        }
        tx.write(Seq(n), &changes).await.expect("stage rows");
        let event = event(COUNTED, n);
        tx.append_outbox(&event).await.expect("stage event");
        tx.advance_head(Seq(n)).await.expect("advance");
        tx.commit().await.expect("publish");
    }
    let latest = store.catalog(COUNTED, d).await.expect("catalog");
    assert_eq!(latest.version, CatalogVersion(12));
    let own = store.own_commits(COUNTED, session.id, Seq(1), d).await;
    assert_eq!(own, Ok((2..=12).map(Seq).collect()));
    // Commits 4 to 9 lie between the own ones, but this reader has not seen them.
    let seen = Snapshot {
        tenant: COUNTED,
        base: Seq(1),
        own: vec![Seq(3), Seq(10)],
    };
    let read = Read {
        snapshot: &seen,
        caller: &caller,
    };
    for (id, newest) in [(PAGE, 10), (SOURCE, 3)] {
        let found = store.entry(read, id, d).await.expect("read");
        assert_eq!(found.map(|row| row.at), Some(at(newest)));
    }
    store.prune(COUNTED, Seq(3), d).await.expect("prune");
    assert_eq!(store.oldest_retained(COUNTED, d).await, Ok(Seq(3)));
    let mut tx = store.begin(COUNTED, d).await.expect("begin");
    tx.lock_head().await.expect("head");
    let key = ConflictKey::Entry(PAGE);
    let changed = tx
        .changed_after(std::slice::from_ref(&key), Seq(1), &[])
        .await;
    assert_eq!(changed, Ok(vec![(key, Seq(12))]));
}
