use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use tuskdb_common::clock::{Clock, Timeout};
use tuskdb_common::model::{
    BlobKey, BlockId, CommitRef, ConflictKey, CredentialId, Deadline, PrincipalId, Seq, SessionId,
};
use uuid::Uuid;

use crate::model::{CatalogVersion, Row, RowChange, RowKey};
use crate::traits::{CommitTx, StoreError};

use super::{
    AUTHOR, CREDENTIAL, HOUR, OTHER, PAGE, Provider, SOURCE, TENANT, caller, catalog, deadline,
    end, locked, name, noop, page, put, record, source, version,
};

pub(super) async fn competing_writers(store: &impl Provider, clock: &impl Clock) {
    let d = deadline(clock);
    assert_eq!(
        store.applied_head(TENANT, Deadline(clock.now())).await,
        Err(StoreError::Timeout(Timeout))
    );
    let mut winner = store.begin(OTHER, d).await.expect("second tenant");
    assert_eq!(winner.lock_head().await, Ok(Seq(0)));
    let mut retry = store.begin(OTHER, d).await.expect("competing retry");
    {
        // Poll once to establish contention without assuming task scheduling or sleeping.
        let mut waiting = pin!(retry.lock_head());
        assert!(waiting.as_mut().now_or_never().is_none());
        winner.save_outcome(noop()).await.expect("winner publishes");
        assert_eq!(waiting.await, Ok(Seq(0)));
    }
    assert_eq!(retry.prior_outcome(&noop().key).await, Ok(Some(noop())));
    assert_eq!(store.prior_outcome(TENANT, &noop().key, d).await, Ok(None));
}

pub(super) async fn retry_and_conflicts(store: &impl Provider, d: Deadline) {
    let mut tx = locked(store, 4, d).await;
    assert_eq!(
        tx.access(AUTHOR, Some(CREDENTIAL)).await,
        Ok(Some(super::access()))
    );
    let result = record(4).outcome;
    assert_eq!(
        tx.prior_outcome(&result.key).await,
        Ok(Some(result.clone()))
    );
    assert_eq!(tx.catalog().await, Ok(Arc::new(catalog())));
    assert_eq!(tx.name_owner(&name("report")).await, Ok(None));
    assert_eq!(tx.name_owner(&name("revised")).await, Ok(Some(SOURCE)));
    assert_eq!(
        tx.current(&[RowKey::Entry(PAGE)]).await,
        Ok(vec![version(4, page(4))])
    );
    assert_eq!(
        tx.changes_of(Seq(4)).await,
        Ok(vec![put(Row::Entry(page(4)))])
    );
    // Definitions, accounts and keys read back like rows do.
    assert_eq!(tx.changes_of(Seq(1)).await, Ok(super::setup().to_vec()));
    let stored = tx.record_of(Seq(4)).await.expect("record");
    assert_eq!(stored.outcome, record(4).outcome);
    assert_eq!(stored.catalog, CatalogVersion(1));
    for missing in [Seq(0), Seq(5)] {
        assert_eq!(tx.record_of(missing).await, Err(StoreError::NotFound));
    }
    let block = ConflictKey::Block(PAGE, BlockId(name("b7")));
    let renamed = ConflictKey::Name(name("report"));
    assert_eq!(
        tx.changed_after(std::slice::from_ref(&block), Seq(2), &[])
            .await,
        Ok(vec![(block.clone(), Seq(4))])
    );
    // Only own commits in the writer's snapshot are excluded.
    assert_eq!(
        tx.changed_after(&[block, renamed.clone()], Seq(2), &[Seq(4)])
            .await,
        Ok(vec![(renamed, Seq(3))])
    );

    let mut unchanged = noop();
    unchanged.key = result.key;
    let repeated = tx.save_outcome(unchanged).await;
    assert_eq!(repeated, Err(StoreError::Constraint));
    let mut duplicate = record(5);
    duplicate.outcome.key = noop().key;
    let repeated = end(locked(store, 4, d).await, duplicate, &[]).await;
    assert_eq!(repeated, Err(StoreError::Constraint));
}

pub(super) async fn leases(store: &impl Provider, id: SessionId, clock: &impl Clock) {
    let d = deadline(clock);
    let owner = caller();
    let mut stranger = caller();
    stranger.credential = CredentialId(Uuid::from_u128(12));
    assert_eq!(
        store.session(&stranger, id, d).await,
        Err(StoreError::Denied)
    );
    assert_eq!(
        store.close_session(&stranger, id, d).await,
        Err(StoreError::Denied)
    );
    let refreshed = store
        .refresh_session(&owner, id, d)
        .await
        .expect("refresh live session");
    assert_eq!(refreshed.base, Seq(4));
    assert_eq!(store.close_session(&owner, id, d).await, Ok(()));
    assert_eq!(store.close_session(&owner, id, d).await, Ok(()));
    assert_eq!(
        store.refresh_session(&owner, id, d).await,
        Err(StoreError::SessionExpired)
    );

    let unknown = SessionId(Uuid::from_u128(404));
    assert_eq!(store.close_session(&owner, unknown, d).await, Ok(()));

    let ttl = Duration::from_millis(2);
    let short = store.open_session(&owner, ttl, d).await.expect("new lease");
    clock.sleep_until(Deadline(clock.now() + ttl)).await;
    assert_eq!(
        store.session(&owner, short.id, d).await,
        Err(StoreError::SessionExpired)
    );
}

pub(super) async fn constraints(store: &impl Provider, d: Deadline) {
    let refused = async |record, changes: &[RowChange]| {
        let tx = locked(store, 4, d).await;
        end(tx, record, changes).await.expect_err("refused")
    };
    let mut skipped = record(6);
    skipped.base = Seq(4);
    assert_eq!(refused(skipped, &[]).await, StoreError::Constraint);
    let mut ahead = record(5);
    ahead.base = Seq(5);
    assert_eq!(refused(ahead, &[]).await, StoreError::Constraint);
    let mut reused = record(5);
    reused.outcome.commit = record(4)
        .outcome
        .commit
        .map(|at| CommitRef { seq: Seq(5), ..at });
    assert_eq!(refused(reused, &[]).await, StoreError::Constraint);
    // Own commits exist only within a session.
    let mut unowned = record(5);
    unowned.base = Seq(2);
    unowned.seen_own = vec![Seq(4)];
    assert_eq!(refused(unowned, &[]).await, StoreError::Constraint);

    // A body cannot be referenced unless its upload was recorded, in this tenant (I1).
    let body = page(4).body.expect("body");
    for missing in [
        BlobKey {
            sha256: [77; 32],
            ..body
        },
        BlobKey {
            tenant: OTHER,
            ..body
        },
    ] {
        let mut page = page(4);
        page.body = Some(missing);
        let error = refused(record(5), &[put(Row::Entry(page))]).await;
        assert_eq!(error, StoreError::MissingBlob);
    }

    let mut foreign = locked(store, 4, d).await;
    let mut stranger = caller();
    stranger.tenant = OTHER;
    assert_eq!(
        foreign
            .lock_session(&stranger, SessionId(Uuid::from_u128(99)))
            .await,
        Err(StoreError::Denied)
    );
    drop(foreign);

    // Idempotency keys are scoped by requester: the same name from another principal is free.
    let mut other = record(4).outcome.key;
    other.requester = PrincipalId(Uuid::from_u128(98));
    assert_eq!(store.prior_outcome(TENANT, &other, d).await, Ok(None));

    let mut next = catalog();
    next.version = CatalogVersion(2);
    let batches = [
        vec![
            RowChange::Catalog(Arc::new(next)),
            put(Row::Alias(name("northwind"), SOURCE)),
        ],
        vec![
            put(Row::Alias(name("draft"), PAGE)),
            put(Row::Entry(source("draft"))),
        ],
        vec![
            put(Row::Redirect(SOURCE, PAGE)),
            put(Row::Redirect(SOURCE, PAGE)),
        ],
        vec![
            RowChange::Account(AUTHOR, Arc::new(super::access().account)),
            RowChange::Account(AUTHOR, Arc::new(super::access().account)),
        ],
    ];
    for batch in batches {
        assert_eq!(refused(record(5), &batch).await, StoreError::Constraint);
    }
    assert_eq!(store.catalog(TENANT, d).await, Ok(Arc::new(catalog())));
    assert_eq!(
        store.prior_outcome(TENANT, &record(5).outcome.key, d).await,
        Ok(None)
    );
    assert_eq!(store.read(TENANT, Seq(5), 1, d).await, Ok(vec![]));
    let mut tx = locked(store, 4, d).await;
    assert_eq!(tx.name_owner(&name("draft")).await, Ok(None));
}

pub(super) async fn collection(store: &impl Provider, clock: &impl Clock) {
    let d = deadline(clock);
    let key = BlobKey {
        tenant: TENANT,
        sha256: [13; 32],
    };
    let now = clock.wall_time();
    store
        .hold_blobs(key.tenant, &[key], now, d)
        .await
        .expect("pending upload");
    assert_eq!(
        store.finish_delete(key, d).await,
        Err(StoreError::Constraint)
    );
    let tx = locked(store, 4, d).await;
    // A collector waits for a commit, which may be about to name the object.
    let pending = store.claim_blob(key, HOUR, d).now_or_never();
    assert!(pending.is_none() || pending == Some(Ok(false)));
    drop(tx);
    // A lapsed claim belongs to an abandoned deletion; the next collector takes it over.
    assert_eq!(store.claim_blob(key, Duration::ZERO, d).await, Ok(true));
    assert_eq!(store.claim_blob(key, HOUR, d).await, Ok(true));
    assert_eq!(store.claim_blob(key, HOUR, d).await, Ok(false));
    let mut claimed = page(4);
    claimed.body = Some(key);
    let tx = locked(store, 4, d).await;
    let late = end(tx, record(5), &[put(Row::Entry(claimed))]).await;
    assert_eq!(late, Err(StoreError::MissingBlob));
    store
        .finish_delete(key, d)
        .await
        .expect("complete physical deletion");
    assert_eq!(store.claim_blob(key, HOUR, d).await, Ok(false));
}

// The other tenant starts without a commit, only a retry outcome.
pub(super) async fn erase_versions(store: &impl Provider, clock: &impl Clock) {
    let d = deadline(clock);
    let body = BlobKey {
        tenant: OTHER,
        ..super::BODY
    };
    store
        .hold_blobs(body.tenant, &[body], clock.wall_time(), d)
        .await
        .expect("hold body");
    let mut document = page(0);
    document.body = Some(body);
    let changes = vec![
        RowChange::Catalog(Arc::new(catalog())),
        put(Row::Entry(document.clone())),
        put(Row::Entry(source("report"))),
    ];
    // Swap the live slugs and replace a version with the same blob in the very
    // transaction that scrubs the old reference. Its last release comes later.
    document.slug = name("report");
    let swap = vec![
        RowChange::Redact(PAGE, Seq(1)),
        put(Row::Entry(document)),
        put(Row::Entry(source("northwind"))),
    ];
    for (n, changes) in [(1, changes), (2, swap), (3, vec![RowChange::Erase(PAGE)])] {
        let mut tx = store.begin(OTHER, d).await.expect("begin");
        assert_eq!(tx.lock_head().await, Ok(Seq(n - 1)));
        if n == 3 {
            assert_eq!(tx.name_owner(&name("northwind")).await, Ok(Some(SOURCE)));
            assert_eq!(tx.name_owner(&name("report")).await, Ok(Some(PAGE)));
        }
        end(tx, record(n), &changes).await.expect("publish");
        assert_eq!(store.claim_blob(body, HOUR, d).await, Ok(n == 3));
    }
    let mut tx = store
        .begin(OTHER, d)
        .await
        .expect("inspect scrubbed history");
    assert_eq!(tx.lock_head().await, Ok(Seq(3)));
    let original = tx.changes_of(Seq(1)).await.expect("original changes");
    assert_eq!(original.len(), 3);
    assert!(matches!(&original[1], RowChange::Put(row)
        if matches!(row.as_ref(), Row::Entry(entry) if entry.body.is_none())));
}
