use serde_json::json;
use tuskdb_contracts::v1::{EntryQuery, FileOptions};
use tuskdb_core::query::selection;
use tuskdb_files::path::Codec;

#[test]
fn direct_and_file_requests_reach_one_query_boundary() {
    let options: FileOptions = serde_json::from_value(json!({
        "layout": [
            {"namespace":"property","name":"domain"},
            {"namespace":"outgoing","name":"in_topic"}
        ],
        "short_names": {
            "domain":{"namespace":"property","name":"domain"},
            "works_with":{"namespace":"outgoing","name":"works_with"},
            "develops":{"namespace":"outgoing","name":"develops"}
        }
    }))
    .unwrap();
    let codec = Codec::new(&options).unwrap();
    let overview = include_str!("../../../designs/01 TuskDB design overview.md");
    let example = overview
        .split_once("**The same request through the API.**")
        .unwrap()
        .1;
    let direct: EntryQuery = serde_json::from_str(
        example
            .split("```json")
            .nth(1)
            .unwrap()
            .split("```")
            .next()
            .unwrap(),
    )
    .unwrap();
    let path = codec
        .entry_query("/@c53/entries/energy/batteries/works_with=northwind-energy/develops/")
        .unwrap();
    // A directory requests children. A flat export requests entries over the same steps.
    assert_eq!(path.at, direct.at);
    let directory = selection(&path).unwrap();
    assert_eq!(directory.steps(), selection(&direct).unwrap().steps());
    assert_eq!(directory.remaining(), (5, 3));
    assert!(directory.grouping_field().is_none());

    let conflict = codec
        .entry_query("/entries/energy/domain=materials/")
        .unwrap();
    assert!(selection(&conflict).is_err());
}
