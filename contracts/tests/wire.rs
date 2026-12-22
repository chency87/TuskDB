use prost::Message;
use prost_reflect::{DescriptorPool, Value};
use serde_json::json;
use tuskdb_contracts::{FILE_DESCRIPTOR_SET, v1::*};

#[test]
fn northwind_commit_round_trips_through_json_and_protobuf() {
    let request: CommitRequest = serde_json::from_value(json!({
        "session": "s-17", "idempotency_key": "w-41b2",
        "updates": [
            {"put": {
                "slug": "northwind-battery-roadmap", "kind": "Summary",
                "body": "Northwind targets 450 Wh/kg cells by 2028.",
                "blocks": [{"id": "b7", "start": 0, "end": 42}],
                "properties": {"topic": "batteries"}
            }},
            {"add_relation": {
                "type": "about", "from": {"name": "northwind-battery-roadmap"},
                "to": {"entry_id": "ent_nw"}
            }},
            {"cite": {
                "entry": {"name": "northwind-battery-roadmap"}, "block": "b7",
                "proposal": {
                    "source": "src_9f", "revision": "src_9f/r1", "representation_id": "rep_42",
                    "selectors": [
                        {"type": "FragmentSelector", "value": "page=4"},
                        {"type": "TextPositionSelector", "representation_id": "rep_42", "start": 10412, "end": 10442},
                        {"type": "TextQuoteSelector", "exact": "target 450 Wh/kg cells by 2028"}
                    ]
                }
            }}
        ]
    })).unwrap();
    let decoded = CommitRequest::decode(request.encode_to_vec().as_slice()).unwrap();
    assert_eq!(decoded, request);
    let json = serde_json::to_value(&decoded).unwrap();
    assert_eq!(json["idempotency_key"], "w-41b2");
    assert_eq!(json["updates"][0]["put"]["blocks"][0]["start"], "0");
    assert_eq!(
        json["updates"][1]["add_relation"]["to"]["entry_id"],
        "ent_nw"
    );
    assert_eq!(
        json["updates"][2]["cite"]["proposal"]["representation_id"],
        "rep_42"
    );
    assert_eq!(
        serde_json::from_value::<CommitRequest>(json).unwrap(),
        request
    );
}

#[test]
fn alternatives_are_exclusive_and_caller_identity_is_out_of_band() {
    for input in [
        json!({"base": {"seq": 41}, "session": "s-17"}),
        json!({"tenant": "acme"}),
        json!({"principal": "alice"}),
        json!({"updates": [{"put": {"body": "hello", "blob": "sha256:abc"}}]}),
    ] {
        assert!(serde_json::from_value::<CommitRequest>(input).is_err());
    }
    assert!(serde_json::from_value::<EntryRef>(json!({"name": "x", "entry_id": "y"})).is_err());
}

#[test]
fn public_methods_have_unique_v1_http_bindings() {
    let pool = DescriptorPool::decode(FILE_DESCRIPTOR_SET).unwrap();
    let http = pool.get_extension_by_name("google.api.http").unwrap();
    let mut routes = std::collections::BTreeMap::new();
    for service in pool.services().filter(|s| s.package_name() == "tuskdb.v1") {
        for method in service.methods() {
            let options = method.options();
            let Value::Message(rule) = options.get_extension(&http).into_owned() else {
                panic!("missing HTTP binding for {}", method.full_name());
            };
            let (verb, path) = rule
                .fields()
                .find(|(field, _)| field.containing_oneof().is_some())
                .unwrap();
            let path = path.as_str().unwrap().to_owned();
            assert!(path.starts_with("/v1/"));
            assert!(
                routes
                    .insert((verb.name().to_owned(), path), method.name().to_owned())
                    .is_none()
            );
        }
    }
    assert_eq!(routes[&("post".into(), "/v1/commit".into())], "Commit");
    assert_eq!(routes[&("get".into(), "/v1/describe".into())], "Describe");
}
