//! Rows that belong to one entry, and commits as a reader may see them. A hidden entry takes
//! its relations and citations with it.

use tuskdb_common::clock::Clock;
use tuskdb_common::model::{AnchorId, BlockId, EntryId, RelationId, Seq, Snapshot, TenantId};
use uuid::Uuid;

use crate::model::{
    Citation, CitationState, Entry, Listing, PageRequest, Relation, Row, RowChange, RowKey,
};
use crate::traits::Read;

use super::tenants::{commit, commit_blobs, member};
use super::{
    FORMER, PAGE, Provider, SOURCE, deadline, evidence, former, name, put, setup, source, uses,
};

const LISTED: TenantId = TenantId(Uuid::from_u128(38));
const HIDDEN: EntryId = EntryId(Uuid::from_u128(16));

fn link(id: u128, from: EntryId, to: EntryId) -> Relation {
    Relation {
        id: RelationId(Uuid::from_u128(id)),
        from,
        to,
        ..uses()
    }
}

fn cites(block: &str, anchor: u128, source: EntryId) -> Citation {
    Citation {
        entry: PAGE,
        block: BlockId(name(block)),
        anchor: AnchorId(Uuid::from_u128(anchor)),
        source,
        text_hash: [1; 32],
        state: CitationState::Dropped,
    }
}

pub(super) async fn check(store: &impl Provider, clock: &impl Clock) {
    let d = deadline(clock);
    let mut page = source("northwind");
    page.id = PAGE;
    let hidden = Entry {
        id: HIDDEN,
        slug: name("hidden"),
        label: name("restricted"),
        ..former()
    };
    let open = [page, source("report"), former()].map(|entry| put(Row::Entry(entry)));
    let ((first, a), (second, b)) = (evidence(LISTED, SOURCE, 1), evidence(LISTED, HIDDEN, 2));
    let mut newer = match &first[1] {
        RowChange::Put(row) => match row.as_ref() {
            Row::Revision(revision) => revision.clone(),
            other => panic!("not a revision: {other:?}"),
        },
        other => panic!("not a row: {other:?}"),
    };
    newer.number = 2;
    let relations = [
        link(1, PAGE, SOURCE),
        link(2, FORMER, PAGE),
        link(3, PAGE, HIDDEN),
        link(4, FORMER, SOURCE),
    ];
    let citations = [
        cites("b7", 1, SOURCE),
        cites("b8", 1, SOURCE),
        cites("b7", 2, HIDDEN),
    ];

    commit(store, LISTED, 1, &setup(), d).await;
    let blobs = [a, b].concat();
    let held = store.hold_blobs(LISTED, &blobs, clock.wall_time(), d);
    held.await.expect("record uploads");
    commit(store, LISTED, 2, &open, d).await;
    commit(store, LISTED, 3, &[put(Row::Entry(hidden))], d).await;
    let sources = [Vec::from(first), Vec::from(second)].concat();
    commit_blobs(store, LISTED, 4, (&sources, &blobs), d).await;
    let edges = relations.iter().cloned().map(Row::Relation);
    let edges = edges.chain(citations.iter().cloned().map(Row::Citation));
    let edges: Vec<_> = edges.map(put).collect();
    commit(store, LISTED, 5, &edges, d).await;
    commit_blobs(store, LISTED, 6, (&[put(Row::Revision(newer))], &a), d).await;
    let cut = [RowChange::Delete(RowKey::Relation(relations[1].id))];
    commit(store, LISTED, 7, &cut, d).await;
    let unseen = [put(Row::Relation(link(5, HIDDEN, PAGE)))];
    commit(store, LISTED, 8, &unseen, d).await;

    let caller = member(LISTED);
    let list = async |base: u64, listing: Listing| {
        let snapshot = Snapshot {
            tenant: LISTED,
            base: Seq(base),
            own: vec![],
        };
        let read = Read {
            snapshot: &snapshot,
            caller: &caller,
        };
        // One row at a time, so that every page but the last has a successor.
        let (mut keys, mut after) = (Vec::new(), None);
        loop {
            let page = PageRequest { after, limit: 1 };
            let page = store.list(read, &listing, page, d).await.expect("page");
            keys.extend(page.items.iter().map(|row| row.row.key()));
            after = page.next;
            if after.is_none() {
                return keys;
            }
        }
    };
    let relation = |n: usize| RowKey::Relation(relations[n].id);
    let citation = |n: usize| Row::Citation(citations[n].clone()).key();
    let anchor = AnchorId(Uuid::from_u128(1));
    for (base, listing, expected) in [
        (6, Listing::Relations(PAGE), vec![relation(0), relation(1)]),
        (7, Listing::Relations(PAGE), vec![relation(0)]),
        (
            7,
            Listing::Relations(SOURCE),
            vec![relation(0), relation(3)],
        ),
        (7, Listing::Relations(HIDDEN), vec![]),
        (
            7,
            Listing::Citations(PAGE, None),
            vec![citation(0), citation(1)],
        ),
        (
            7,
            Listing::Citations(PAGE, Some(BlockId(name("b8")))),
            vec![citation(1)],
        ),
        // A block whose name starts like another one's.
        (
            7,
            Listing::Citations(PAGE, Some(BlockId(name("b")))),
            vec![],
        ),
        (7, Listing::Citing(anchor), vec![citation(0), citation(1)]),
        (7, Listing::Citing(AnchorId(Uuid::from_u128(2))), vec![]),
        (
            5,
            Listing::Revisions(SOURCE),
            vec![RowKey::Revision(SOURCE, 1)],
        ),
        (
            7,
            Listing::Revisions(SOURCE),
            vec![RowKey::Revision(SOURCE, 2), RowKey::Revision(SOURCE, 1)],
        ),
        (7, Listing::Revisions(HIDDEN), vec![]),
        (
            7,
            Listing::Rows(vec![RowKey::Anchor(anchor), RowKey::Entry(HIDDEN)]),
            vec![RowKey::Anchor(anchor)],
        ),
        (7, Listing::Rows(vec![]), vec![]),
    ] {
        let label = format!("{listing:?} at {base}");
        assert_eq!(list(base, listing).await, expected, "{label}");
    }
    let origins = list(7, Listing::Sources(vec![SOURCE, HIDDEN, PAGE])).await;
    assert!(matches!(origins[..], [RowKey::Source(_)]));

    // An entry's history has its edges and revisions too, but no edge to a hidden entry.
    let snapshot = Snapshot {
        tenant: LISTED,
        base: Seq(8),
        own: vec![],
    };
    let read = Read {
        snapshot: &snapshot,
        caller: &caller,
    };
    for (entry, expected) in [
        (PAGE, vec![7, 5, 2]),
        (SOURCE, vec![6, 5, 4, 2]),
        (FORMER, vec![7, 5, 2]),
    ] {
        let (mut commits, mut after) = (Vec::new(), None);
        loop {
            let page = PageRequest { after, limit: 1 };
            let page = store.entry_history(read, entry, page, d).await;
            let page = page.expect("history");
            commits.extend(page.items.iter().map(|at| at.seq.0));
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        assert_eq!(commits, expected, "{entry:?}");
    }

    // A commit is described to everyone, but is open only to those who may read all of it.
    let snapshot = Snapshot {
        tenant: LISTED,
        base: Seq(6),
        own: vec![],
    };
    let read = Read {
        snapshot: &snapshot,
        caller: &caller,
    };
    let commits = [6, 5, 4, 3, 2, 7].map(Seq);
    let described = store.describe(read, &commits, d).await.expect("commits");
    let described = described.iter().map(|commit| {
        let at = commit.record.outcome.commit.expect("commit");
        (at.seq.0, commit.open)
    });
    let expected = [(6, true), (5, false), (4, false), (3, false), (2, true)];
    assert!(described.eq(expected));
}
