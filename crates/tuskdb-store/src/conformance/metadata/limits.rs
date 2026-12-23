//! The longest names and origins fit every key. Databases limit the size of a key, and some
//! compress it first, so the text here does not repeat.

use std::collections::BTreeMap;
use std::time::SystemTime;

use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    AnchorId, BlobKey, BlockId, ConflictKey, Name, Origin, RelationType, RepresentationId, Seq,
    TenantId,
};
use uuid::Uuid;

use crate::model::{
    Citation, CitationState, Relation, Representation, RepresentationKey, Row, RowKey, Source,
};
use crate::traits::CommitTx;

use super::tenants::{commit, commit_blobs};
use super::{FORMER, PAGE, Provider, SOURCE, deadline, evidence, former, page, put, setup, uses};

const LONG: TenantId = TenantId(Uuid::from_u128(35));

/// Text of `length` bytes that hardly compresses, different for each seed.
fn noise(seed: u32, length: usize) -> String {
    let mut state = seed;
    let next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        char::from(b'!' + ((state >> 16) % 94) as u8)
    };
    std::iter::repeat_with(next).take(length).collect()
}

fn longest(seed: u32) -> Name {
    Name::new(noise(seed, Name::MAX)).expect("longest name")
}

pub(super) async fn check(store: &impl Provider, clock: &impl Clock) {
    let d = deadline(clock);
    let origin = Origin::new(noise(1, Origin::MAX)).expect("longest origin");
    let mut entry = page(0);
    entry.id = PAGE;
    entry.body = Some(BlobKey {
        tenant: LONG,
        sha256: [7; 32],
    });
    entry.slug = longest(2);
    entry.properties = [(noise(3, Name::MAX), "value".into())].into();
    entry.blocks[0].range.id = BlockId(longest(4));
    let mut report = former();
    report.id = SOURCE;
    report.slug = longest(5);
    let (mut rows, blobs) = evidence(LONG, SOURCE, 1);
    rows[0] = put(Row::Source(Source {
        entry: SOURCE,
        origin: origin.clone(),
    }));
    let made = RepresentationKey {
        input: blobs[0].sha256,
        producer: longest(6),
        version: longest(7),
        config: longest(8),
    };
    let text = put(Row::Representation(Representation {
        id: RepresentationId(Uuid::from_u128(77)),
        key: made.clone(),
        text: blobs[1],
        layout: None,
        extracted: BTreeMap::new(),
    }));
    let citation = Citation {
        entry: PAGE,
        block: BlockId(longest(4)),
        anchor: AnchorId(Uuid::from_u128(1)),
        source: SOURCE,
        text_hash: entry.blocks[0].text_hash,
        state: CitationState::Current,
    };
    let relation = Relation {
        kind: RelationType(longest(9)),
        to: FORMER,
        ..uses()
    };

    commit(store, LONG, 1, &setup(), d).await;
    let blobs = [blobs.to_vec(), entry.body.into_iter().collect()].concat();
    let held = store.hold_blobs(LONG, &blobs, SystemTime::UNIX_EPOCH, d);
    held.await.expect("record uploads");
    let mut changes = vec![
        put(Row::Entry(entry)),
        put(Row::Entry(report)),
        put(Row::Entry(former())),
        put(Row::Alias(longest(10), FORMER)),
        put(Row::Relation(relation.clone())),
        text,
        put(Row::Citation(citation.clone())),
    ];
    changes.extend(rows);
    commit_blobs(store, LONG, 2, (&changes, &blobs), d).await;

    let mut tx = store.begin(LONG, d).await.expect("begin");
    assert_eq!(tx.lock_head().await, Ok(Seq(2)));
    let keys = [
        RowKey::Source(origin),
        RowKey::Representation(made),
        RowKey::Citation(citation.entry, citation.block.clone(), citation.anchor),
    ];
    assert_eq!(tx.current(&keys).await.map(|rows| rows.len()), Ok(3));
    assert_eq!(tx.name_owner(&longest(2)).await, Ok(Some(PAGE)));
    assert_eq!(tx.name_owner(&longest(10)).await, Ok(Some(FORMER)));
    let conflicts = [
        ConflictKey::Name(longest(2)),
        ConflictKey::Block(PAGE, citation.block),
        ConflictKey::RelationEnds(relation.kind, relation.from, relation.to),
    ];
    let changed = tx.changed_after(&conflicts, Seq(1), &[]).await;
    assert_eq!(changed.map(|changed| changed.len()), Ok(3));
}
