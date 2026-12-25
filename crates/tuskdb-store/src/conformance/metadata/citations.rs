//! A commit lists every live citation of an entry. Entry queries select by citation
//! state and source, and all citation filters of one run must match the same citation.

use tuskdb_common::clock::Clock;
use tuskdb_common::model::{AnchorId, BlockId, Deadline, EntryId, Seq, Snapshot, TenantId};
use tuskdb_common::query::{EntryQuery, Field, Scalar, Selection, Step, System};
use uuid::Uuid;

use crate::model::{Citation, CitationState, Entry, Row, RowChange};
use crate::traits::{CommitTx, Read};

use super::tenants::{commit, commit_blobs, first, member};
use super::{FORMER, PAGE, Provider, SOURCE, deadline, evidence, former, name, put, setup, source};

const CITING: TenantId = TenantId(Uuid::from_u128(31));

fn cite(anchor: u128, source: EntryId, state: CitationState) -> Citation {
    Citation {
        entry: PAGE,
        block: BlockId(name("b7")),
        anchor: AnchorId(Uuid::from_u128(anchor)),
        source,
        text_hash: [7; 32],
        state,
    }
}

fn save(citation: &Citation) -> RowChange {
    put(Row::Citation(citation.clone()))
}

async fn live(store: &impl Provider, head: u64, d: Deadline) -> Vec<Citation> {
    let mut tx = store.begin(CITING, d).await.expect("begin");
    assert_eq!(tx.lock_head().await, Ok(Seq(head)));
    let uncited = tx.citations(SOURCE).await.expect("entry with no citations");
    assert!(uncited.is_empty());
    tx.citations(PAGE).await.expect("live citations")
}

/// Whether the page is the only match of the filters, supplied in either order.
async fn selects(
    store: &impl Provider,
    base: u64,
    filters: &[(System, &str)],
    d: Deadline,
) -> bool {
    let user = member(CITING);
    let snapshot = Snapshot {
        tenant: CITING,
        base: Seq(base),
        own: vec![],
    };
    let read = Read {
        caller: &user,
        snapshot: &snapshot,
    };
    let forward = filters
        .iter()
        .map(|(field, value)| Step::Filter(Field::System(*field), Scalar::String(value)))
        .collect::<Vec<_>>();
    let backward = forward.iter().rev().copied().collect::<Vec<_>>();
    let mut found = Vec::with_capacity(2);
    for steps in [forward, backward] {
        let selection = Selection::Entries {
            member_slug: None,
            descending: false,
        };
        let query = EntryQuery::new(steps, selection).expect("citation filters");
        let page = store
            .run(read, &query, first(), d)
            .await
            .expect("selection");
        let ids = page.items.iter().map(|row| row.row.key());
        found.push(ids.collect::<Vec<_>>());
    }
    assert_eq!(found[0], found[1]);
    match found[0].as_slice() {
        [] => false,
        [key] => {
            assert_eq!(*key, crate::model::RowKey::Entry(PAGE));
            true
        }
        many => panic!("one citing page, found {many:?}"),
    }
}

pub(super) async fn check(store: &impl Provider, clock: &impl Clock) {
    let d = deadline(clock);
    let page = Entry {
        id: PAGE,
        ..source("northwind")
    };
    let mut report = cite(1, SOURCE, CitationState::Current);
    let mut memo = cite(2, FORMER, CitationState::Stale);
    let entries = vec![
        put(Row::Entry(page)),
        put(Row::Entry(source("report"))),
        put(Row::Entry(former())),
        // Stored out of order. Listings sort by block and anchor.
        save(&memo),
        save(&report),
    ];
    commit(store, CITING, 1, &setup(), d).await;
    let ((first, a), (second, b)) = (evidence(CITING, SOURCE, 1), evidence(CITING, FORMER, 2));
    let blobs = [a, b].concat();
    for key in &blobs {
        let held = store
            .hold_blobs(key.tenant, &[*key], clock.wall_time(), d)
            .await;
        held.expect("record upload");
    }
    let changes = [entries, first.into(), second.into()].concat();
    commit_blobs(store, CITING, 2, (&changes, &blobs), d).await;

    let (report_id, memo_id) = (SOURCE.0.to_string(), FORMER.0.to_string());
    let from_report = (System::CitedSourceId, report_id.as_str());
    let from_memo = (System::CitedSourceId, memo_id.as_str());
    let state = |value| (System::CitationState, value);
    assert_eq!(live(store, 2, d).await, [report.clone(), memo.clone()]);
    assert!(selects(store, 2, &[from_report, state("current")], d).await);
    assert!(selects(store, 2, &[from_memo, state("stale")], d).await);
    // Each condition holds for some citation, but not for one citation.
    assert!(!selects(store, 2, &[from_report, state("stale")], d).await);
    assert!(!selects(store, 2, &[state("dropped")], d).await);
    assert!(!selects(store, 2, &[(System::CitedSourceId, "unknown")], d).await);

    report.state = CitationState::Stale;
    memo.state = CitationState::Dropped;
    commit(store, CITING, 3, &[save(&report), save(&memo)], d).await;
    assert_eq!(live(store, 3, d).await, [report.clone(), memo.clone()]);
    assert!(selects(store, 3, &[from_report, state("stale")], d).await);
    assert!(selects(store, 3, &[state("dropped")], d).await);
    assert!(!selects(store, 3, &[state("current")], d).await);
    assert!(selects(store, 2, &[from_report, state("current")], d).await);

    // A reader who cannot see the source cannot find its citation. A commit still can.
    let mut hidden = former();
    hidden.label = name("restricted");
    commit(store, CITING, 4, &[put(Row::Entry(hidden))], d).await;
    assert_eq!(live(store, 4, d).await, [report.clone(), memo.clone()]);
    assert!(!selects(store, 4, &[state("dropped")], d).await);
    assert!(!selects(store, 4, &[from_memo], d).await);

    let uncite = RowChange::Delete(Row::Citation(report).key());
    commit(store, CITING, 5, &[uncite], d).await;
    assert_eq!(live(store, 5, d).await, [memo]);
    assert!(!selects(store, 5, &[from_report], d).await);
    assert!(selects(store, 4, &[from_report], d).await);
}
