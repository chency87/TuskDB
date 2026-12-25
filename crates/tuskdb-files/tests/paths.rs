use serde_json::{Value, json};
use tuskdb_common::query::QueryError;
use tuskdb_contracts::v1::{EntryQuery, FileOptions};
use tuskdb_files::path::Codec;

fn options() -> FileOptions {
    let spec = include_str!("../../../designs/05 TuskDB interface specification.md");
    let sample = spec.split_once("Acme uses these options.").unwrap().1;
    serde_json::from_str(
        sample
            .split("```json")
            .nth(1)
            .unwrap()
            .split("```")
            .next()
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn partner_directory_expands_to_the_documented_request() {
    let options = options();
    let codec = Codec::new(&options).unwrap();
    let spec = include_str!("../../../designs/05 TuskDB interface specification.md");
    let sample = spec.split_once("### Entry queries").unwrap().1;
    let request: EntryQuery = serde_json::from_str(
        sample
            .split("```json")
            .nth(1)
            .unwrap()
            .split("```")
            .next()
            .unwrap(),
    )
    .unwrap();
    for path in [
        "/@c53/entries/energy/batteries/works_with=northwind-energy/.fields/develops/",
        "/@c53/entries/domain=energy/topic=batteries/works_with=northwind-energy/.fields/develops/",
        concat!(
            "/@c53/entries/property:domain=energy/outgoing:in_topic=batteries/",
            "outgoing:works_with=northwind-energy/.fields/outgoing:develops/",
        ),
    ] {
        assert_eq!(codec.entry_query(path).unwrap(), request);
    }
}

#[test]
fn filters_hops_and_members_are_distinct() {
    let options = options();
    let codec = Codec::new(&options).unwrap();
    let path = "/entries/develops=lfp-battery/develops/developed_by=quantumscape/lfp-battery.md";
    let actual = codec.entry_query(path).unwrap();
    assert_eq!(
        serde_json::to_value(actual).unwrap(),
        json!({
            "steps":[
                {"filter":{"namespace":"outgoing","name":"develops","value":"lfp-battery"}},
                {"follow":{"direction":"outgoing","name":"develops"}},
                {"filter":{"namespace":"incoming","name":"develops","value":"quantumscape"}}
            ],
            "member_slug":"lfp-battery"
        })
    );
    let listing = codec.entry_query("/entries/energy/").unwrap();
    assert_eq!(listing.select.as_deref(), Some("children"));
    assert_eq!(listing.layout, options.layout);
    let discovery = codec.entry_query("/entries/.fields/").unwrap();
    assert_eq!(discovery.select.as_deref(), Some("fields"));
    assert!(discovery.layout.is_empty());
}

#[test]
fn layout_escapes_and_scalar_types_round_trip() {
    let options = options();
    let codec = Codec::new(&options).unwrap();
    for (value, token) in [
        ("develops", "%64evelops"),
        ("kind", "%6Bind"),
        ("R/D", "R%2FD"),
        ("R%2FD", "R%252FD"),
        ("a=b", "a%3Db"),
        ("x:y", "x%3Ay"),
        ("~true", "%7Etrue"),
        ("", "~"),
        ("..", "%2E%2E"),
        (".fields", "%2Efields"),
        ("report.md", "report%2Emd"),
        ("é", "%C3%A9"),
        ("2026", "2026"),
    ] {
        assert_eq!(codec.encode(value, true).unwrap(), token);
        let q = codec.entry_query(&format!("/entries/{token}/")).unwrap();
        assert_eq!(
            serde_json::to_value(q).unwrap()["steps"][0]["filter"]["value"],
            value
        );
    }
    for (token, value) in [
        ("~2026", json!(2026.0)),
        ("~false", Value::Bool(false)),
        ("~-0.2", json!(-0.2)),
    ] {
        let q = codec
            .entry_query(&format!("/entries/property:%2Efields={token}/"))
            .unwrap();
        let f = &serde_json::to_value(q).unwrap()["steps"][0]["filter"];
        assert_eq!(f["name"], ".fields");
        assert_eq!(f["value"], value);
    }
}

#[test]
fn malformed_syntax_never_falls_back_to_data() {
    let opts = options();
    let codec = Codec::new(&opts).unwrap();
    for part in [
        "domain",
        "develops/lfp-battery",
        "topic=x/energy",
        "unknown=x",
        "kind=~1",
        "property:x=a=b",
        "domain=",
        "property:=x",
        "system:unknown=x",
        "x:y=z",
        "energy//x",
        "x.md/more",
        "x.md/",
        "%",
        "%2f",
        "%00",
        "%FF",
        "%61",
        "~0.0",
        "~-0",
        "~1e2",
        "~null",
        "~NaN",
        "domain=%64evelops",
        "~9007199254740992",
    ] {
        assert_eq!(
            codec.entry_query(&format!("/entries/{part}")),
            Err(QueryError::InvalidQuery),
            "{part}"
        );
    }
    for part in ["develops/".repeat(5), "domain=x/".repeat(9)] {
        assert_eq!(
            codec.entry_query(&format!("/entries/{part}")),
            Err(QueryError::TooLarge)
        );
    }
    for short in ["kind", "1domain", "bad.name", "duplicate"] {
        let mut bad = options();
        bad.short_names.insert(short.into(), bad.layout[0].clone());
        assert_eq!(Codec::new(&bad).unwrap_err(), QueryError::InvalidQuery);
    }
}

#[test]
fn descriptor_lookup_preserves_the_original_selection() {
    let options = options();
    let codec = Codec::new(&options).unwrap();
    let dir = "/entries/energy/.fields/develops";
    let (listing, action) = codec
        .descriptor(&format!("{dir}/develops=lfp-battery"))
        .unwrap();
    assert_eq!(listing, codec.entry_query(dir).unwrap());
    assert_eq!(listing.steps.len(), 1);
    assert_eq!(
        serde_json::to_value(action).unwrap(),
        json!({
            "filter":{"namespace":"outgoing","name":"develops","value":"lfp-battery"}
        })
    );
    let (_, follow) = codec.descriptor(&format!("{dir}/develops")).unwrap();
    assert_eq!(
        serde_json::to_value(follow).unwrap(),
        json!({
            "follow":{"direction":"outgoing","name":"develops"}
        })
    );
    for path in [
        "/entries/.fields/develops/topic=x",
        "/entries/.fields/domain/domain",
        "/entries/.fields/develops/develops/",
        "/entries/develops/develops",
    ] {
        assert_eq!(codec.descriptor(path), Err(QueryError::InvalidQuery));
    }
}
