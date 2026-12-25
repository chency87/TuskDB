//! Values, fields and grouped children of a selection. Hidden entries give no value, no field
//! and no count.

use serde_json::{Value, json};
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    AnchorId, BlockId, Caller, EntryId, RelationId, RelationType, RepresentationId, Seq, Snapshot,
    TenantId,
};
use tuskdb_common::query::{EntryQuery, Field, Scalar, Selection, Step, System};
use uuid::Uuid;

use crate::model::{
    Citation, CitationState, Comparison, ComparisonKey, Entry, MatchStatus, PageRequest, Relation,
    Row, RowChange,
};
use crate::traits::{Read, StoreError};

use super::tenants::{commit, commit_blobs, first, member};
use super::{Provider, SOURCE, deadline, evidence, name, put, setup, source, uses};

const GROUPED: TenantId = TenantId(Uuid::from_u128(39));
const NORTHWIND: EntryId = EntryId(Uuid::from_u128(21));
const AURORA: EntryId = EntryId(Uuid::from_u128(22));
const BOREALIS: EntryId = EntryId(Uuid::from_u128(23));
const LONE: EntryId = EntryId(Uuid::from_u128(24));
const HIDDEN: EntryId = EntryId(Uuid::from_u128(25));

fn entry(id: EntryId, slug: &str, properties: &Value) -> Entry {
    let properties = properties.as_object().expect("properties").clone();
    Entry {
        id,
        properties: properties.into_iter().collect(),
        ..source(slug)
    }
}

fn link(id: u128, kind: &str, from: EntryId, to: EntryId) -> Row {
    Row::Relation(Relation {
        id: RelationId(Uuid::from_u128(id)),
        kind: RelationType(name(kind)),
        from,
        to,
        ..uses()
    })
}

fn cites(entry: EntryId, state: CitationState) -> Row {
    Row::Citation(Citation {
        entry,
        block: BlockId(name("b7")),
        anchor: AnchorId(Uuid::from_u128(1)),
        source: SOURCE,
        text_hash: [1; 32],
        state,
    })
}

/// Six commits: definitions, entries, a source with two texts, links and citations, a second
/// revision, and a comparison with it.
async fn seed(store: &impl Provider, clock: &impl Clock) {
    let d = deadline(clock);
    let entries = [
        entry(SOURCE, "report", &json!({"mixed": false})),
        entry(
            NORTHWIND,
            "northwind",
            &json!({"domain": "energy", "mixed": 9.5}),
        ),
        entry(
            AURORA,
            "aurora",
            &json!({"domain": "energy", "mixed": true, "names": ["A"]}),
        ),
        entry(
            BOREALIS,
            "borealis",
            &json!({"domain": "grid", "mixed": 100}),
        ),
        entry(LONE, "lone", &json!({"domain": null, "mixed": "100"})),
        Entry {
            label: name("restricted"),
            ..entry(HIDDEN, "hidden", &json!({"domain": "secret", "salary": 1}))
        },
    ];
    let (rows, blobs) = evidence(GROUPED, SOURCE, 1);
    let mut rows = Vec::from(rows);
    let mut newer = None;
    let mut texts = Vec::new();
    for change in &rows {
        let RowChange::Put(row) = change else {
            continue;
        };
        match row.as_ref() {
            Row::Revision(revision) => newer = Some(revision.clone()),
            Row::Representation(made) => texts.push(made.clone()),
            _ => {}
        }
    }
    let mut other = texts[0].clone();
    other.id = RepresentationId(Uuid::from_u128(2));
    other.key.producer = name("ocr");
    for (made, title, pages) in [(&mut texts[0], "Roadmap", 18), (&mut other, "Rxadmap", 3)] {
        made.extracted = [
            ("title".to_owned(), title.into()),
            ("pages".to_owned(), pages.into()),
        ]
        .into();
    }
    rows[2] = put(Row::Representation(texts.remove(0)));
    rows.push(put(Row::Representation(other)));
    let links = [
        link(1, "works_with", NORTHWIND, AURORA),
        link(2, "works_with", NORTHWIND, BOREALIS),
        link(3, "works_with", AURORA, HIDDEN),
        link(4, "uses", AURORA, SOURCE),
        link(5, "uses", BOREALIS, SOURCE),
        link(6, "uses", LONE, HIDDEN),
        cites(NORTHWIND, CitationState::Dropped),
        cites(HIDDEN, CitationState::Dropped),
    ];
    let mut newer = newer.expect("a revision");
    newer.number = 2;
    let compared = Comparison {
        key: ComparisonKey {
            source: SOURCE,
            anchor: AnchorId(Uuid::from_u128(1)),
            revision: 2,
            representation: RepresentationId(Uuid::from_u128(1)),
            matcher: name("1"),
        },
        status: MatchStatus::Fuzzy,
        candidates: vec![],
    };

    commit(store, GROUPED, 1, &setup(), d).await;
    let held = store.hold_blobs(GROUPED, &blobs, clock.wall_time(), d);
    held.await.expect("record uploads");
    commit(
        store,
        GROUPED,
        2,
        &entries.map(|entry| put(Row::Entry(entry))),
        d,
    )
    .await;
    commit_blobs(store, GROUPED, 3, (&rows, &blobs), d).await;
    commit(store, GROUPED, 4, &links.map(put), d).await;
    let newer = [put(Row::Revision(newer))];
    commit_blobs(store, GROUPED, 5, (&newer, &blobs[..1]), d).await;
    commit(store, GROUPED, 6, &[put(Row::Comparison(compared))], d).await;
}

struct Reader<'a, P> {
    store: &'a P,
    caller: Caller,
    d: tuskdb_common::model::Deadline,
}

impl<P: Provider> Reader<'_, P> {
    /// Values with their counts and whether they narrow, read one at a time.
    async fn values(&self, base: u64, steps: &[Step<'_>], field: Field<'_>) -> Value {
        let query = EntryQuery::new(steps.to_vec(), Selection::Values(field)).expect("values");
        self.counted(base, &query).await
    }

    async fn counted(&self, base: u64, query: &EntryQuery<'_>) -> Value {
        let snapshot = at(base);
        let read = self.read(&snapshot);
        let (mut found, mut after) = (Vec::new(), None);
        loop {
            let page = PageRequest { after, limit: 1 };
            let page = self.store.values(read, query, page, self.d).await;
            let page = page.expect("values");
            let items = page.items.iter();
            found.extend(items.map(|item| json!([item.value, item.count, item.narrows])));
            after = page.next;
            if after.is_none() {
                return found.into();
            }
        }
    }

    async fn fields(&self, base: u64, steps: &[Step<'_>], namespace: Option<&str>) -> Vec<String> {
        let selection = Selection::Fields { namespace };
        let query = EntryQuery::new(steps.to_vec(), selection).expect("fields");
        let snapshot = at(base);
        let read = self.read(&snapshot);
        let (mut found, mut after) = (Vec::new(), None);
        loop {
            let page = PageRequest { after, limit: 1 };
            let page = self.store.fields(read, &query, page, self.d).await;
            let page = page.expect("fields");
            found.extend(page.items.into_iter().map(|field| match field.name {
                Some(name) => format!("{}:{name}", field.namespace),
                None => field.namespace,
            }));
            after = page.next;
            if after.is_none() {
                return found;
            }
        }
    }

    async fn slugs(&self, base: u64, steps: &[Step<'_>], selection: Selection<'_>) -> Vec<String> {
        let query = EntryQuery::new(steps.to_vec(), selection).expect("members");
        let snapshot = at(base);
        let page = self
            .store
            .run(self.read(&snapshot), &query, first(), self.d);
        let page = page.await.expect("members");
        let slugs = page.items.iter().map(|row| match row.row.as_ref() {
            Row::Entry(entry) => entry.slug.to_string(),
            other => panic!("not an entry: {other:?}"),
        });
        slugs.collect()
    }

    fn read<'s>(&'s self, snapshot: &'s Snapshot) -> Read<'s> {
        Read {
            snapshot,
            caller: &self.caller,
        }
    }
}

fn at(base: u64) -> Snapshot {
    Snapshot {
        tenant: GROUPED,
        base: Seq(base),
        own: vec![],
    }
}

pub(super) async fn check(store: &impl Provider, clock: &impl Clock) {
    seed(store, clock).await;
    let reader = Reader {
        store,
        caller: member(GROUPED),
        d: deadline(clock),
    };
    values(&reader).await;
    evidence_fields(&reader).await;
    discovery(&reader).await;

    // Groups come with the members that have no visible value to be grouped by.
    let layout = || Selection::Children(vec![Field::Property("domain"), Field::Outgoing("uses")]);
    let query = EntryQuery::new(vec![], layout()).expect("children");
    let groups = json!([["energy", 2, true], ["grid", 1, true]]);
    assert_eq!(reader.counted(6, &query).await, groups);
    assert_eq!(reader.slugs(6, &[], layout()).await, ["lone", "report"]);
    let energy = [Step::Filter(
        Field::Property("domain"),
        Scalar::String("energy"),
    )];
    let query = EntryQuery::new(energy.to_vec(), layout()).expect("children");
    assert_eq!(
        reader.counted(6, &query).await,
        json!([["report", 1, true]])
    );
    assert_eq!(reader.slugs(6, &energy, layout()).await, ["northwind"]);
    let hidden = Selection::Children(vec![Field::Outgoing("uses")]);
    let rest = reader.slugs(6, &[], hidden).await;
    assert_eq!(rest, ["lone", "northwind", "report"]);

    // A selection answers only in its own shape.
    let wrong = EntryQuery::new(vec![], Selection::Values(Field::Kind)).expect("values");
    let snapshot = at(6);
    let refused = store.run(reader.read(&snapshot), &wrong, first(), reader.d);
    assert_eq!(refused.await, Err(StoreError::UnsupportedQuery));
    erased(&reader).await;
}

async fn values(reader: &Reader<'_, impl Provider>) {
    let property = |name| Field::Property(name);
    let partners = [Step::Filter(
        Field::Outgoing("works_with"),
        Scalar::String("northwind"),
    )];
    let follow = |field| [partners[0], Step::Follow(field)];
    for (steps, field, expected) in [
        // Types do not mix, and numbers sort by value.
        (
            &[][..],
            property("mixed"),
            json!([
                [false, 1, true],
                [true, 1, true],
                [9.5, 1, true],
                [100.0, 1, true],
                ["100", 1, true]
            ]),
        ),
        (&[], property("names"), json!([])),
        (&[], property("salary"), json!([])),
        (&[], Field::Kind, json!([["Page", 5, false]])),
        (
            &[],
            Field::System(System::AccessLabel),
            json!([["public", 5, false]]),
        ),
        (
            &[],
            Field::Outgoing("works_with"),
            json!([
                ["aurora", 1, true],
                ["borealis", 1, true],
                ["northwind", 2, true]
            ]),
        ),
        // Every partner uses the report, and one value can cover them all.
        (
            &partners,
            Field::Outgoing("uses"),
            json!([["report", 2, false]]),
        ),
        (
            &partners,
            property("domain"),
            json!([["energy", 1, true], ["grid", 1, true]]),
        ),
        (
            &partners,
            Field::Outgoing("works_with"),
            json!([["northwind", 2, false]]),
        ),
        // Two partners lead to one report, which is one member.
        (
            &follow(Field::Outgoing("uses")),
            property("mixed"),
            json!([[false, 1, false]]),
        ),
        (
            &follow(Field::Outgoing("uses")),
            Field::Incoming("uses"),
            json!([["aurora", 1, false], ["borealis", 1, false]]),
        ),
    ] {
        let found = reader.values(6, steps, field).await;
        assert_eq!(found, expected, "{steps:?} {field:?}");
    }
    let nowhere = [Step::Filter(
        Field::Outgoing("uses"),
        Scalar::String("hidden"),
    )];
    assert_eq!(reader.values(6, &nowhere, Field::Kind).await, json!([]));
}

/// Values that come from a source: what its extractor found and how it is cited.
async fn evidence_fields(reader: &Reader<'_, impl Provider>) {
    let entries = || Selection::Entries {
        member_slug: None,
        descending: false,
    };
    let system = Field::System;
    let status = system(System::AnchorStatus);
    let report = SOURCE.0.to_string();
    let cited = [Step::Filter(
        system(System::CitedSourceId),
        Scalar::String(&report),
    )];
    // The words are in the cited revision, unknown in the next, and then compared.
    for (base, found) in [
        (4, json!([["exact", 1, false]])),
        (5, json!([])),
        (6, json!([["fuzzy", 1, false]])),
    ] {
        assert_eq!(
            reader.values(base, &cited, status).await,
            found,
            "at {base}"
        );
    }
    for (base, value, found) in [
        (4, "exact", vec!["northwind"]),
        (4, "fuzzy", vec![]),
        (5, "exact", vec![]),
        (6, "exact", vec![]),
        (6, "fuzzy", vec!["northwind"]),
        (6, "orphaned", vec![]),
    ] {
        let steps = [Step::Filter(status, Scalar::String(value)), cited[0]];
        assert_eq!(
            reader.slugs(base, &steps, entries()).await,
            found,
            "{value} at {base}"
        );
    }
    let state = [Step::Filter(
        system(System::CitationState),
        Scalar::String("dropped"),
    )];
    let sources = reader
        .values(6, &state, system(System::CitedSourceId))
        .await;
    assert_eq!(sources, json!([[report, 1, false]]));

    // Two extracted properties have to come from one text.
    let title = Step::Filter(Field::Extracted("title"), Scalar::String("Roadmap"));
    let pages = |n| Step::Filter(Field::Extracted("pages"), Scalar::Number(n));
    assert_eq!(
        reader.slugs(6, &[title, pages(18.0)], entries()).await,
        ["report"]
    );
    assert!(
        reader
            .slugs(6, &[title, pages(3.0)], entries())
            .await
            .is_empty()
    );
    let all = reader.values(6, &[], Field::Extracted("pages")).await;
    assert_eq!(all, json!([[3.0, 1, true], [18.0, 1, true]]));
    let one = reader.values(6, &[title], Field::Extracted("pages")).await;
    assert_eq!(one, json!([[18.0, 1, false]]));
    assert_eq!(
        reader.values(2, &[], Field::Extracted("pages")).await,
        json!([])
    );
    assert_eq!(
        reader.values(6, &[], Field::Extracted("names")).await,
        json!([])
    );
}

async fn discovery(reader: &Reader<'_, impl Provider>) {
    let all = [
        "extracted:pages",
        "extracted:title",
        "incoming:uses",
        "incoming:works_with",
        "kind",
        "outgoing:uses",
        "outgoing:works_with",
        "property:domain",
        "property:mixed",
        "system:access_label",
        "system:anchor_status",
        "system:citation_state",
        "system:cited_source_id",
    ];
    assert_eq!(reader.fields(6, &[], None).await, all);
    assert_eq!(reader.fields(6, &[], Some("property")).await, all[7..9]);
    assert_eq!(reader.fields(6, &[], Some("kind")).await, ["kind"]);

    // A field with one value is used up until the next hop. A relation can test again.
    let domain = Step::Filter(Field::Property("domain"), Scalar::String("energy"));
    let partner = Step::Filter(Field::Outgoing("works_with"), Scalar::String("northwind"));
    let used = [domain, partner];
    assert_eq!(
        reader.fields(6, &used, Some("property")).await,
        ["property:mixed"]
    );
    let relations = reader.fields(6, &used, Some("outgoing")).await;
    assert_eq!(relations, ["outgoing:uses", "outgoing:works_with"]);
    let hop = [domain, partner, Step::Follow(Field::Outgoing("works_with"))];
    let fresh = reader.fields(6, &hop, Some("property")).await;
    assert_eq!(fresh, ["property:domain", "property:mixed"]);

    // After the last filter only relations are left, and after the last hop nothing is.
    let mut spent = vec![domain; 8];
    let relations = ["outgoing:uses", "outgoing:works_with"];
    let only = reader.fields(6, &spent, None).await;
    assert_eq!(only, ["incoming:works_with", relations[0], relations[1]]);
    spent.extend([Step::Follow(Field::Outgoing("works_with")); 4]);
    assert!(reader.fields(6, &spent, None).await.is_empty());
}

/// An erased source takes its links, its texts and the citations of it along, at every commit.
async fn erased(reader: &Reader<'_, impl Provider>) {
    let erase = [RowChange::Erase(SOURCE)];
    commit(reader.store, GROUPED, 7, &erase, reader.d).await;
    let left = [
        "incoming:works_with",
        "kind",
        "outgoing:works_with",
        "property:domain",
        "property:mixed",
        "system:access_label",
    ];
    for base in [6, 7] {
        assert_eq!(reader.fields(base, &[], None).await, left);
        let status = Field::System(System::AnchorStatus);
        assert_eq!(reader.values(base, &[], status).await, json!([]));
        let pages = Field::Extracted("pages");
        assert_eq!(reader.values(base, &[], pages).await, json!([]));
    }
}
