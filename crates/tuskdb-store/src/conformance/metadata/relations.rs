//! At most one live relation of a type joins the same ends. A commit can find it, and the
//! store refuses a second one even if the commit did not look.

use std::collections::BTreeSet;

use tuskdb_common::model::{Deadline, EntryId, RelationId, RelationType, Seq, Snapshot, TenantId};
use tuskdb_common::query::{EntryQuery, Field, Scalar, Selection, Step};
use uuid::Uuid;

use crate::model::{Relation, Row, RowChange, RowKey};
use crate::traits::{CommitTx, Read, StoreError};

use super::tenants::{commit, first, member};
use super::{FORMER, PAGE, Provider, SOURCE, former, name, put, record, setup, source, uses};

const LINKED: TenantId = TenantId(Uuid::from_u128(32));
const WALKED: TenantId = TenantId(Uuid::from_u128(45));

fn save(relation: &Relation) -> RowChange {
    put(Row::Relation(relation.clone()))
}

async fn between(
    store: &impl Provider,
    head: u64,
    (kind, from, to): (&str, EntryId, EntryId),
    d: Deadline,
) -> Option<Relation> {
    let mut tx = store.begin(LINKED, d).await.expect("begin");
    assert_eq!(tx.lock_head().await, Ok(Seq(head)));
    tx.relation_between(&RelationType(name(kind)), from, to)
        .await
        .expect("relation lookup")
}

async fn refused(store: &impl Provider, head: u64, changes: &[RowChange], d: Deadline) {
    let mut tx = store.begin(LINKED, d).await.expect("begin");
    assert_eq!(tx.lock_head().await, Ok(Seq(head)));
    let next = head + 1;
    tx.put_commit(&record(next)).await.expect("stage history");
    assert_eq!(
        tx.write(Seq(next), changes).await,
        Err(StoreError::Constraint)
    );
}

pub(super) async fn check(store: &impl Provider, d: Deadline) {
    let mut page = source("northwind");
    page.id = PAGE;
    let entries = [page, source("report"), former()].map(|entry| put(Row::Entry(entry)));
    commit(store, LINKED, 1, &setup(), d).await;
    commit(store, LINKED, 2, &entries, d).await;
    let mut first = uses();
    commit(store, LINKED, 3, &[save(&first)], d).await;

    let ends = ("uses", PAGE, SOURCE);
    assert_eq!(between(store, 3, ends, d).await, Some(first.clone()));
    // Direction, type and both ends all count.
    for other in [
        ("uses", SOURCE, PAGE),
        ("mentions", PAGE, SOURCE),
        ("uses", PAGE, FORMER),
        ("uses", FORMER, SOURCE),
    ] {
        assert_eq!(between(store, 3, other, d).await, None);
    }

    let second = Relation {
        id: RelationId(Uuid::from_u128(11)),
        ..uses()
    };
    refused(store, 3, &[save(&second)], d).await;
    let elsewhere = |id| Relation {
        id: RelationId(Uuid::from_u128(id)),
        to: FORMER,
        ..uses()
    };
    refused(store, 3, &[save(&elsewhere(12)), save(&elsewhere(13))], d).await;

    // The same relation can change its properties.
    first.properties.insert("since".to_owned(), 2027.into());
    commit(store, LINKED, 4, &[save(&first)], d).await;
    assert_eq!(between(store, 4, ends, d).await, Some(first.clone()));

    // One commit can replace it, or move it away and put another in its place.
    let remove = RowChange::Delete(RowKey::Relation(first.id));
    commit(store, LINKED, 5, &[save(&second), remove], d).await;
    assert_eq!(between(store, 5, ends, d).await, Some(second.clone()));
    let moved = Relation {
        to: FORMER,
        ..second.clone()
    };
    commit(store, LINKED, 6, &[save(&first), save(&moved)], d).await;
    assert_eq!(between(store, 6, ends, d).await, Some(first.clone()));
    assert_eq!(
        between(store, 6, ("uses", PAGE, FORMER), d).await,
        Some(moved)
    );

    let remove = RowChange::Delete(RowKey::Relation(first.id));
    commit(store, LINKED, 7, &[remove], d).await;
    assert_eq!(between(store, 7, ends, d).await, None);

    // The type decides whether a selection sees an edge from both of its ends.
    let partners = Relation {
        id: RelationId(Uuid::from_u128(14)),
        kind: RelationType(name("works_with")),
        from: PAGE,
        to: FORMER,
        ..uses()
    };
    commit(store, LINKED, 8, &[save(&partners)], d).await;
    let (north, former) = ("northwind", "former");
    for (field, target, found) in [
        (Field::Outgoing("works_with"), north, vec![former]),
        (Field::Outgoing("works_with"), former, vec![north]),
        (Field::Incoming("works_with"), north, vec![former]),
        (Field::Incoming("works_with"), former, vec![north]),
        (Field::Outgoing("uses"), former, vec![north]),
        (Field::Outgoing("uses"), north, vec![]),
        (Field::Incoming("uses"), north, vec![former]),
        (Field::Incoming("uses"), former, vec![]),
    ] {
        let filter = Step::Filter(field, Scalar::String(target));
        assert_eq!(
            selected(store, (LINKED, 8), vec![filter], d).await,
            found,
            "{field:?} {target}"
        );
        // Following the same edges leads back to where the filter looked from.
        let back = vec![filter, Step::Follow(field)];
        let reached = if found.is_empty() {
            vec![]
        } else {
            vec![target]
        };
        assert_eq!(
            selected(store, (LINKED, 8), back, d).await,
            reached,
            "{field:?} {target}"
        );
    }
}

/// A path gives what its steps give one after the other, wherever evaluation starts.
pub(super) async fn paths(store: &impl Provider, d: Deadline) {
    const SLUGS: [&str; 7] = ["e0", "e1", "e2", "e3", "e4", "e5", "e6"];
    // The reader sees no part of a path through this one.
    const HIDDEN: usize = 6;
    const EDGES: [(&str, usize, usize); 14] = [
        ("uses", 0, 1),
        ("uses", 0, 2),
        ("uses", 1, 2),
        ("uses", 2, 3),
        ("uses", 3, 0),
        ("uses", 4, 2),
        ("uses", 5, 5),
        ("uses", 6, 4),
        ("uses", 1, 6),
        ("works_with", 0, 3),
        ("works_with", 1, 3),
        ("works_with", 2, 4),
        ("works_with", 5, 6),
        ("works_with", 4, 5),
    ];
    // Removed again, so no path may take it.
    const REMOVED: (&str, usize, usize) = ("uses", 3, 5);
    let active = |entry: usize| entry.is_multiple_of(2);
    let id = |entry: usize| EntryId(Uuid::from_u128(100 + entry as u128));
    let entries = SLUGS.iter().enumerate().map(|(n, slug)| {
        let mut entry = source(slug);
        entry.id = id(n);
        entry.properties.insert("active".into(), active(n).into());
        if n == HIDDEN {
            entry.label = name("restricted");
        }
        put(Row::Entry(entry))
    });
    let edges = EDGES.iter().chain([&REMOVED]).zip(200..);
    let edges = edges.map(|(&(kind, from, to), number)| Relation {
        id: RelationId(Uuid::from_u128(number)),
        kind: RelationType(name(kind)),
        from: id(from),
        to: id(to),
        ..uses()
    });
    let edges: Vec<_> = edges.collect();
    let last = edges.last().expect("removed edge").id;
    commit(store, WALKED, 1, &setup(), d).await;
    commit(store, WALKED, 2, &entries.collect::<Vec<_>>(), d).await;
    commit(
        store,
        WALKED,
        3,
        &edges.iter().map(save).collect::<Vec<_>>(),
        d,
    )
    .await;
    let cut = [RowChange::Delete(RowKey::Relation(last))];
    commit(store, WALKED, 4, &cut, d).await;

    let ends = |field: Field<'_>, from: usize| -> Vec<usize> {
        let (kind, forward, back) = match field {
            Field::Outgoing("works_with") => ("works_with", true, true),
            Field::Outgoing(kind) => (kind, true, false),
            Field::Incoming(kind) => (kind, false, true),
            other => panic!("not a relation: {other:?}"),
        };
        let edges = EDGES.iter().filter(|edge| edge.0 == kind);
        let ends = edges.flat_map(|&(_, a, b)| {
            [
                (forward && a == from).then_some(b),
                (back && b == from).then_some(a),
            ]
        });
        ends.flatten().filter(|end| *end != HIDDEN).collect()
    };
    let expected = |steps: &[Step<'_>]| {
        let mut found: BTreeSet<usize> = (0..SLUGS.len()).filter(|n| *n != HIDDEN).collect();
        for step in steps {
            found = match *step {
                Step::Follow(field) => found.iter().flat_map(|n| ends(field, *n)).collect(),
                Step::Filter(Field::Property(_), value) => {
                    let wanted = value == Scalar::Boolean(true);
                    found.into_iter().filter(|n| active(*n) == wanted).collect()
                }
                Step::Filter(field, Scalar::String(slug)) => {
                    let joins = |n: &usize| ends(field, *n).iter().any(|end| SLUGS[*end] == slug);
                    found.into_iter().filter(joins).collect()
                }
                other => panic!("no such step here: {other:?}"),
            };
        }
        found.into_iter().map(|n| SLUGS[n]).collect::<Vec<_>>()
    };

    let on = |value| Step::Filter(Field::Property("active"), Scalar::Boolean(value));
    let using = |slug| Step::Filter(Field::Outgoing("uses"), Scalar::String(slug));
    let used_by = |slug| Step::Filter(Field::Incoming("uses"), Scalar::String(slug));
    let partner = |slug| Step::Filter(Field::Outgoing("works_with"), Scalar::String(slug));
    let uses = Step::Follow(Field::Outgoing("uses"));
    let users = Step::Follow(Field::Incoming("uses"));
    let partners = Step::Follow(Field::Outgoing("works_with"));
    let mut found = 0;
    for steps in [
        vec![uses],
        vec![on(true), partners],
        vec![using("e2"), uses],
        vec![using("e2"), partners, partners],
        vec![partner("e3"), uses, on(false)],
        vec![partner("e3"), uses, on(true), users],
        vec![partner("e3"), on(true), uses, using("e2"), partners],
        vec![using("e2"), partner("e3"), users, used_by("e2"), uses],
        // The first filter that names its entries comes after a hop.
        vec![on(true), uses, using("e2")],
        vec![on(false), partners, used_by("e2"), uses, partners],
        vec![uses, partners, partner("e4"), uses, on(true)],
        // Dead ends: nothing found, a hidden entry on the way, a removed relation.
        vec![partner("e3"), used_by("e4"), uses],
        vec![partner("e5"), partners, on(true)],
        vec![used_by("e3"), uses],
        vec![partner("e4"), users, users, users, users],
    ] {
        let wanted = expected(&steps);
        found += wanted.len();
        let label = format!("{steps:?}");
        assert_eq!(
            selected(store, (WALKED, 4), steps, d).await,
            wanted,
            "{label}"
        );
    }
    assert!(found > 20, "most paths lead somewhere");
}

/// Slugs of the entries that a selection finds at a commit.
async fn selected(
    store: &impl Provider,
    (tenant, base): (TenantId, u64),
    steps: Vec<Step<'_>>,
    d: Deadline,
) -> Vec<String> {
    let entries = Selection::Entries {
        member_slug: None,
        descending: false,
    };
    let query = EntryQuery::new(steps, entries).expect("selection");
    let snapshot = Snapshot {
        tenant,
        base: Seq(base),
        own: vec![],
    };
    let read = Read {
        snapshot: &snapshot,
        caller: &member(tenant),
    };
    let page = store.run(read, &query, first(), d).await.expect("entries");
    let slugs = page.items.iter().map(|version| match version.row.as_ref() {
        Row::Entry(entry) => entry.slug.as_str().to_owned(),
        other => panic!("not an entry: {other:?}"),
    });
    slugs.collect()
}
