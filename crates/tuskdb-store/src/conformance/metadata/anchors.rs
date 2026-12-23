//! Anchors point at passages and never move. Comparisons that are still missing are found
//! by a query over what is stored, and each result is recorded once.

use std::time::SystemTime;

use serde_json::{Value, json};
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    AnchorId, BlobKey, BlockId, Deadline, EntryId, RepresentationId, Seq, Snapshot, TenantId,
};
use uuid::Uuid;

use crate::model::{
    Anchor, AnchorInput, AnchorScope, Citation, CitationState, Comparison, ComparisonKey,
    MatchStatus, PageRequest, Representation, RepresentationKey, Revision, Row, RowChange, RowKey,
};
use crate::traits::{CommitTx, Read, StoreError};

use super::tenants::{commit, commit_blobs, member};
use super::{AUTHOR, PAGE, Provider, SOURCE, deadline, evidence, name, put, record, setup, source};

const ANCHORING: TenantId = TenantId(Uuid::from_u128(34));
// More than one page of an erasure.
const ANCHORS: u128 = 40;
const RAW: BlobKey = blob(2);
const TEXT: BlobKey = blob(3);

const fn blob(byte: u8) -> BlobKey {
    BlobKey {
        tenant: ANCHORING,
        sha256: [byte; 32],
    }
}

/// An anchor in the first revision, whose text is representation 1.
fn anchor(id: u128) -> Anchor {
    Anchor {
        id: AnchorId(Uuid::from_u128(id)),
        source: SOURCE,
        revision: 1,
        representation: Some(RepresentationId(Uuid::from_u128(1))),
        matcher: name("1"),
        selectors: json!([{"exact": format!("quote {id}")}]),
        quote_hash: Some([1; 32]),
    }
}

/// Comparison of an anchor with the second revision, whose text is representation 2.
fn key(id: u128) -> ComparisonKey {
    ComparisonKey {
        source: SOURCE,
        anchor: AnchorId(Uuid::from_u128(id)),
        revision: 2,
        representation: RepresentationId(Uuid::from_u128(2)),
        matcher: name("1"),
    }
}

fn result(key: ComparisonKey) -> RowChange {
    put(Row::Comparison(Comparison {
        key,
        status: MatchStatus::Fuzzy,
        candidates: vec![json!({"exact": "500 Wh/kg", "score": 0.8})],
    }))
}

fn cite(anchor: u128, source: EntryId) -> RowChange {
    put(Row::Citation(Citation {
        entry: PAGE,
        block: BlockId(name("b7")),
        anchor: AnchorId(Uuid::from_u128(anchor)),
        source,
        text_hash: [7; 32],
        state: CitationState::Current,
    }))
}

/// Collect every page of missing comparisons as anchor numbers.
async fn missing(
    store: &impl Provider,
    base: u64,
    scope: &AnchorScope,
    matcher: &str,
    d: Deadline,
) -> Vec<u128> {
    let user = member(ANCHORING);
    let snapshot = Snapshot {
        tenant: ANCHORING,
        base: Seq(base),
        own: vec![],
    };
    let read = Read {
        caller: &user,
        snapshot: &snapshot,
    };
    let matcher = name(matcher);
    let (mut found, mut after) = (Vec::new(), None);
    loop {
        let request = PageRequest { after, limit: 7 };
        let page = store.anchor_inputs(read, scope, &matcher, request, d).await;
        let page = page.expect("missing comparisons");
        for AnchorInput {
            key: made,
            selectors,
        } in page.items
        {
            let id = made.anchor.0.as_u128();
            let expected = ComparisonKey {
                matcher: matcher.clone(),
                ..key(id)
            };
            assert_eq!((made, selectors), (expected, anchor(id).selectors));
            found.push(id);
        }
        after = page.next;
        if after.is_none() {
            return found;
        }
    }
}

async fn refused(store: &impl Provider, n: u64, change: RowChange, d: Deadline) {
    let mut tx = store.begin(ANCHORING, d).await.expect("begin");
    assert_eq!(tx.lock_head().await, Ok(Seq(n - 1)));
    tx.put_commit(&record(n)).await.expect("stage history");
    let result = tx.write(Seq(n), std::slice::from_ref(&change)).await;
    assert_eq!(result, Err(StoreError::Constraint), "{change:?}");
}

pub(super) async fn check(store: &impl Provider, clock: &impl Clock) {
    use AnchorScope::{All, Anchor as One, Representation as Text, Revision as Later};

    let d = deadline(clock);
    let (first, blobs) = evidence(ANCHORING, SOURCE, 1);
    for key in blobs.into_iter().chain([RAW, TEXT]) {
        let held = store
            .hold_blobs(key.tenant, &[key], clock.wall_time(), d)
            .await;
        held.expect("record upload");
    }
    let mut page = source("northwind");
    page.id = PAGE;
    let entries = [page, source("report")].map(|entry| put(Row::Entry(entry)));
    // The evidence brings its own anchor, numbered 1. These replace it.
    let ids = 100..100 + ANCHORS;
    let anchors = ids.clone().map(|id| put(Row::Anchor(anchor(id))));
    let changes = entries
        .into_iter()
        .chain(first.into_iter().take(3))
        .chain(anchors);
    let changes = changes.collect::<Vec<_>>();
    commit(store, ANCHORING, 1, &setup(), d).await;
    commit_blobs(store, ANCHORING, 2, (&changes, &blobs), d).await;

    // A later revision alone leaves nothing to compare. Its text does.
    let revision = put(Row::Revision(Revision {
        source: SOURCE,
        number: 2,
        blob: RAW,
        media_type: "text/plain".to_owned(),
        size: 8,
        captured: SystemTime::UNIX_EPOCH,
        captured_by: AUTHOR,
    }));
    commit_blobs(store, ANCHORING, 3, (&[revision], &[RAW]), d).await;
    assert!(missing(store, 3, &All, "1", d).await.is_empty());
    let text = put(Row::Representation(Representation {
        id: RepresentationId(Uuid::from_u128(2)),
        key: RepresentationKey {
            input: RAW.sha256,
            producer: name("text"),
            version: name("1"),
            config: name("1"),
        },
        text: TEXT,
        layout: None,
        extracted: Default::default(),
    }));
    commit_blobs(store, ANCHORING, 4, (&[text], &[TEXT]), d).await;
    let all = ids.collect::<Vec<_>>();
    let made = |id| Text(RepresentationId(Uuid::from_u128(id)));
    let one = |id| One(AnchorId(Uuid::from_u128(id)));
    for scope in [All, made(2), Later(SOURCE, 2)] {
        assert_eq!(missing(store, 4, &scope, "1", d).await, all);
    }
    assert_eq!(missing(store, 4, &one(100), "1", d).await, [100]);
    for scope in [made(1), Later(SOURCE, 1), one(1)] {
        assert!(missing(store, 4, &scope, "1", d).await.is_empty());
    }
    assert!(missing(store, 3, &All, "1", d).await.is_empty());

    // A result is recorded once per matcher, and only for a later revision's own text.
    commit(store, ANCHORING, 5, &[result(key(100))], d).await;
    assert_eq!(missing(store, 5, &All, "1", d).await, all[1..]);
    assert!(missing(store, 5, &one(100), "1", d).await.is_empty());
    assert_eq!(missing(store, 5, &one(100), "2", d).await, [100]);
    assert_eq!(missing(store, 4, &one(100), "1", d).await, [100]);
    let early = ComparisonKey {
        revision: 1,
        representation: RepresentationId(Uuid::from_u128(1)),
        ..key(101)
    };
    let other_text = ComparisonKey {
        revision: 2,
        ..early.clone()
    };
    for wrong in [key(100), key(1), early, other_text] {
        refused(store, 6, result(wrong), d).await;
    }

    // An anchor needs its own revision's text, and a citation the anchor's own source.
    let wrong_text = Anchor {
        representation: Some(RepresentationId(Uuid::from_u128(2))),
        ..anchor(200)
    };
    let no_revision = Anchor {
        revision: 3,
        ..anchor(200)
    };
    for wrong in [wrong_text, no_revision, anchor(100)] {
        refused(store, 6, put(Row::Anchor(wrong)), d).await;
    }
    refused(store, 6, cite(200, SOURCE), d).await;
    refused(store, 6, cite(100, PAGE), d).await;

    // An anchor made late, on an old revision, is still compared with the newer one.
    let late = [put(Row::Anchor(anchor(200))), cite(200, SOURCE)];
    commit(store, ANCHORING, 6, &late, d).await;
    assert_eq!(missing(store, 6, &one(200), "1", d).await, [200]);

    commit(store, ANCHORING, 7, &[RowChange::Erase(SOURCE)], d).await;
    assert!(missing(store, 6, &All, "1", d).await.is_empty());
    let mut tx = store.begin(ANCHORING, d).await.expect("begin");
    assert_eq!(tx.lock_head().await, Ok(Seq(7)));
    let kept = [RowKey::Comparison(key(100))].into_iter();
    let anchors = all.iter().map(|id| RowKey::Anchor(anchor(*id).id));
    let keys = kept.chain(anchors).collect::<Vec<_>>();
    let rows = tx.current(&keys).await.expect("scrubbed rows");
    assert_eq!(rows.len(), keys.len());
    for row in rows {
        assert!(row.redacted);
        match row.row.as_ref() {
            Row::Comparison(made) => {
                assert_eq!(made.status, MatchStatus::Fuzzy);
                assert!(made.candidates.is_empty());
            }
            Row::Anchor(anchor) => {
                assert_eq!(anchor.revision, 1);
                assert_eq!(anchor.selectors, Value::Null);
                assert!(anchor.representation.is_none() && anchor.quote_hash.is_none());
            }
            other => panic!("unexpected row {other:?}"),
        }
    }
    drop(tx);
    // The existing citation can still go stale. The source gets no new one.
    refused(store, 8, cite(101, SOURCE), d).await;
    commit(store, ANCHORING, 8, &[cite(200, SOURCE)], d).await;
}
