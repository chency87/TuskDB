use serde_json::json;
use tuskdb_common::query::{
    Field,
    QueryError::{InvalidQuery, TooLarge},
    Selection,
};
use tuskdb_contracts::v1::{EntryQuery, ErrorKind, Update};
use tuskdb_core::{commit::update_kind, query::selection};

#[test]
fn unknown_updates_cannot_be_skipped() {
    assert_eq!(
        update_kind(&Update::default()),
        Err(ErrorKind::UnsupportedUpdate)
    );
    let update = serde_json::from_value(json!({"remove_relation":"rel_1"})).unwrap();
    assert!(update_kind(&update).is_ok());
}

#[test]
fn budgets_count_input_before_deduplication() {
    let filter = json!({"filter":{"namespace":"property","name":"domain","value":"energy"}});
    let layout = json!([
        {"namespace":"property","name":"domain"},
        {"namespace":"outgoing","name":"in_topic"}
    ]);
    let mut query: EntryQuery = serde_json::from_value(json!({
        "steps":[filter], "select":"children", "layout":layout
    }))
    .unwrap();
    let q = selection(&query).unwrap();
    assert_eq!(q.grouping_field(), Some(Field::Outgoing("in_topic")));
    assert_eq!(q.remaining(), (7, 4));
    query.steps.resize(8, query.steps[0].clone());
    assert_eq!(selection(&query).unwrap().remaining(), (0, 4));
    assert_eq!(selection(&query).unwrap().grouping_field(), None);
    query.steps.push(query.steps[0].clone());
    assert_eq!(selection(&query), Err(TooLarge));
    query.steps.pop();
    let hop = serde_json::from_value(json!({"follow":{"direction":"incoming","name":"develops"}}))
        .unwrap();
    query.steps.resize(12, hop);
    assert_eq!(selection(&query).unwrap().remaining(), (0, 0));
    assert_eq!(selection(&query).unwrap().steps().len(), 12);
    query.steps.drain(..7);
    query.steps.push(query.steps[1].clone());
    assert_eq!(selection(&query), Err(TooLarge));
}

#[test]
fn conflicts_apply_only_within_the_same_run() {
    let string = json!({"filter":{"namespace":"property","name":"year","value":"2026"}});
    let number = json!({"filter":{"namespace":"property","name":"year","value":2026}});
    let relation = |name| json!({"filter":{"namespace":"outgoing","name":"in_topic","value":name}});
    let mut query: EntryQuery = serde_json::from_value(json!({"steps":[
        string,relation("batteries"),relation("transport"),
        {"follow":{"direction":"outgoing","name":"develops"}},number
    ]}))
    .unwrap();
    let q = selection(&query).unwrap();
    assert_eq!(q.remaining(), (4, 3));
    assert_eq!(
        q.selection(),
        &Selection::Entries {
            member_slug: None,
            descending: false
        }
    );
    query.steps.remove(3);
    assert_eq!(selection(&query), Err(InvalidQuery));
}

#[test]
fn reject_invalid_options_types_and_limits() {
    for input in [
        json!({"select":"values"}),
        json!({"select":"fields","sort":"slug_desc"}),
        json!({"select":"values", "group_by":{"namespace":"kind"},
            "steps":[{"filter":{"namespace":"kind","value":"Source"}}]}),
        json!({"select":"children","layout":[{"namespace":"kind"},{"namespace":"kind"}]}),
        json!({"page_size":0}),
        json!({"snapshot":"snap_53","at":{"seq":"53"}}),
        json!({"snapshot":"snap_53","session":"s-17"}),
        json!({"namespace":"property"}),
        json!({"sort":"name"}),
        json!({"steps":[{}]}),
        json!({"steps":[{"follow":{"direction":"property","name":"x"}}]}),
        json!({"steps":[{"filter":{"namespace":"system","name":"unknown","value":"x"}}]}),
        json!({"steps":[{"filter":{"namespace":"kind","name":"x","value":"x"}}]}),
        json!({"steps":[{"filter":{"namespace":"outgoing","name":"develops","value":true}}]}),
        json!({"steps":[{"filter":{"namespace":"property","name":"p","value":[]}}]}),
        json!({"steps":[{"filter":{"namespace":"property","name":"p","value":null}}]}),
    ] {
        let q: EntryQuery = serde_json::from_value(input.clone()).unwrap();
        assert_eq!(selection(&q), Err(InvalidQuery), "{input}");
    }
    let q: EntryQuery = serde_json::from_value(json!({"page_size":101})).unwrap();
    assert_eq!(selection(&q), Err(TooLarge));
}
