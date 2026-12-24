//! Sources, revisions and representations are written once. Erasing a source releases its
//! bytes, and the text made from them once no other source holds the same bytes.

use std::time::SystemTime;

use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    BlobKey, Deadline, EntryId, Origin, RepresentationId, Seq, Snapshot, TenantId, UploadId,
};
use uuid::Uuid;

use crate::model::{
    PageRequest, Representation, RepresentationKey, Revision, Row, RowChange, RowKey, Source, Texts,
};
use crate::traits::{CommitTx, Read, StoreError};

use super::source as entry;
use super::tenants::{commit_blobs, member};
use super::{
    AUTHOR, FORMER, HOUR, PAGE, Provider, SOURCE, deadline, former, name, put, record, setup,
};

const CAPTURING: TenantId = TenantId(Uuid::from_u128(33));
const RAW: BlobKey = blob(1);
const TEXT: BlobKey = blob(2);
const LAYOUT: BlobKey = blob(3);
const BLOBS: [BlobKey; 3] = [RAW, TEXT, LAYOUT];

const fn blob(byte: u8) -> BlobKey {
    BlobKey {
        tenant: CAPTURING,
        sha256: [byte; 32],
    }
}

fn at(origin: &str) -> Origin {
    Origin::new(origin).expect("fixture origin")
}

fn origin(entry: EntryId, origin: &str) -> RowChange {
    let origin = at(origin);
    put(Row::Source(Source { entry, origin }))
}

fn revision(source: EntryId, number: u64) -> Revision {
    Revision {
        source,
        number,
        blob: RAW,
        media_type: "application/pdf".to_owned(),
        size: 8,
        captured: SystemTime::UNIX_EPOCH,
        captured_by: AUTHOR,
    }
}

fn captured(source: EntryId, number: u64) -> RowChange {
    put(Row::Revision(revision(source, number)))
}

fn text() -> Representation {
    Representation {
        id: RepresentationId(Uuid::from_u128(41)),
        key: RepresentationKey {
            input: RAW.sha256,
            producer: name("pdf/text"),
            version: name("3"),
            config: name("7e1c"),
        },
        text: TEXT,
        layout: Some(LAYOUT),
        extracted: [("title".to_owned(), "Roadmap".into())].into(),
    }
}

fn inserted(made: &Representation) -> RowChange {
    put(Row::Representation(made.clone()))
}

async fn locked(store: &impl Provider, head: u64, d: Deadline) -> impl CommitTx {
    let mut tx = store.begin(CAPTURING, d).await.expect("begin");
    assert_eq!(tx.lock_head().await, Ok(Seq(head)));
    tx
}

async fn commit(
    store: &impl Provider,
    n: u64,
    changes: &[RowChange],
    blobs: &[BlobKey],
    d: Deadline,
) {
    commit_blobs(store, CAPTURING, n, (changes, blobs), d).await;
}

/// Try a commit whose blobs are all reserved.
async fn refused(store: &impl Provider, n: u64, changes: &[RowChange], d: Deadline) {
    let mut tx = locked(store, n - 1, d).await;
    tx.reserve_blobs(&BLOBS).await.expect("reserve blobs");
    tx.put_commit(&record(n)).await.expect("stage history");
    let result = tx.write(Seq(n), changes).await;
    assert_eq!(result, Err(StoreError::Constraint), "{changes:?}");
}

/// Keys of the source, revision and representation rows a reader exports at a commit.
async fn exported(store: &impl Provider, base: u64, d: Deadline) -> Vec<RowKey> {
    let user = member(CAPTURING);
    let snapshot = Snapshot {
        tenant: CAPTURING,
        base: Seq(base),
        own: vec![],
    };
    let read = Read {
        caller: &user,
        snapshot: &snapshot,
    };
    let page = PageRequest {
        after: None,
        limit: 20,
    };
    let page = store.export(read, page, d).await.expect("export");
    let keys = page.items.iter().map(|row| row.row.key());
    keys.filter(|key| !matches!(key, RowKey::Entry(_)))
        .collect()
}

/// Representations of a revision that a reader finds at a commit, read page by page.
async fn readable(
    store: &impl Provider,
    base: u64,
    (source, number): (EntryId, u64),
    d: Deadline,
) -> Result<Option<Vec<Representation>>, StoreError> {
    let user = member(CAPTURING);
    let snapshot = Snapshot {
        tenant: CAPTURING,
        base: Seq(base),
        own: vec![],
    };
    let read = Read {
        caller: &user,
        snapshot: &snapshot,
    };
    let absent = RepresentationId(Uuid::from_u128(99));
    let mut found = Vec::new();
    let mut after = None;
    loop {
        let page = PageRequest { after, limit: 1 };
        let texts = Texts {
            source,
            revision: number,
            only: None,
        };
        let page = store.representations(read, texts, page, d).await?;
        let Some(page) = page else {
            return Ok(None);
        };
        // Each can be asked for by its ID, and no other ID finds one.
        for made in &page.items {
            for (id, expected) in [(made.id, vec![made.clone()]), (absent, vec![])] {
                let only = Texts {
                    only: Some(id),
                    ..texts
                };
                let first = PageRequest {
                    after: None,
                    limit: 1,
                };
                let named = store.representations(read, only, first, d).await?;
                let named = named.expect("the same revision");
                assert_eq!((named.items, named.next), (expected, None));
            }
        }
        found.extend(page.items);
        after = page.next;
        if after.is_none() {
            return Ok(Some(found));
        }
    }
}

async fn claim(store: &impl Provider, key: BlobKey, d: Deadline) -> bool {
    let claimed = store.claim_blob(key, HOUR, d).await;
    claimed.expect("claim")
}

pub(super) async fn check(store: &impl Provider, clock: &impl Clock) {
    let d = deadline(clock);
    for key in BLOBS {
        let held = store
            .hold_blobs(key.tenant, &[key], clock.wall_time(), d)
            .await;
        held.expect("record upload");
    }
    commit(store, 1, &setup(), &[], d).await;
    let report = put(Row::Entry(entry("report")));
    let capture = [report.clone(), origin(SOURCE, "a.pdf"), captured(SOURCE, 1)];

    // Rows that name a blob must reserve it.
    let mut tx = locked(store, 1, d).await;
    tx.put_commit(&record(2)).await.expect("stage history");
    assert_eq!(
        tx.write(Seq(2), &capture).await,
        Err(StoreError::MissingBlob)
    );
    drop(tx);
    for incomplete in [
        vec![origin(SOURCE, "a.pdf")],
        vec![report.clone(), captured(SOURCE, 1)],
        vec![report, origin(SOURCE, "a.pdf"), captured(SOURCE, 2)],
        // No source holds the raw bytes.
        vec![inserted(&text())],
    ] {
        refused(store, 2, &incomplete, d).await;
    }
    commit(store, 2, &capture, &[RAW], d).await;

    let mut tx = locked(store, 2, d).await;
    let found = tx.current(&[RowKey::Source(at("a.pdf"))]).await;
    assert!(matches!(found.expect("source by origin")[0].row.as_ref(),
        Row::Source(source) if source.entry == SOURCE));
    assert_eq!(
        tx.latest_revisions(&[FORMER, SOURCE]).await,
        Ok(vec![revision(SOURCE, 1)])
    );
    drop(tx);

    let other = put(Row::Entry(former()));
    for repeated in [
        vec![other.clone(), origin(FORMER, "a.pdf")],
        vec![origin(SOURCE, "b.pdf")],
        vec![captured(SOURCE, 1)],
        vec![captured(SOURCE, 3)],
        vec![RowChange::Delete(RowKey::Revision(SOURCE, 1))],
        vec![RowChange::Delete(RowKey::Source(at("a.pdf")))],
    ] {
        refused(store, 3, &repeated, d).await;
    }

    commit(store, 3, &[inserted(&text())], &[TEXT, LAYOUT], d).await;
    let mut tx = locked(store, 3, d).await;
    let key = RowKey::Representation(text().key);
    let found = tx.current(&[key]).await.expect("representation by key");
    assert_eq!(found[0].row.as_ref(), &Row::Representation(text()));
    drop(tx);
    let changed = Representation {
        layout: None,
        ..text()
    };
    let mut same_id = text();
    same_id.key.version = name("4");
    for repeated in [changed, same_id] {
        refused(store, 4, &[inserted(&repeated)], d).await;
    }

    // A second source with the same bytes shares the representation.
    let share = [other, origin(FORMER, "b.pdf"), captured(FORMER, 1)];
    commit(store, 4, &share, &[RAW], d).await;
    let shared = RowKey::Representation(text().key);
    let rows = |origin, source| [RowKey::Source(at(origin)), RowKey::Revision(source, 1)];
    let [a, b] = [rows("a.pdf", SOURCE), rows("b.pdf", FORMER)];
    let all = [
        a[0].clone(),
        b[0].clone(),
        a[1].clone(),
        b[1].clone(),
        shared.clone(),
    ];
    assert_eq!(exported(store, 4, d).await, all);

    // The text belongs to every revision with these bytes, from its own commit on.
    for (base, revision, expected) in [
        (2, (SOURCE, 1), Some(vec![])),
        (3, (SOURCE, 1), Some(vec![text()])),
        (4, (FORMER, 1), Some(vec![text()])),
        (3, (FORMER, 1), None),
        (4, (SOURCE, 2), None),
        (4, (PAGE, 1), None),
    ] {
        assert_eq!(readable(store, base, revision, d).await, Ok(expected));
    }

    commit(store, 5, &[RowChange::Erase(SOURCE)], &[], d).await;
    let left = [b[0].clone(), b[1].clone(), shared];
    for base in [4, 5] {
        assert_eq!(exported(store, base, d).await, left);
    }
    for key in BLOBS {
        assert!(!claim(store, key, d).await);
    }
    refused(store, 6, &[RowChange::Erase(SOURCE)], d).await;
    let gone = readable(store, 4, (SOURCE, 1), d).await;
    assert_eq!(gone, Ok(None));
    let kept = readable(store, 5, (FORMER, 1), d).await;
    assert_eq!(kept, Ok(Some(vec![text()])));
    let mut tx = locked(store, 5, d).await;
    assert_eq!(tx.erased(&[FORMER, SOURCE]).await, Ok(vec![SOURCE]));
    drop(tx);
    refused(store, 6, &[captured(SOURCE, 2)], d).await;

    commit(store, 6, &[RowChange::Erase(FORMER)], &[], d).await;
    assert!(exported(store, 4, d).await.is_empty());
    let mut tx = locked(store, 6, d).await;
    let key = RowKey::Representation(text().key);
    assert_eq!(tx.current(&[key]).await, Ok(vec![]));
    assert_eq!(tx.changes_of(Seq(3)).await, Ok(vec![]));
    // What was captured stays on record.
    assert_eq!(
        tx.latest_revisions(&[SOURCE, FORMER]).await,
        Ok(vec![revision(SOURCE, 1), revision(FORMER, 1)])
    );
    drop(tx);
    uploaded_again(store, clock, d).await;
}

// Every blob is retired here. The same bytes can come back until their deletion starts.
async fn uploaded_again(store: &impl Provider, clock: &impl Clock, d: Deadline) {
    let now = clock.wall_time();
    let hold = async |key: BlobKey| store.hold_blobs(key.tenant, &[key], now, d).await;

    // An upload that no commit uses lapses again.
    let later = [TEXT];
    let held = store.hold_blobs(TEXT.tenant, &later, now + HOUR, d).await;
    assert_eq!(held, Ok(()));
    assert!(!claim(store, TEXT, d).await);

    // A capture that uses the bytes makes them referenced again.
    assert_eq!(hold(RAW).await, Ok(()));
    let mut page = former();
    page.id = PAGE;
    page.slug = name("again");
    let changes = [
        put(Row::Entry(page)),
        origin(PAGE, "c.pdf"),
        captured(PAGE, 1),
    ];
    commit(store, 7, &changes, &[RAW], d).await;
    assert!(!claim(store, RAW, d).await);

    // Once deletion has started the bytes may be gone, so the upload has to wait.
    assert!(claim(store, LAYOUT, d).await);
    assert_eq!(hold(LAYOUT).await, Err(StoreError::MissingBlob));
    // The same bytes have one ID for as long as they are recorded, and only in their tenant.
    const NAMED: BlobKey = blob(4);
    let [first, second, third] = [1, 2, 3].map(|id| UploadId(Uuid::from_u128(id)));
    let upload = async |key: BlobKey, id| store.hold_upload(key, id, now, d).await;
    let elsewhere = BlobKey {
        tenant: TenantId(Uuid::from_u128(99)),
        ..NAMED
    };
    let find = async |tenant| store.uploads(tenant, &[first, second], d).await;
    assert_eq!(upload(NAMED, first).await, Ok(first));
    assert_eq!(upload(NAMED, second).await, Ok(first));
    assert_eq!(find(NAMED.tenant).await, Ok(vec![Some(NAMED), None]));
    assert_eq!(find(elsewhere.tenant).await, Ok(vec![None, None]));
    assert_eq!(upload(elsewhere, first).await, Ok(first));
    assert!(claim(store, NAMED, d).await);
    assert_eq!(upload(NAMED, second).await, Err(StoreError::MissingBlob));
    store.finish_delete(NAMED, d).await.expect("collected");
    assert_eq!(find(NAMED.tenant).await, Ok(vec![None, None]));
    assert_eq!(upload(NAMED, third).await, Ok(third));

    // Uploads are recorded together or not at all.
    let fresh = BlobKey {
        sha256: [99; 32],
        ..LAYOUT
    };
    let both = [fresh, LAYOUT];
    let held = store.hold_blobs(LAYOUT.tenant, &both, now, d).await;
    assert_eq!(held, Err(StoreError::MissingBlob));
    assert!(!claim(store, fresh, d).await);
}
