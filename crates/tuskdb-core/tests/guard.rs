use std::num::NonZeroU32;
use std::time::{Duration, Instant, SystemTime};

use secrecy::ExposeSecret;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tuskdb_common::clock::{Clock, Timeout};
use tuskdb_common::model::{
    Caller, CredentialId, Deadline, Kinds, Permission, Principal, PrincipalId, PrincipalKind,
    Scopes, TenantId,
};
use tuskdb_contracts::v1::{CommitRequest, EntryQuery, ErrorKind, Update};
use tuskdb_core::failure::Failure;
use tuskdb_core::guard::{Entrant, Gate, Guard, RateLimit, Refusal, Request};
use tuskdb_core::{commit, query};
use tuskdb_security::auth::{AuthError, Authenticator, Credential};
use uuid::Uuid;

const RATE: NonZeroU32 = NonZeroU32::new(2).expect("positive rate");

#[derive(Clone, Copy)]
struct TestClock;

impl Clock for TestClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn wall_time(&self) -> SystemTime {
        SystemTime::now()
    }
    async fn sleep_until(&self, deadline: Deadline) {
        tokio::time::sleep_until(deadline.0.into()).await;
    }
}

/// Knows one caller and answers every other credential with an error.
struct Issuer(Caller, AuthError);

impl Authenticator for Issuer {
    async fn verify(&self, credential: &Credential, _: Deadline) -> Result<Caller, AuthError> {
        if credential.0.expose_secret() == "known" {
            Ok(self.0.clone())
        } else {
            Err(self.1)
        }
    }
}

fn key(value: &str) -> Credential {
    Credential(value.to_owned().into())
}

fn deadline() -> Deadline {
    Deadline(Instant::now() + Duration::from_secs(30))
}

fn gate(permissions: &[Permission], error: AuthError) -> Gate<Issuer, TestClock> {
    Gate::new(
        Issuer(caller(permissions), error),
        RateLimit::new(TestClock, RATE),
    )
}

async fn entrant(permissions: &[Permission]) -> Entrant {
    gate(permissions, AuthError::Invalid)
        .enter(&key("known"), deadline())
        .await
        .expect("known credential")
}

fn caller(permissions: &[Permission]) -> Caller {
    let scopes = permissions.iter().map(|p| (*p, Kinds::Every)).collect();
    Caller {
        tenant: TenantId(Uuid::from_u128(1)),
        credential: CredentialId(Uuid::from_u128(2)),
        principal: Principal {
            id: PrincipalId(Uuid::from_u128(3)),
            kind: PrincipalKind::Account,
            scopes: Scopes(scopes),
        },
    }
}

fn request(updates: Value) -> CommitRequest {
    serde_json::from_value(json!({ "updates": updates })).expect("commit request")
}

async fn commit(permissions: &[Permission], request: CommitRequest) -> Result<(), ErrorKind> {
    let guard = commit::guard(commit::CommitLimits::default());
    let permit = guard.check(entrant(permissions).await, request);
    permit.map(|_| ()).map_err(|refusal| refusal.kind)
}

#[tokio::test]
async fn an_extractor_inserts_representations_and_nothing_else() {
    use Permission::{Read, Represent};
    let extractor = [Read, Represent];
    let insert = json!({"put_representation": {"revision": "src_9f/r1"}});
    assert_eq!(commit(&extractor, request(json!([insert]))).await, Ok(()));
    for other in [
        json!({"put": {"slug": "page", "kind": "Page"}}),
        json!({"add_relation": {"type": "uses"}}),
        json!({"cite": {"block": "b7"}}),
        json!({"put_embeddings": {"space": "test-space"}}),
    ] {
        let refused = commit(&extractor, request(json!([insert.clone(), other]))).await;
        assert_eq!(refused, Err(ErrorKind::PermissionDenied));
    }
}

#[tokio::test]
async fn writing_does_not_allow_inserting_representations() {
    let insert = json!([{"put_representation": {"revision": "src_9f/r1"}}]);
    let refused = commit(&[Permission::Write], request(insert)).await;
    assert_eq!(refused, Err(ErrorKind::PermissionDenied));
}

#[tokio::test]
async fn citing_needs_read_as_well_as_write() {
    use Permission::{Read, Write};
    let cite = || request(json!([{"cite": {"block": "b7"}}]));
    assert_eq!(
        commit(&[Write], cite()).await,
        Err(ErrorKind::PermissionDenied)
    );
    assert_eq!(commit(&[Read, Write], cite()).await, Ok(()));
}

#[tokio::test]
async fn an_empty_commit_still_needs_write() {
    let refused = commit(&[Permission::Read], request(json!([]))).await;
    assert_eq!(refused, Err(ErrorKind::PermissionDenied));
}

#[tokio::test]
async fn permission_is_checked_before_the_content() {
    let mut unknown = request(json!([]));
    unknown.updates.push(Update::default());
    assert_eq!(
        commit(&[Permission::Read], unknown.clone()).await,
        Err(ErrorKind::PermissionDenied)
    );
    assert_eq!(
        commit(&[Permission::Write], unknown).await,
        Err(ErrorKind::UnsupportedUpdate)
    );
}

#[tokio::test]
async fn oversized_commits_are_refused() {
    let writer = [Permission::Write];
    let limits = commit::CommitLimits::default();
    let mut many = request(json!([{"remove_relation": "rel_1"}]));
    many.updates.resize(limits.updates, many.updates[0].clone());
    assert_eq!(commit(&writer, many.clone()).await, Ok(()));
    many.updates.push(many.updates[0].clone());
    assert_eq!(commit(&writer, many).await, Err(ErrorKind::TooLarge));

    let body = |len| request(json!([{"put": {"kind": "Page", "body": "x".repeat(len)}}]));
    assert_eq!(commit(&writer, body(limits.inline_body)).await, Ok(()));
    assert_eq!(
        commit(&writer, body(limits.inline_body + 1)).await,
        Err(ErrorKind::TooLarge)
    );
}

#[tokio::test]
async fn a_query_needs_read_and_a_valid_selection() {
    let check = async |permissions: &[Permission], body: Value| {
        let request: EntryQuery = serde_json::from_value(body).expect("query");
        query::guard().check(entrant(permissions).await, request)
    };
    let permit = check(&[Permission::Read], json!({"page_size": 10}))
        .await
        .expect("valid query");
    assert_eq!(permit.request().page_size, Some(10));
    assert_eq!(permit.caller(), &caller(&[Permission::Read]));
    for (body, error) in [
        (json!({"page_size": 0}), ErrorKind::InvalidQuery),
        (json!({"page_size": 101}), ErrorKind::TooLarge),
    ] {
        let refused = check(&[Permission::Read], body).await.err();
        assert_eq!(refused, Some(error.into()));
    }
    let refused = check(&[Permission::Write], json!({"page_size": 0})).await;
    assert_eq!(refused.err(), Some(ErrorKind::PermissionDenied.into()));
}

#[tokio::test]
async fn a_bad_credential_learns_only_that_it_is_bad() {
    for (error, kind) in [
        (AuthError::Invalid, ErrorKind::Unauthenticated),
        (AuthError::Revoked, ErrorKind::Unauthenticated),
        (AuthError::Expired, ErrorKind::Unauthenticated),
        (AuthError::Unavailable, ErrorKind::Overloaded),
        (AuthError::Timeout(Timeout), ErrorKind::DeadlineExceeded),
    ] {
        let refused = gate(&[], error).enter(&key("other"), deadline()).await;
        assert_eq!(refused.err(), Some(kind.into()));
    }
}

#[tokio::test]
async fn a_tenant_over_its_rate_is_told_how_long_to_wait() {
    let gate = gate(&[Permission::Read], AuthError::Invalid);
    // A failed authentication names no tenant, so it counts against none.
    for _ in 0..RATE.get() {
        assert!(gate.enter(&key("other"), deadline()).await.is_err());
    }
    for _ in 0..RATE.get() {
        assert!(gate.enter(&key("known"), deadline()).await.is_ok());
    }
    let refused = gate.enter(&key("known"), deadline()).await.err();
    assert!(matches!(
        refused,
        Some(Refusal {
            kind: ErrorKind::RateLimited,
            retry_after: Some(wait),
        }) if !wait.is_zero()
    ));
    // The caller gets the wait in whole milliseconds, and never too short.
    for (wait, told) in [(1_500, 2), (250_000, 250)] {
        let refusal = Refusal {
            kind: ErrorKind::RateLimited,
            retry_after: Some(Duration::from_micros(wait)),
        };
        let failure = Failure::from(refusal);
        assert_eq!(failure.kind(), ErrorKind::RateLimited);
        assert_eq!(failure.detail().retry_after_ms, Some(told));
    }
}

#[tokio::test]
async fn a_malformed_request_counts_against_the_rate() {
    let gate = gate(&[Permission::Read], AuthError::Invalid);
    for _ in 0..RATE.get() {
        let entrant = gate.enter(&key("known"), deadline()).await;
        let admitted = query::guard().admit(entrant.expect("within the rate"), b"{");
        let refused = admitted.expect_err("malformed");
        assert_eq!(refused.kind(), ErrorKind::InvalidQuery);
    }
    let refused = gate.enter(&key("known"), deadline()).await.err();
    assert_eq!(
        refused.map(|refusal| refusal.kind),
        Some(ErrorKind::RateLimited)
    );
}

#[tokio::test]
async fn workers_do_not_use_up_a_tenants_rate() {
    let mut worker = caller(&[Permission::Read]);
    worker.principal.kind = PrincipalKind::System;
    let gate = Gate::new(
        Issuer(worker, AuthError::Invalid),
        RateLimit::new(TestClock, RATE),
    );
    for _ in 0..=RATE.get() {
        assert!(gate.enter(&key("known"), deadline()).await.is_ok());
    }
}

#[tokio::test]
async fn a_field_that_a_request_does_not_have_is_refused_by_name() {
    async fn refused<R: Request + DeserializeOwned>(body: &str) -> (ErrorKind, String) {
        // The body is read before the permissions that it needs are known.
        let admitted = Guard::<R>::default().admit(entrant(&[]).await, body.as_bytes());
        let failure = admitted.err().expect("refused");
        let hint = failure.detail().hint.clone();
        (failure.kind(), hint.expect("hint"))
    }
    let put = |field: &str| json!({"updates": [{"put": {"slug": "a", "kind": "Page", field: {"any": {"b": 1}}}}]});
    // Property names are the caller's own.
    let known = put("properties").to_string();
    let writer = entrant(&[Permission::Write]).await;
    let known = Guard::<CommitRequest>::default().admit(writer, known.as_bytes());
    assert_eq!(known.expect("request").request().updates.len(), 1);
    for (body, field) in [
        (put("propertys").to_string(), "updates.0.put.propertys"),
        (r#"{"updates":[{"putt":{}}]}"#.to_owned(), "updates.0.putt"),
        (
            r#"{"tenant":"acme","principal":"alice"}"#.to_owned(),
            "tenant",
        ),
    ] {
        let expected = (ErrorKind::InvalidUpdate, format!("unknown field {field:?}"));
        assert_eq!(refused::<CommitRequest>(&body).await, expected);
    }
    let expected = "unknown field \"steps.0.filter.nmae\"".to_owned();
    let filter = r#"{"steps":[{"filter":{"namespace":"property","nmae":"year"}}]}"#;
    assert_eq!(
        refused::<EntryQuery>(filter).await,
        (ErrorKind::InvalidQuery, expected)
    );
    for body in ["", "{", "[]", "{} {}", r#"{"page_size":"many"}"#] {
        assert_eq!(
            refused::<EntryQuery>(body).await.0,
            ErrorKind::InvalidQuery,
            "{body}"
        );
    }
}
