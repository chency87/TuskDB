use prost::Message;
use prost_reflect::{DescriptorPool, Value};
use serde_json::json;
use tuskdb_contracts::{FILE_DESCRIPTOR_SET, v1::*};

#[test]
fn northwind_commit_round_trips_through_json_and_protobuf() {
    let (request, result) = example("commit", 0);
    let request: CommitRequest = serde_json::from_str(request).unwrap();
    round_trip::<CommitResponse>(result);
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
        json!({"updates": [{"put": {"body": "hello", "upload": "up_71"}}]}),
    ] {
        assert!(serde_json::from_value::<CommitRequest>(input).is_err());
    }
    // The request has no identity field, so identity in a body is never used. The types skip
    // it, and the server's decoder refuses it.
    for input in [json!({"tenant": "acme"}), json!({"principal": "alice"})] {
        assert_eq!(
            serde_json::from_value::<CommitRequest>(input).unwrap(),
            CommitRequest::default()
        );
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
    let operations = [
        "open_session",
        "refresh_session",
        "close_session",
        "put_blob",
        "capture",
        "commit",
        "resolve",
        "read",
        "read_blob",
        "query",
        "explain",
        "graph",
        "history",
        "search",
        "provenance",
        "snapshot",
        "lookup_quote",
        "subscribe",
        "ack",
        "cursor",
        "ls",
        "read_file",
        "write_file",
        "manage_tenant",
        "change_catalog",
        "get_setting",
        "erase_source",
        "redact_versions",
        "truncate_history",
    ];
    assert_eq!(routes.len(), operations.len() + 1);
    for op in operations {
        assert!(
            routes.contains_key(&("post".into(), format!("/v1/{op}"))),
            "{op}"
        );
    }
    assert_eq!(routes[&("get".into(), "/v1/describe".into())], "Describe");
}

const SPEC: &str = include_str!("../../designs/05 TuskDB interface specification.md");

fn example(name: &str, index: usize) -> (&'static str, &'static str) {
    let tag = format!("POST /v1/{name}\n");
    let call = SPEC.split(&tag).nth(index + 1).unwrap();
    let (input, rest) = call.split_once("\n\n200 OK\n").unwrap();
    let output = rest
        .split("\n```")
        .next()
        .unwrap()
        .split("\n\n")
        .next()
        .unwrap();
    (input, output)
}

// Checking the serialized response as well catches fields a tolerant reader might skip.
fn round_trip<T>(body: &str) -> T
where
    T: Message
        + Default
        + PartialEq
        + std::fmt::Debug
        + serde::Serialize
        + serde::de::DeserializeOwned,
{
    let msg: T = serde_json::from_str(body).unwrap();
    let decoded = T::decode(msg.encode_to_vec().as_slice()).unwrap();
    assert_eq!(msg, decoded);
    assert_eq!(
        serde_json::to_value(&decoded).unwrap(),
        serde_json::from_str::<serde_json::Value>(body).unwrap()
    );
    decoded
}

#[test]
fn capture_and_representation_examples_are_real_wire_messages() {
    let (request, result) = example("capture", 0);
    let capture = round_trip::<CaptureRequest>(request);
    let captured = round_trip::<CaptureResponse>(result);
    assert_eq!(capture.files.len(), captured.files.len());
    let (request, result) = example("commit", 1);
    let commit: CommitRequest = serde_json::from_str(request).unwrap();
    let decoded = CommitRequest::decode(commit.encode_to_vec().as_slice()).unwrap();
    assert_eq!(commit, decoded);
    let Some(update::Kind::PutRepresentation(rep)) = &decoded.updates[0].kind else {
        panic!()
    };
    assert_eq!(rep.revision, captured.files[0].revision);
    assert_eq!(
        round_trip::<CommitResponse>(result).representation_ids,
        ["rep_42"]
    );
    let unchanged = round_trip::<CaptureResponse>(
        r#"{"files":[{"source":"src_9f","revision":"src_9f/r1","created":false}]}"#,
    );
    assert!(unchanged.commit.is_none());
}

#[test]
fn read_query_and_feed_examples_preserve_results() {
    let (req, res) = example("search", 0);
    round_trip::<SearchRequest>(req);
    round_trip::<SearchResponse>(res);
    let (_, described) = SPEC.split_once("GET /v1/describe\n\n200 OK\n").unwrap();
    round_trip::<DescribeResponse>(described.split("```").next().unwrap());
    let (req, res) = example("provenance", 0);
    round_trip::<ProvenanceRequest>(req);
    round_trip::<ProvenanceResponse>(res);
    let section = SPEC.split_once("### Entry queries").unwrap().1;
    let mut json = section
        .split("```json")
        .skip(1)
        .map(|s| s.split("```").next().unwrap());
    round_trip::<EntryQuery>(json.next().unwrap());
    let page = round_trip::<QueryResponse>(json.next().unwrap());
    assert_eq!(page.values[1].narrows, Some(false));
    let item = SPEC
        .split_once("## 6. Change feed")
        .unwrap()
        .1
        .split("```json")
        .nth(1)
        .unwrap();
    round_trip::<SubscribeResponse>(item.split("```").next().unwrap());
}

#[test]
fn unknown_cases_and_fields_are_tolerated_and_new_updates_are_refused() {
    // An update case from a newer client arrives empty; dispatch refuses it.
    let update: Update = serde_json::from_str(r#"{"new_case":{}}"#).unwrap();
    assert!(update.kind.is_none());
    let detail: ErrorDetail =
        serde_json::from_str(r#"{"error":"ERROR_KIND_NEW_THING","extra":1}"#).unwrap();
    assert_eq!(detail.error, 0);
    let block: BlockRange =
        serde_json::from_str(r#"{"id":"b7","start":"0","end":"4","extra":true}"#).unwrap();
    assert_eq!(block.end, Some(4));
    assert!(
        serde_json::from_str::<WriteFileRequest>(r#"{"binding":"old-file","create":true}"#)
            .is_err()
    );
    let response: SubscribeResponse = serde_json::from_str(
        r#"{"seq":"7","commit_id":"id7","events":[{"new_case":{}}],"extra":1}"#,
    )
    .unwrap();
    assert_eq!(response.seq, 7);
    assert!(response.events[0].kind.is_none());
    let file = round_trip::<ReadFileResponse>(
        r#"{"data":"AP8=","binding":"file-1","at":{"seq":"7","id":"id7"}}"#,
    );
    assert_eq!(file.data, [0, 255]);
    assert_eq!(file.binding.as_deref(), Some("file-1"));
}

#[test]
fn update_catalog_and_streaming_are_explicit() {
    let pool = DescriptorPool::decode(FILE_DESCRIPTOR_SET).unwrap();
    let updates = pool.get_message_by_name("tuskdb.v1.Update").unwrap();
    let names: std::collections::BTreeSet<_> =
        updates.fields().map(|f| f.name().to_owned()).collect();
    let expected = [
        "put",
        "set_properties",
        "set_label",
        "move",
        "delete",
        "add_relation",
        "remove_relation",
        "add_alias",
        "remove_alias",
        "merge",
        "unmerge",
        "cite",
        "uncite",
        "put_representation",
        "put_embeddings",
        "revert",
    ];
    assert_eq!(names, expected.into_iter().map(String::from).collect());
    for service in pool.services() {
        assert_eq!(service.package_name(), "tuskdb.v1");
        for method in service.methods() {
            assert_eq!(method.is_client_streaming(), method.name() == "PutBlob");
            let streams = ["ReadBlob", "Subscribe"].contains(&method.name());
            assert_eq!(method.is_server_streaming(), streams);
        }
    }
}

#[test]
fn a_new_key_is_sent_but_never_formatted_for_a_log() {
    let key = "tusk_secret";
    let tenant = ManageTenantResponse {
        admin_key: Some(key.to_owned()),
        ..Default::default()
    };
    let credential = ChangeCatalogResponse {
        issued_credential: Some(key.to_owned()),
        ..Default::default()
    };
    let shown = format!("{tenant:?} {credential:#?}");
    assert!(!shown.contains(key), "{shown}");
    assert_eq!(shown.matches("REDACTED").count(), 2);
    for sent in [
        serde_json::to_string(&tenant),
        serde_json::to_string(&credential),
    ] {
        assert!(sent.expect("JSON").contains(key));
    }
}
