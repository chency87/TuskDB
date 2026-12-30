//! The commit service over SQLite, blobs in a directory and API keys.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use futures_util::future::join_all;
use futures_util::{Stream, TryStreamExt};
use prost::Message;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tuskdb_blob::traits::{BlobCaps, BlobError, BlobPrefix, BlobStore, ByteStream, PutOutcome};
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    AnchorId, BlobKey, Caller, CommitId, CommitRef, CredentialId, Deadline, EntryId, GrantId,
    Kinds, Name, Origin, Permission, Principal, PrincipalId, PrincipalKind, RelationType,
    RepresentationId, Scopes, Seq, Snapshot, TenantId, UploadId,
};
use tuskdb_contracts::v1::{
    CaptureRequest, CloseSessionRequest, CommitRequest, CommitResponse, ErrorKind,
    OpenSessionRequest, PutBlobStart, ReadRequest, RefreshSessionRequest, SubscribeResponse,
};
use tuskdb_core::Metadata;
use tuskdb_core::commit::{self, CommitLimits, Service};
use tuskdb_core::failure::Failure;
use tuskdb_core::guard::{Gate, Guard, Permit, RateLimit, Request, decode};
use tuskdb_core::query::{self, QueryLimits};
use tuskdb_security::auth::{ApiKeys, Credential, issue};
use tuskdb_security::policy::{Account, Fingerprint, Grant, IssuedCredential, Target};
use tuskdb_sim::{SimClock, blobs, metadata};
use tuskdb_store::conformance::metadata::register;
use tuskdb_store::feed::ChangeEvent;
use tuskdb_store::model::{
    Catalog, CatalogVersion, CitationState, CommitRecord, Entry, IdempotencyKey, KindDefinition,
    RelationDefinition, Representation, RepresentationKey, Revision, Row, RowChange, RowKey,
    SchemaMode, Source, StoredOutcome, Strength,
};
use tuskdb_store::traits::{CommitTx, MetadataStore, Read};
use uuid::Uuid;

const TENANT: TenantId = TenantId(Uuid::from_u128(1));
/// Reads and writes everything.
const EDITOR: u128 = 10;
/// Writes public entries, reads internal ones and sees nothing of secret ones.
const GUEST: u128 = 11;

/// One tenant with its service, composed like a server.
struct World<M, B> {
    dir: tempfile::TempDir,
    clock: SimClock,
    store: Arc<M>,
    blobs: Arc<Broken<B>>,
    service: Service<M, Broken<B>, SimClock, fn() -> Uuid>,
    gate: Gate<ApiKeys<Arc<M>, SimClock>, SimClock>,
}

fn next_id() -> Uuid {
    static NEXT: AtomicU64 = AtomicU64::new(1 << 32);
    Uuid::from_u128(NEXT.fetch_add(1, Ordering::Relaxed).into())
}

fn name(text: &str) -> Name {
    Name::new(text).expect("fixture name")
}

fn caller(id: u128) -> Caller {
    let permissions = [Permission::Read, Permission::Write];
    Caller {
        tenant: TENANT,
        credential: CredentialId(Uuid::from_u128(id)),
        principal: Principal {
            id: PrincipalId(Uuid::from_u128(id)),
            kind: PrincipalKind::Account,
            scopes: Scopes(permissions.map(|p| (p, Kinds::Every)).into()),
        },
    }
}

/// The one key of a test account, which [credential] presents.
fn issued(id: u128) -> RowChange {
    let caller = caller(id);
    let issued = IssuedCredential {
        scopes: caller.principal.scopes,
        expires: UNIX_EPOCH + Duration::from_secs(1 << 40),
        revoked: false,
        fingerprint: Some(key(id).1),
    };
    RowChange::Credential(caller.principal.id, caller.credential, Arc::new(issued))
}

/// Replace the grants of a test account.
fn account(id: u128, grants: &[(Permission, Target)]) -> RowChange {
    let grants = grants.iter().cloned().zip(1..);
    let grants = grants.map(|((permission, target), id)| {
        (GrantId(Uuid::from_u128(id)), Grant { permission, target })
    });
    let account = Account {
        kind: PrincipalKind::Account,
        display_name: "Test".to_owned(),
        disabled: false,
        grants: grants.collect(),
    };
    RowChange::Account(PrincipalId(Uuid::from_u128(id)), Arc::new(account))
}

fn relation(from: &[&str], to: &[&str], symmetric: bool) -> RelationDefinition {
    let kinds = |kinds: &[&str]| kinds.iter().map(|kind| name(kind)).collect();
    RelationDefinition {
        version: 1,
        from_kinds: kinds(from),
        to_kinds: kinds(to),
        strength: Strength::Weak,
        symmetric,
        inverse: None,
        retired: false,
    }
}

fn catalog(version: u64) -> Catalog {
    let kind = |mode| KindDefinition {
        version: 1,
        schema: json!({"type": "object", "properties": {"year": {"type": "integer"}}}),
        interfaces: [].into(),
        mode,
    };
    Catalog {
        version: CatalogVersion(version),
        kinds: [
            (name("Page"), kind(SchemaMode::Enforce)),
            (name("Draft"), kind(SchemaMode::Warn)),
        ]
        .into(),
        labels: [
            ("public", false),
            ("internal", false),
            ("secret", false),
            ("old", true),
        ]
        .map(|(label, retired)| (name(label), retired))
        .into(),
        relations: [
            ("works_with", relation(&["Page"], &["Page"], true)),
            ("about", relation(&["Draft"], &["Page"], false)),
            ("cites", relation(&["Page"], &["Page"], false)),
            (
                "former",
                RelationDefinition {
                    retired: true,
                    ..relation(&["Page"], &["Page"], false)
                },
            ),
        ]
        .map(|(kind, known)| (RelationType(name(kind)), known))
        .into(),
        ..Catalog::default()
    }
}

/// Blobs that can stop an upload before its bytes arrive, or answer slowly.
struct Broken<B> {
    inner: B,
    stop: AtomicBool,
    slow: AtomicBool,
}

impl<B: BlobStore> BlobStore for Broken<B> {
    fn capabilities(&self) -> BlobCaps {
        self.inner.capabilities()
    }
    async fn put_if_absent(
        &self,
        key: &BlobKey,
        body: ByteStream,
        len: u64,
        d: Deadline,
    ) -> Result<PutOutcome, BlobError> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(BlobError::Unavailable);
        }
        self.inner.put_if_absent(key, body, len, d).await
    }
    async fn get(
        &self,
        key: &BlobKey,
        range: Option<Range<u64>>,
        d: Deadline,
    ) -> Result<ByteStream, BlobError> {
        self.inner.get(key, range, d).await
    }
    async fn head(&self, key: &BlobKey, d: Deadline) -> Result<Option<u64>, BlobError> {
        if self.slow.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        self.inner.head(key, d).await
    }
    async fn delete(&self, key: &BlobKey, d: Deadline) -> Result<(), BlobError> {
        self.inner.delete(key, d).await
    }
    fn list(
        &self,
        prefix: &BlobPrefix,
        d: Deadline,
    ) -> impl Stream<Item = Result<BlobKey, BlobError>> + Send {
        self.inner.list(prefix, d)
    }
}

/// Defaults, with less room for bodies.
fn limits() -> CommitLimits {
    CommitLimits {
        bytes: 1 << 20,
        ..CommitLimits::default()
    }
}

async fn world() -> World<impl Metadata, impl BlobStore> {
    use Permission::{Read, Write};
    let clock = SimClock::new(UNIX_EPOCH);
    let dir = tempfile::tempdir().expect("database directory");
    let store = Arc::new(metadata(dir.path(), clock).await.expect("metadata"));
    let blobs = Arc::new(Broken {
        inner: blobs(dir.path(), clock).expect("blob store"),
        stop: AtomicBool::new(false),
        slow: AtomicBool::new(false),
    });
    let page = |label| Target::Entries {
        kind: Some(name("Page")),
        label: name(label),
    };
    let guest = [
        (Read, page("public")),
        (Read, page("internal")),
        (Write, page("public")),
    ];
    let changes = vec![
        RowChange::Catalog(Arc::new(catalog(1))),
        account(EDITOR, &[(Read, Target::Tenant), (Write, Target::Tenant)]),
        account(GUEST, &guest),
        issued(EDITOR),
        issued(GUEST),
    ];
    let rate = NonZeroU32::new(1_000_000).expect("positive rate");
    let world = World {
        dir,
        clock,
        service: Service::new(
            store.clone(),
            blobs.clone(),
            clock,
            next_id as fn() -> Uuid,
            limits(),
        ),
        gate: Gate::new(
            ApiKeys::new(store.clone(), clock),
            RateLimit::new(clock, rate),
        ),
        store,
        blobs,
    };
    // A server runs each commit as a task of its own.
    spawnable(&world.commit(EDITOR, Value::Null));
    register(&*world.store, TENANT, world.deadline()).await;
    world.seed(changes).await;
    world
}

fn spawnable(_: &impl Send) {}

fn key(id: u128) -> (Credential, Fingerprint) {
    let caller = caller(id);
    let secret = [id as u8; 32].into();
    issue(
        caller.tenant,
        caller.principal.id,
        caller.credential,
        &secret,
    )
}

fn credential(id: u128) -> Credential {
    key(id).0
}

impl<M: Metadata, B: BlobStore> World<M, B> {
    fn deadline(&self) -> Deadline {
        Deadline(self.clock.now() + Duration::from_secs(30))
    }

    async fn locked(&self) -> (M::Tx, Seq) {
        let tx = self.store.begin(TENANT, self.deadline()).await;
        let mut tx = tx.expect("begin");
        let head = tx.lock_head().await.expect("lock");
        (tx, head)
    }

    /// Write rows that the service cannot write yet.
    async fn seed(&self, changes: Vec<RowChange>) {
        let (tx, head) = self.locked().await;
        self.publish(tx, head, changes).await;
    }

    /// Store bytes as an upload would.
    async fn upload(&self, body: &[u8]) -> BlobKey {
        let key = BlobKey {
            tenant: TENANT,
            sha256: Sha256::digest(body).into(),
        };
        let (size, d) = (body.len() as u64, self.deadline());
        let stream = tuskdb_blob::traits::bytes(body.to_vec());
        let stored = self.blobs.put_if_absent(&key, stream, size, d).await;
        stored.expect("stored bytes");
        let until = self.clock.wall_time() + Duration::from_secs(60);
        let held = self.store.hold_blobs(TENANT, &[key], until, d).await;
        held.expect("held bytes");
        key
    }

    /// Upload bytes and return the ID that names them in requests.
    async fn named(&self, body: &[u8]) -> String {
        let key = self.upload(body).await;
        let until = self.clock.wall_time() + Duration::from_secs(60);
        let (id, d) = (UploadId(next_id()), self.deadline());
        let id = self.store.hold_upload(key, id, until, d).await;
        id.expect("upload ID").0.to_string()
    }

    /// Record a revision of a source whose raw bytes are its text, in one page.
    async fn capture(&self, source: EntryId, number: u64, text: &str) {
        let blob = self.upload(text.as_bytes()).await;
        let mut changes = Vec::new();
        if number == 1 {
            changes.push(Row::Source(Source {
                entry: source,
                origin: Origin::new(source.0.to_string()).expect("origin"),
            }));
        }
        changes.push(Row::Revision(Revision {
            source,
            number,
            blob,
            media_type: "text/plain".to_owned(),
            size: text.len() as u64,
            captured: UNIX_EPOCH,
            captured_by: PrincipalId(Uuid::from_u128(EDITOR)),
        }));
        let changes = changes.into_iter().map(|row| RowChange::Put(Arc::new(row)));
        self.seed(changes.collect()).await;
        self.extract(text, 1..=1).await;
    }

    /// Insert what some versions of an extractor made from raw bytes that are plain text.
    async fn extract(&self, text: &str, versions: RangeInclusive<u32>) {
        let blob = self.upload(text.as_bytes()).await;
        let made = versions.map(|version| Representation {
            id: RepresentationId(next_id()),
            key: RepresentationKey {
                input: blob.sha256,
                producer: name("text"),
                version: name(&version.to_string()),
                config: name("none"),
            },
            text: blob,
            layout: None,
            extracted: BTreeMap::new(),
        });
        let made = made.map(|made| RowChange::Put(Arc::new(Row::Representation(made))));
        self.seed(made.collect()).await;
    }

    async fn publish(&self, mut tx: M::Tx, head: Seq, changes: Vec<RowChange>) {
        let at = CommitRef {
            seq: Seq(head.0 + 1),
            id: CommitId(next_id()),
        };
        let author = caller(EDITOR);
        let record = CommitRecord {
            principal: author.principal.id,
            credential: author.credential,
            session: None,
            base: head,
            seen_own: vec![],
            catalog: tx.catalog_version().await.expect("catalog version"),
            created: self.clock.wall_time(),
            message: None,
            outcome: StoredOutcome {
                key: IdempotencyKey {
                    requester: author.principal.id,
                    name: name(&at.id.0.to_string()),
                },
                request_hash: [0; 32],
                commit: Some(at),
                base: head,
                results: vec![],
            },
        };
        let event = ChangeEvent {
            tenant: TENANT,
            at,
            payload: [].into(),
        };
        let blobs = changes.iter().flat_map(|change| match change {
            RowChange::Put(row) => match &**row {
                Row::Revision(revision) => vec![revision.blob],
                Row::Representation(made) => vec![made.text],
                _ => vec![],
            },
            _ => vec![],
        });
        let blobs: Vec<_> = blobs.collect();
        tx.reserve_blobs(&blobs).await.expect("stored blobs");
        tx.put_commit(&record).await.expect("record");
        tx.write(at.seq, &changes).await.expect("rows");
        tx.append_outbox(&event).await.expect("event");
        tx.advance_head(at.seq).await.expect("head");
        tx.commit().await.expect("publish");
    }

    async fn permit<R: Request>(&self, id: u128, guard: Guard<R>, request: R) -> Permit<R> {
        let entrant = self.gate.enter(&credential(id), self.deadline()).await;
        guard
            .check(entrant.expect("known caller"), request)
            .expect("admitted request")
    }

    async fn commit(&self, id: u128, request: Value) -> Result<CommitResponse, Failure> {
        let request: CommitRequest = decoded(request);
        let guard = commit::guard(limits());
        let permit = self.permit(id, guard, request).await;
        self.service.commit(permit, self.deadline()).await
    }

    /// Commit updates on top of `base` with a fresh key.
    async fn update(&self, id: u128, base: u64, updates: Value) -> Result<CommitResponse, Failure> {
        let key = next_id().to_string();
        let request = json!({"base": {"seq": base}, "updates": updates, "idempotency_key": key});
        self.commit(id, request).await
    }

    async fn head(&self) -> u64 {
        let head = self.store.applied_head(TENANT, self.deadline()).await;
        head.expect("head").map_or(0, |at| at.seq.0)
    }

    async fn session(&self, id: u128, seconds: i64) -> String {
        let request: OpenSessionRequest = decoded(json!({"ttl": format!("{seconds}s")}));
        let permit = self.permit(id, Guard::default(), request).await;
        let opened = self.service.open_session(permit, self.deadline()).await;
        opened.expect("session").session
    }

    async fn refresh(&self, id: u128, session: &str) -> Result<Option<u64>, Failure> {
        let session = session.to_owned();
        let permit = self
            .permit(id, Guard::default(), RefreshSessionRequest { session })
            .await;
        let refreshed = self.service.refresh_session(permit, self.deadline()).await;
        refreshed.map(|response| response.base.map(|base| base.seq))
    }

    async fn entry(&self, id: &str) -> Entry {
        let snapshot = Snapshot {
            tenant: TENANT,
            base: Seq(self.head().await),
            own: vec![],
        };
        let read = Read {
            snapshot: &snapshot,
            caller: &caller(EDITOR),
        };
        let id = EntryId(id.parse().expect("entry ID"));
        let row = self.store.entry(read, id, self.deadline()).await;
        match &*row.expect("read").expect("live entry").row {
            Row::Entry(entry) => entry.clone(),
            other => panic!("not an entry: {other:?}"),
        }
    }

    async fn body(&self, entry: &Entry) -> Vec<u8> {
        let key = entry.body.expect("body");
        let chunks = self.blobs.get(&key, None, self.deadline()).await;
        let chunks: Vec<_> = chunks.expect("blob").try_collect().await.expect("bytes");
        chunks.concat()
    }

    /// The event of a commit in its JSON form.
    async fn event(&self, seq: u64) -> Value {
        let events = self.store.read(TENANT, Seq(seq), 1, self.deadline()).await;
        let event = events.expect("outbox").pop().expect("event");
        let event = SubscribeResponse::decode(&*event.payload).expect("payload");
        assert_eq!(event.seq, seq);
        serde_json::to_value(event.events).expect("JSON")
    }

    async fn citation(&self, entry: EntryId) -> CitationState {
        let (mut tx, _) = self.locked().await;
        let citations = tx.citations(entry).await.expect("citations");
        citations.first().expect("one citation").state
    }
}

fn kind<T>(result: Result<T, Failure>) -> ErrorKind {
    result.map(|_| ()).expect_err("refused").kind()
}

fn decoded<R: Request + DeserializeOwned>(request: Value) -> R {
    decode(request.to_string().as_bytes()).expect("request")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn revision(source: EntryId, number: u64) -> String {
    format!("{}/r{number}", source.0)
}

fn create(slug: &str) -> Value {
    json!([{"put": {"slug": slug, "kind": "Page"}}])
}

#[tokio::test(start_paused = true)]
async fn one_commit_applies_its_updates_in_order() {
    let world = world().await;
    let body = "Café\n\nPilot lines start in 2027.";
    let updates = json!([
        {"put": {"slug": "northwind", "kind": "Page", "body": body, "properties": {"year": 2026},
            "blocks": [{"id": "title", "start": 0, "end": 5}, {"id": "b8", "start": 7, "end": 33}]}},
        {"set_properties": {"entry": {"name": "northwind"},
            "patch": {"site": {"city": "Turin", "zip": null}, "year": 2027.0}}},
        {"put": {"slug": "empty", "kind": "Page", "access_label": "public"}},
    ]);
    let made = world.update(EDITOR, 0, updates).await.expect("commit");
    assert_eq!(made.commit.as_ref().map(|at| at.seq), Some(2));
    assert_eq!(made.snapshot, None);
    assert_eq!(
        made.assigned_ids,
        ["northwind", "empty"].map(|slug| made.entries[slug].clone())
    );

    let page = world.entry(&made.entries["northwind"]).await;
    assert_eq!(page.label.as_str(), "default");
    let properties = serde_json::to_string(&page.properties).expect("JSON");
    assert_eq!(properties, r#"{"site":{"city":"Turin"},"year":2027}"#);
    assert_eq!(page.blocks.len(), 2);
    assert_eq!(world.body(&page).await, body.as_bytes());
    let empty = world.entry(&made.entries["empty"]).await;
    assert_eq!((empty.label.as_str(), empty.body), ("public", None));

    let events = world.event(2).await;
    let created: Vec<_> = events.as_array().expect("events").iter().collect();
    assert_eq!(created.len(), 2);
    assert_eq!(created[0]["entry_created"]["slug"], "northwind");

    // The patch keeps body and map; the put drops the map that it does not repeat.
    let id = &made.entries["northwind"];
    let patch = json!([{"set_properties": {"entry": {"entry_id": id}, "patch": {"site": null}}}]);
    world.update(EDITOR, 2, patch).await.expect("patch");
    let patched = world.entry(id).await;
    assert_eq!((&patched.blocks, patched.body), (&page.blocks, page.body));
    assert_eq!(
        world.event(3).await[0]["entry_updated"]["changed_parts"],
        json!(["properties"])
    );
    let upload = world.named(body.as_bytes()).await;
    let mut again = json!([{"put": {"entry_id": id, "kind": "Page", "upload": upload,
        "blocks": [{"id": "b8", "start": 7, "end": 33}]}}]);
    let replaced = world
        .update(EDITOR, 3, again.clone())
        .await
        .expect("replace");
    assert!(replaced.assigned_ids.is_empty() && replaced.entries.is_empty());
    let replaced = world.entry(id).await;
    assert_eq!(replaced.body, page.body);
    assert_eq!(replaced.blocks, page.blocks[1..]);
    again[0]["put"]
        .as_object_mut()
        .expect("put")
        .remove("blocks");
    world.update(EDITOR, 4, again).await.expect("replace");
    assert!(world.entry(id).await.blocks.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_retry_returns_the_first_result() {
    let world = world().await;
    let session = world.session(EDITOR, 60).await;
    let request =
        |slug: &str| json!({"session": session, "idempotency_key": "w-1", "updates": create(slug)});
    let first = world.commit(EDITOR, request("page")).await.expect("commit");
    assert!(first.snapshot.is_some());
    // Later commits, a refresh and the end of the session do not change the answer.
    world
        .update(EDITOR, 2, create("other"))
        .await
        .expect("commit");
    assert_eq!(world.refresh(EDITOR, &session).await, Ok(Some(3)));
    assert_eq!(
        world.commit(EDITOR, request("page")).await,
        Ok(first.clone())
    );
    tokio::time::sleep(Duration::from_secs(61)).await;
    assert_eq!(world.commit(EDITOR, request("page")).await, Ok(first));
    assert_eq!(world.head().await, 3);
    let changed = world.commit(EDITOR, request("changed")).await;
    assert_eq!(kind(changed), ErrorKind::IdempotencyMismatch);
    // Another principal's key of the same name is a different key.
    let other = json!({"base": {"seq": 3}, "idempotency_key": "w-1", "updates":
        [{"put": {"slug": "guest", "kind": "Page", "access_label": "public"}}]});
    world.commit(GUEST, other).await.expect("own key");
}

#[tokio::test(start_paused = true)]
async fn racing_retries_commit_once() {
    let world = world().await;
    let request = json!({"base": {"seq": 1}, "idempotency_key": "w-1", "updates": create("page")});
    let calls = (0..8).map(|_| world.commit(EDITOR, request.clone()));
    let answers = join_all(calls).await;
    assert!(answers[0].is_ok());
    assert!(answers.iter().all(|answer| *answer == answers[0]));
    assert_eq!(world.head().await, 2);
}

#[tokio::test(start_paused = true)]
async fn the_second_writer_of_an_entry_is_refused() {
    let world = world().await;
    let made = world.update(EDITOR, 1, create("page")).await.expect("page");
    let id = &made.entries["page"];
    let edit = |year: u64| json!([{"set_properties": {"entry": {"name": "page"}, "patch": {"year": year}}}]);
    let [first, second] = [
        world.session(EDITOR, 60).await,
        world.session(EDITOR, 60).await,
    ];
    let write = async |context: Value, updates: Value| {
        let mut request = context;
        request["idempotency_key"] = next_id().to_string().into();
        request["updates"] = updates;
        world.commit(EDITOR, request).await
    };
    let won = write(json!({"session": first}), edit(1))
        .await
        .expect("winner");
    let lost = write(json!({"session": second}), edit(2))
        .await
        .expect_err("loser");
    let detail = lost.detail();
    assert_eq!(lost.kind(), ErrorKind::WriteConflict);
    assert_eq!(detail.entry.as_ref(), Some(id));
    assert_eq!((detail.changed_at, detail.base), (Some(3), Some(2)));

    assert_eq!(world.refresh(EDITOR, &second).await, Ok(Some(3)));
    write(json!({"session": second}), edit(2))
        .await
        .expect("after refresh");

    // The first session has seen its own commit, but not the one of the second.
    let stale = write(json!({"snapshot": won.snapshot}), edit(3)).await;
    assert_eq!(
        stale.expect_err("unseen commit").detail().changed_at,
        Some(4)
    );
    assert_eq!(world.entry(id).await.properties["year"], 2);
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_carries_the_own_commits_its_writer_saw() {
    let world = world().await;
    let session = world.session(EDITOR, 60).await;
    let edit = |context: Value, year: u64| {
        let mut request = context;
        request["idempotency_key"] = year.to_string().into();
        request["updates"] =
            json!([{"set_properties": {"entry": {"name": "page"}, "patch": {"year": year}}}]);
        world.commit(EDITOR, request)
    };
    let start = json!({"session": session, "idempotency_key": "0", "updates": create("page")});
    let made = world.commit(EDITOR, start).await.expect("create");
    // The bare session says nothing about having read the first commit.
    let blind = edit(json!({"session": session}), 1).await;
    assert_eq!(kind(blind), ErrorKind::WriteConflict);
    let second = edit(json!({"snapshot": made.snapshot}), 2)
        .await
        .expect("second");
    let third = edit(json!({"snapshot": second.snapshot}), 3)
        .await
        .expect("third");
    let stale = edit(json!({"snapshot": second.snapshot}), 4).await;
    assert_eq!(kind(stale), ErrorKind::WriteConflict);

    let forged = edit(json!({"snapshot": "bm9wZQ"}), 5).await;
    assert_eq!(kind(forged), ErrorKind::InvalidCursor);
    let request =
        json!({"snapshot": third.snapshot, "idempotency_key": "x", "updates": create("x")});
    assert_eq!(
        kind(world.commit(GUEST, request).await),
        ErrorKind::PermissionDenied
    );

    world.refresh(EDITOR, &session).await.expect("refresh");
    let moved = edit(json!({"snapshot": third.snapshot}), 6).await;
    assert_eq!(kind(moved), ErrorKind::PreconditionFailed);
    let close = CloseSessionRequest {
        session: session.clone(),
    };
    let permit = world.permit(EDITOR, Guard::default(), close).await;
    world
        .service
        .close_session(permit, world.deadline())
        .await
        .expect("close");
    let closed = edit(json!({"session": session}), 7).await;
    assert_eq!(kind(closed), ErrorKind::SessionExpired);
}

#[tokio::test(start_paused = true)]
async fn citations_follow_the_text_of_their_block() {
    let world = world().await;
    let put = |target: Value, body: &str, id: &str| {
        let mut put = json!({"kind": "Page", "body": body,
            "blocks": [{"id": id, "start": 3, "end": body.len()}]});
        put.as_object_mut()
            .expect("object")
            .extend(target.as_object().expect("object").clone());
        json!([{"put": put}])
    };
    let made = world.update(
        EDITOR,
        1,
        put(json!({"slug": "page"}), "1. Cells reach 450.", "b7"),
    );
    let made = made.await.expect("page");
    let source = world
        .update(EDITOR, 2, create("report"))
        .await
        .expect("source");
    let id = made.entries["page"].clone();
    let page = world.entry(&id).await;
    let source = EntryId(source.entries["report"].parse().expect("ID"));
    world.capture(source, 1, "Cells reach 450.").await;
    let cite = json!([{"cite": {"entry": {"name": "page"}, "block": "b7", "quote":
        {"source": source.0, "revision": revision(source, 1), "quote": "reach 450"}}}]);
    let cited = world.update(EDITOR, 4, cite).await.expect("citation");
    let anchor = &cited.anchors[0];

    let target = json!({"entry_id": id});
    let steps = [
        // The block moved and its line breaks changed. The words did not.
        ("A. Cells  reach\n450.", "b7", CitationState::Current, None),
        (
            "1. Cells reach 500.",
            "b7",
            CitationState::Stale,
            Some("citation_stale"),
        ),
        ("1. Cells reach 510.", "b7", CitationState::Stale, None),
        (
            "1. Cells reach 510.",
            "b9",
            CitationState::Dropped,
            Some("citation_dropped"),
        ),
        (
            "1. Cells reach 450.",
            "b7",
            CitationState::Current,
            Some("citation_current"),
        ),
    ];
    for (body, block, state, event) in steps {
        let head = world.head().await;
        let updates = put(target.clone(), body, block);
        world.update(EDITOR, head, updates).await.expect("edit");
        assert_eq!(world.citation(page.id).await, state, "{body}");
        let events = world.event(head + 1).await;
        let found = events.as_array().expect("events").get(1);
        let expected = event.map(|event| {
            let change = json!({"entry": id, "block": "b7", "anchors": [anchor]});
            json!({ event: change })
        });
        assert_eq!(found, expected.as_ref(), "{body}");
    }
    // Several updates in one commit announce only the final state, here unchanged.
    let head = world.head().await;
    let mut updates = put(target.clone(), "1. Cells reach 1.", "b7");
    let back = put(target, "1. Cells reach 450.", "b7");
    updates.as_array_mut().expect("list").push(back[0].clone());
    world.update(EDITOR, head, updates).await.expect("edit");
    assert_eq!(
        world.event(head + 1).await.as_array().map(Vec::len),
        Some(1)
    );
}

#[tokio::test(start_paused = true)]
async fn writers_touch_only_what_they_may() {
    let world = world().await;
    let page = |slug: &str, label: &str| json!({"put": {"slug": slug, "kind": "Page", "access_label": label}});
    let pages = json!([
        page("open", "public"),
        page("inside", "internal"),
        page("hidden", "secret")
    ]);
    let made = world.update(EDITOR, 1, pages).await.expect("pages");
    let edit =
        |slug: &str| json!([{"set_properties": {"entry": {"name": slug}, "patch": {"year": 1}}}]);
    world
        .update(GUEST, 2, edit("open"))
        .await
        .expect("public page");
    // The entry changed since base 1, and its label still decides first.
    let denied = world
        .update(GUEST, 1, edit("inside"))
        .await
        .expect_err("no write grant");
    assert_eq!(denied.kind(), ErrorKind::PermissionDenied);
    assert_eq!(
        denied.detail().entry.as_ref(),
        Some(&made.entries["inside"])
    );
    // A hidden entry looks exactly like one that does not exist, by name and by ID.
    let missing = world
        .update(GUEST, 3, edit("nothing"))
        .await
        .expect_err("missing");
    let hidden = world
        .update(GUEST, 1, edit("hidden"))
        .await
        .expect_err("hidden");
    assert_eq!(hidden, missing);
    assert_eq!(hidden.kind(), ErrorKind::NotFound);
    let at = json!({"entry": {"entry_id": made.entries["hidden"]}, "commit": {"seq": 1}});
    let probe = json!({"base": {"seq": 3}, "idempotency_key": "probe",
        "preconditions": [{"entry_at": at}], "updates": edit("open")});
    assert_eq!(kind(world.commit(GUEST, probe).await), ErrorKind::NotFound);

    // Neither a new nor an existing entry can get a label the writer does not hold.
    let new = json!([page("mine", "secret")]);
    assert_eq!(
        kind(world.update(GUEST, 3, new).await),
        ErrorKind::PermissionDenied
    );
    let relabel = json!([{"put": {"entry_id": made.entries["open"], "kind": "Page",
        "access_label": "internal"}}]);
    assert_eq!(
        kind(world.update(GUEST, 3, relabel).await),
        ErrorKind::PermissionDenied
    );
    assert_eq!(world.head().await, 3);
}

#[tokio::test(start_paused = true)]
async fn a_refused_commit_leaves_nothing() {
    let world = world().await;
    let made = world.update(EDITOR, 1, create("page")).await.expect("page");
    let id = &made.entries["page"];
    // Bytes that are there, named by their hash.
    world.named(b"stored").await;
    let hash = format!("sha256:{}", hex(&Sha256::digest("stored")));
    let body = |blocks: Value| json!({"put": {"slug": "x", "kind": "Page", "body": "é", "blocks": blocks}});
    let refusals = [
        (
            json!({"put": {"slug": "page", "kind": "Page"}}),
            ErrorKind::NameTaken,
        ),
        (
            json!({"put": {"slug": "Bad Slug", "kind": "Page"}}),
            ErrorKind::InvalidUpdate,
        ),
        (
            json!({"put": {"slug": "x".repeat(256), "kind": "Page"}}),
            ErrorKind::InvalidUpdate,
        ),
        (
            json!({"put": {"slug": "x", "kind": "Unknown"}}),
            ErrorKind::NotFound,
        ),
        (
            json!({"put": {"slug": "x", "kind": "Page", "access_label": "old"}}),
            ErrorKind::NotFound,
        ),
        (
            json!({"put": {"slug": "x", "kind": "Page", "upload": hash}}),
            ErrorKind::BlobMissing,
        ),
        (
            json!({"put": {"slug": "x", "kind": "Page", "upload": Uuid::from_u128(9)}}),
            ErrorKind::BlobMissing,
        ),
        (
            json!({"put": {"slug": "x", "kind": "Page", "properties": {"year": "soon"}}}),
            ErrorKind::SchemaViolation,
        ),
        (
            json!({"put": {"entry_id": Uuid::from_u128(9), "kind": "Page"}}),
            ErrorKind::NotFound,
        ),
        (
            body(json!([{"id": "a", "start": 0, "end": 1}])),
            ErrorKind::InvalidUpdate,
        ),
        (
            json!({"move": {"slug": "elsewhere"}}),
            ErrorKind::UnsupportedUpdate,
        ),
    ];
    for (update, expected) in refusals {
        // The first update is fine, and still must not land.
        let first = json!({"set_properties": {"entry": {"entry_id": id}, "patch": {"year": 1}}});
        let refused = world
            .update(EDITOR, 2, json!([first, update.clone()]))
            .await;
        assert_eq!(kind(refused), expected, "{update}");
    }
    let conditions = [
        (json!({"absent": "page"}), ErrorKind::PreconditionFailed),
        (
            json!({"entry_at": {"entry": {"name": "page"}, "commit": {"seq": 1}}}),
            ErrorKind::PreconditionFailed,
        ),
        (
            json!({"entry_at": {"entry": {"name": "page"}, "commit": {"seq": 9}}}),
            ErrorKind::NotFound,
        ),
    ];
    let with = |condition: Value| {
        json!({"base": {"seq": 2}, "idempotency_key": "conditional", "updates": create("x"),
            "preconditions": [condition, {"absent": "x"}]})
    };
    for (condition, expected) in conditions {
        let refused = world.commit(EDITOR, with(condition.clone())).await;
        assert_eq!(kind(refused), expected, "{condition}");
    }
    assert_eq!(
        kind(world.update(EDITOR, 3, create("x")).await),
        ErrorKind::NotFound
    );
    assert_eq!(world.head().await, 2);
    assert!(world.entry(id).await.properties.is_empty());

    // Refusals leave the key free. A kind that only warns accepts the write.
    let id = &made.commit.expect("commit").id;
    let holds = json!({"entry_at": {"entry": {"name": "page"}, "commit": {"id": id}}});
    world
        .commit(EDITOR, with(holds))
        .await
        .expect("conditions hold");
    let draft =
        json!([{"put": {"slug": "draft", "kind": "Draft", "properties": {"year": "soon"}}}]);
    let warned = world.update(EDITOR, 3, draft).await.expect("warning only");
    assert_eq!(warned.warnings.len(), 1);
    assert!(warned.warnings[0].starts_with("draft: /year"));
}

#[tokio::test(start_paused = true)]
async fn a_catalog_change_during_preparation_is_noticed() {
    let world = world().await;
    let mut strict = catalog(2);
    strict.kinds.remove(&name("Draft"));
    // Both writers load the first catalog and then wait for the lock.
    let (tx, head) = world.locked().await;
    let gone = world.update(
        EDITOR,
        1,
        json!([{"put": {"slug": "gone", "kind": "Draft"}}]),
    );
    let kept = world.update(EDITOR, 1, create("kept"));
    let change = async {
        tokio::time::sleep(Duration::from_millis(1)).await;
        let changes = vec![RowChange::Catalog(Arc::new(strict))];
        world.publish(tx, head, changes).await;
    };
    let (gone, kept, ()) = futures_util::future::join3(gone, kept, change).await;
    assert_eq!(kind(gone), ErrorKind::NotFound);
    let kept = kept.expect("its kind is still there").commit;
    assert_eq!(kept.map(|at| at.seq), Some(3));
}

#[tokio::test(start_paused = true)]
async fn an_interrupted_upload_can_be_collected_and_repeated() {
    let world = world().await;
    let update = json!([{"put": {"slug": "page", "kind": "Page", "body": "text"}}]);
    world.blobs.stop.store(true, Ordering::Relaxed);
    let stopped = world.update(EDITOR, 1, update.clone()).await;
    assert_eq!(kind(stopped), ErrorKind::Overloaded);
    // Whatever arrived has a record, so a collector finds it once its hold has passed.
    let key = BlobKey {
        tenant: TENANT,
        sha256: Sha256::digest("text").into(),
    };
    let lease = Duration::from_secs(60);
    let claim = || world.store.claim_blob(key, lease, world.deadline());
    assert_eq!(claim().await, Ok(false));
    tokio::time::sleep(Duration::from_secs(31)).await;
    assert_eq!(claim().await, Ok(true));
    let finished = world.store.finish_delete(key, world.deadline()).await;
    finished.expect("collected");
    world.blobs.stop.store(false, Ordering::Relaxed);
    let made = world.update(EDITOR, 1, update).await.expect("commit");
    let page = world.entry(&made.entries["page"]).await;
    assert_eq!(world.body(&page).await, b"text");
}

#[tokio::test(start_paused = true)]
async fn all_bodies_of_a_commit_share_one_limit() {
    let world = world().await;
    let body = "x".repeat(limits().inline_body);
    let puts = |count: u64| {
        let put = |n| json!({"put": {"slug": format!("p{n}"), "kind": "Page", "body": body}});
        (0..count).map(put).collect::<Value>()
    };
    let most = limits().bytes / limits().inline_body as u64;
    let refused = world.update(EDITOR, 1, puts(most + 1)).await;
    assert_eq!(kind(refused), ErrorKind::TooLarge);
    world
        .update(EDITOR, 1, puts(most))
        .await
        .expect("within the limit");

    // An upload counts each time it is named, because it is read each time.
    let upload = world.named(&vec![b'x'; 600_000]).await;
    let named = |slug| json!({"put": {"slug": slug, "kind": "Page", "upload": upload}});
    let base = world.head().await;
    world
        .update(EDITOR, base, json!([named("one")]))
        .await
        .expect("once");
    let twice = world.now_all(json!([named("two"), named("three")])).await;
    assert_eq!(kind(twice), ErrorKind::TooLarge);

    // Source text has the same limit, over all citations together.
    let mut sources = Vec::new();
    for (slug, letter) in [("first", "a"), ("second", "b")] {
        let text = format!("quote {}", letter.repeat(600_000));
        sources.push(world.report(slug, "default", &text).await);
    }
    let note = page(&json!({"slug": "note"}), "text");
    world.now(EDITOR, note).await.expect("page");
    let cite = |source| quote("note", source, 1, "quote");
    world
        .now(EDITOR, cite(sources[0]))
        .await
        .expect("one source");
    let both = world
        .now_all(json!([cite(sources[0]), cite(sources[1])]))
        .await;
    assert_eq!(kind(both), ErrorKind::TooLarge);
}

#[tokio::test(start_paused = true)]
async fn concurrent_increments_are_never_lost() {
    let world = world().await;
    let made = world.update(EDITOR, 1, create("page")).await.expect("page");
    let id = &made.entries["page"];
    let increment = async || {
        let session = world.session(EDITOR, 60).await;
        for _ in 0..3 {
            loop {
                world.refresh(EDITOR, &session).await.expect("refresh");
                let year = world.entry(id).await.properties.get("year").cloned();
                let next = year.and_then(|year| year.as_u64()).unwrap_or(0) + 1;
                let write = json!({"session": session, "idempotency_key": next_id().to_string(),
                    "updates": [{"set_properties": {"entry": {"entry_id": id},
                        "patch": {"year": next}}}]});
                match world.commit(EDITOR, write).await {
                    Ok(_) => break,
                    Err(refused) => assert_eq!(refused.kind(), ErrorKind::WriteConflict),
                }
            }
        }
    };
    join_all((0..4).map(|_| increment())).await;
    assert_eq!(world.entry(id).await.properties["year"], 12);
}

/// An update that joins two entries given by slug.
fn link(kind: &str, from: &str, to: &str) -> Value {
    json!({"add_relation": {"type": kind, "from": {"name": from}, "to": {"name": to}}})
}

fn pages(slugs: &[&str]) -> Value {
    let put = |slug| json!({"put": {"slug": slug, "kind": "Page"}});
    slugs.iter().map(put).collect()
}

#[tokio::test(start_paused = true)]
async fn a_relation_joins_entries_old_and_new() {
    let world = world().await;
    let made = world.update(EDITOR, 1, pages(&["northwind", "quantum"]));
    let made = made.await.expect("pages");
    let [northwind, quantum] = ["northwind", "quantum"].map(|slug| &made.entries[slug]);
    let request = json!({"base": {"seq": 2}, "idempotency_key": "link", "updates": [
        {"put": {"slug": "note", "kind": "Draft"}},
        link("about", "note", "northwind"),
        {"add_relation": {"type": "cites", "from": {"entry_id": quantum},
            "to": {"entry_id": northwind}, "properties": {"since": 2026}}},
    ]});
    let linked = world
        .commit(EDITOR, request.clone())
        .await
        .expect("relations");
    // Every new ID in update order; only the entry has a name.
    let ids = &linked.assigned_ids;
    assert_eq!((ids.len(), linked.entries.len()), (3, 1));
    assert_eq!(ids[0], linked.entries["note"]);
    let events = world.event(3).await;
    let added = |id: usize, kind: &str, from: &str, to: &str| {
        json!({"relation_added":
            {"relation_id": ids[id], "type": kind, "from": from, "to": to}})
    };
    // Neither end of the second relation has a new version.
    assert_eq!(events.as_array().map(Vec::len), Some(3));
    assert_eq!(events[1], added(1, "about", &ids[0], northwind));
    assert_eq!(events[2], added(2, "cites", quantum, northwind));

    let [from, to] = [quantum, northwind].map(|id| EntryId(id.parse().expect("ID")));
    let (mut tx, _) = world.locked().await;
    let stored = tx
        .relation_between(&RelationType(name("cites")), from, to)
        .await;
    let stored = stored.expect("lookup").expect("relation");
    assert_eq!(stored.id.0.to_string(), ids[2]);
    assert_eq!(stored.properties["since"], 2026);
    drop(tx);
    assert_eq!(world.commit(EDITOR, request).await, Ok(linked));
}

#[tokio::test(start_paused = true)]
async fn the_same_two_entries_are_joined_once() {
    let world = world().await;
    let made = world
        .update(EDITOR, 1, pages(&["a", "b", "c"]))
        .await
        .expect("pages");
    let both = json!([link("works_with", "a", "b"), link("works_with", "b", "a")]);
    let twice = world.update(EDITOR, 2, both).await;
    assert_eq!(kind(twice), ErrorKind::RelationExists);
    let add = |base, kind, from, to| world.update(EDITOR, base, json!([link(kind, from, to)]));
    let first = add(2, "works_with", "b", "a").await.expect("first");

    // A writer who has not seen the first relation must look again, in either direction.
    let unseen = add(2, "works_with", "a", "b").await.expect_err("conflict");
    assert_eq!(unseen.kind(), ErrorKind::WriteConflict);
    assert_eq!(unseen.detail().changed_at, Some(3));
    let seen = add(3, "works_with", "a", "b").await.expect_err("exists");
    assert_eq!(seen.kind(), ErrorKind::RelationExists);
    let hint = seen.detail().hint.clone().expect("hint");
    assert!(hint.contains(&first.assigned_ids[0]));
    // Direction matters for a type that is not symmetric.
    add(3, "cites", "a", "b").await.expect("forward");
    add(4, "cites", "b", "a").await.expect("backward");

    // A relation is not a change to its ends: from the same old base, others can join
    // them, and an edit of one does not conflict with the relations.
    add(2, "works_with", "a", "c").await.expect("shared end");
    let edit = json!([{"set_properties": {"entry": {"name": "a"}, "patch": {"year": 1}}}]);
    world.update(EDITOR, 2, edit).await.expect("edit of an end");
    add(2, "works_with", "b", "c").await.expect("unrelated");
    assert_eq!(world.entry(&made.entries["b"]).await.properties.len(), 0);
}

#[tokio::test(start_paused = true)]
async fn relations_follow_their_type_and_the_writers_access() {
    let world = world().await;
    let page = |slug: &str, label: &str| json!({"put": {"slug": slug, "kind": "Page", "access_label": label}});
    let pages = json!([
        page("open", "public"),
        page("inside", "internal"),
        page("hidden", "secret"),
        {"put": {"slug": "draft", "kind": "Draft"}}
    ]);
    let made = world.update(EDITOR, 1, pages).await.expect("entries");
    for (update, expected) in [
        (link("unknown", "open", "inside"), ErrorKind::NotFound),
        (link("former", "open", "inside"), ErrorKind::NotFound),
        (link("cites", "open", "nothing"), ErrorKind::NotFound),
        (link("cites", "open", "draft"), ErrorKind::InvalidUpdate),
        (link("about", "open", "draft"), ErrorKind::InvalidUpdate),
        (
            json!({"add_relation": {"type": "cites"}}),
            ErrorKind::InvalidUpdate,
        ),
    ] {
        let refused = world.update(EDITOR, 2, json!([update.clone()])).await;
        assert_eq!(kind(refused), expected, "{update}");
    }
    // The kinds that count are those the commit leaves, in whatever order it says so.
    let becomes = json!({"put": {"entry_id": made.entries["draft"], "kind": "Page"}});
    let both = json!([link("cites", "open", "draft"), becomes]);
    world
        .update(EDITOR, 2, both)
        .await
        .expect("valid at the end");

    // The guest writes public pages and reads internal ones.
    let guest = |from, to| world.update(GUEST, 3, json!([link("works_with", from, to)]));
    let denied = guest("inside", "open")
        .await
        .expect_err("states for another page");
    assert_eq!(denied.kind(), ErrorKind::PermissionDenied);
    assert_eq!(
        denied.detail().entry.as_ref(),
        Some(&made.entries["inside"])
    );
    let hidden = guest("open", "hidden").await.expect_err("hidden end");
    assert_eq!(
        hidden,
        guest("open", "nothing").await.expect_err("missing end")
    );
    guest("open", "inside")
        .await
        .expect("own page to a readable one");
}

fn unlink(relation: &str) -> Value {
    json!({ "remove_relation": relation })
}

#[tokio::test(start_paused = true)]
async fn a_relation_is_removed_or_replaced() {
    let world = world().await;
    let made = world.now_all(pages(&["a", "b"])).await.expect("pages");
    let [a, b] = ["a", "b"].map(|slug| &made.entries[slug]);
    let linked = world.now(EDITOR, link("cites", "a", "b")).await;
    let first = linked.expect("relation").assigned_ids.remove(0);
    let base = world.head().await;

    // A relation cannot be edited, so new properties take a new relation.
    let mut next = link("cites", "a", "b");
    next["add_relation"]["properties"] = json!({"since": 2026});
    let early = json!([next, unlink(&first)]);
    assert_eq!(
        kind(world.now_all(early).await),
        ErrorKind::RelationExists,
        "updates apply in order"
    );
    let request = json!({"base": {"seq": base}, "idempotency_key": "replace",
        "updates": [unlink(&first), next]});
    let replaced = world.commit(EDITOR, request.clone()).await;
    let replaced = replaced.expect("replaced");
    let second = &replaced.assigned_ids[0];
    assert_eq!(replaced.assigned_ids.len(), 1);
    let change = |id: &str| json!({"relation_id": id, "type": "cites", "from": a, "to": b});
    let mut events = world.event(base + 1).await;
    events
        .as_array_mut()
        .expect("events")
        .sort_by_key(Value::to_string);
    assert_eq!(
        events,
        json!([{"relation_added": change(second)}, {"relation_removed": change(&first)}])
    );
    let find = async || {
        let [from, to] = [a, b].map(|id| EntryId(id.parse().expect("ID")));
        let (mut tx, _) = world.locked().await;
        let kind = RelationType(name("cites"));
        let live = tx.relation_between(&kind, from, to).await.expect("lookup");
        live.map(|live| (live.id.0.to_string(), live.properties["since"].clone()))
    };
    assert_eq!(find().await, Some((second.clone(), json!(2026))));

    // It is gone now, for a repeated update as for a second writer. A retry is no repetition.
    assert_eq!(world.commit(EDITOR, request).await, Ok(replaced.clone()));
    let twice = json!([unlink(second), unlink(second)]);
    assert_eq!(kind(world.now_all(twice).await), ErrorKind::NotFound);
    assert_eq!(
        kind(world.now(EDITOR, unlink(&first)).await),
        ErrorKind::NotFound
    );
    assert_eq!(
        kind(world.now(EDITOR, unlink("rel_1")).await),
        ErrorKind::NotFound
    );
    let removed = world.now(EDITOR, unlink(second)).await.expect("removed");
    assert_eq!((removed.assigned_ids.len(), find().await), (0, None));
    // Who has not seen that must look again before joining the two.
    let late = world
        .update(EDITOR, base + 1, json!([link("cites", "a", "b")]))
        .await;
    assert_eq!(kind(late), ErrorKind::WriteConflict);
    world
        .now(EDITOR, link("cites", "a", "b"))
        .await
        .expect("free again");
}

#[tokio::test(start_paused = true)]
async fn removing_a_relation_takes_the_access_of_adding_it() {
    let world = world().await;
    let page = |slug: &str, label: &str| json!({"put": {"slug": slug, "kind": "Page", "access_label": label}});
    // The IDs of these decide the stored order of a symmetric relation. Try both.
    let made = world.now_all(json!([
        page("inside", "internal"),
        page("open", "public"),
        page("inside-2", "internal"),
        page("hidden", "secret"),
    ]));
    let made = made.await.expect("pages");
    let join = async |kind: &str, from: &str, to: &str| {
        let made = world.now(EDITOR, link(kind, from, to)).await;
        made.expect("relation").assigned_ids.remove(0)
    };
    // The guest writes public pages and reads internal ones.
    let theirs = join("cites", "inside", "open").await;
    let denied = world
        .now(GUEST, unlink(&theirs))
        .await
        .expect_err("their statement");
    assert_eq!(denied.kind(), ErrorKind::PermissionDenied);
    assert_eq!(
        denied.detail().entry.as_ref(),
        Some(&made.entries["inside"])
    );
    for relation in [
        join("cites", "open", "inside").await,
        join("works_with", "inside", "open").await,
        join("works_with", "inside-2", "open").await,
    ] {
        world.now(GUEST, unlink(&relation)).await.expect("own page");
    }
    let between = join("works_with", "inside", "inside-2").await;
    let denied = world.now(GUEST, unlink(&between)).await;
    assert_eq!(kind(denied), ErrorKind::PermissionDenied);

    // A relation to a hidden page looks like one that never was.
    let missing = world
        .now(GUEST, unlink(&Uuid::from_u128(5).to_string()))
        .await;
    assert_eq!(kind(missing.clone()), ErrorKind::NotFound);
    for (from, to) in [("open", "hidden"), ("hidden", "open")] {
        let hidden = join("cites", from, to).await;
        assert_eq!(world.now(GUEST, unlink(&hidden)).await, missing);
    }

    // Retiring a type stops new relations. Those it has can still go.
    let left = join("works_with", "open", "inside").await;
    let mut next = catalog(2);
    let known = next.relations.get_mut(&RelationType(name("works_with")));
    known.expect("type").retired = true;
    world.seed(vec![RowChange::Catalog(Arc::new(next))]).await;
    world.now(GUEST, unlink(&left)).await.expect("retired type");
}

/// A page whose single block `b7` is its whole text.
fn page(target: &Value, body: &str) -> Value {
    let mut put = json!({"kind": "Page", "body": body,
        "blocks": [{"id": "b7", "start": 0, "end": body.len()}]});
    let fields = target.as_object().expect("target").clone();
    put.as_object_mut().expect("put").extend(fields);
    json!({ "put": put })
}

fn quote(entry: &str, source: EntryId, number: u64, words: &str) -> Value {
    json!({"cite": {"entry": {"name": entry}, "block": "b7", "quote": {"source": source.0,
        "revision": revision(source, number), "quote": words}}})
}

fn confirm(entry: &str, anchor: &str) -> Value {
    json!({"cite": {"entry": {"name": entry}, "block": "b7", "anchor": anchor}})
}

fn uncite(entry: &str, anchor: &str) -> Value {
    json!({"uncite": {"entry": {"name": entry}, "block": "b7", "anchor": anchor}})
}

impl<M: Metadata, B: BlobStore> World<M, B> {
    /// Create an entry with one captured revision.
    async fn report(&self, slug: &str, label: &str, text: &str) -> EntryId {
        let update = json!([{"put": {"slug": slug, "kind": "Page", "access_label": label}}]);
        let made = self.update(EDITOR, self.head().await, update).await;
        let id = &made.expect("source entry").entries[slug];
        let source = EntryId(id.parse().expect("ID"));
        self.capture(source, 1, text).await;
        source
    }

    async fn now_all(&self, updates: Value) -> Result<CommitResponse, Failure> {
        self.update(EDITOR, self.head().await, updates).await
    }

    /// Commit one update on the newest base.
    async fn now(&self, id: u128, update: Value) -> Result<CommitResponse, Failure> {
        self.update(id, self.head().await, json!([update])).await
    }
}

#[tokio::test(start_paused = true)]
async fn a_page_and_its_evidence_are_written_together() {
    let world = world().await;
    let text = "Roadmap.\nWe target 450\nWh/kg cells by 2028. Pilot lines follow.";
    let source = world.report("report", "default", text).await;
    let base = world.head().await;
    let request = json!({"base": {"seq": base}, "idempotency_key": "w-1", "updates": [
        page(&json!({"slug": "roadmap"}), "Northwind targets 450 Wh/kg by 2028."),
        // Written as the reader sees it, without the line break.
        quote("roadmap", source, 1, "target 450 Wh/kg cells"),
    ]});
    let made = world
        .commit(EDITOR, request.clone())
        .await
        .expect("cited page");
    let page_id = &made.entries["roadmap"];
    let anchor = &made.anchors[0];
    assert_eq!(made.assigned_ids, [page_id.clone(), anchor.clone()]);
    assert_eq!(world.commit(EDITOR, request).await, Ok(made.clone()));

    let events = world.event(base + 1).await;
    let created = &events[1]["anchor_created"];
    assert_eq!(created["revision"], revision(source, 1));
    assert_eq!(
        created["cited_by"],
        json!([{"entry": page_id, "block": "b7"}])
    );
    assert_eq!(events[2]["citation_current"]["anchors"], json!([anchor]));

    let id = AnchorId(anchor.parse().expect("ID"));
    let (mut tx, _) = world.locked().await;
    let row = tx
        .current(&[RowKey::Anchor(id)])
        .await
        .expect("anchor")
        .remove(0);
    drop(tx);
    let Row::Anchor(stored) = &*row.row else {
        panic!("not an anchor");
    };
    // The anchor keeps the source's own text and says where it is.
    assert_eq!(stored.selectors[0]["start"], "12");
    assert_eq!(stored.selectors[1]["exact"], "target 450\nWh/kg cells");
    assert_eq!(stored.selectors[1]["prefix"], "Roadmap.\nWe ");

    // The writer rewrites the block, checks the source and confirms.
    let target = json!({"entry_id": page_id});
    world
        .now(EDITOR, page(&target, "The target is 450."))
        .await
        .expect("edit");
    let entry = EntryId(page_id.parse().expect("ID"));
    assert_eq!(world.citation(entry).await, CitationState::Stale);
    let confirmed = world
        .now(EDITOR, confirm("roadmap", anchor))
        .await
        .expect("confirm");
    assert_eq!(
        (&confirmed.anchors, confirmed.assigned_ids.len()),
        (&made.anchors, 0)
    );
    assert_eq!(world.citation(entry).await, CitationState::Current);
    let events = world.event(world.head().await).await;
    assert_eq!(events[0]["citation_current"]["anchors"], json!([anchor]));
    // In one commit the confirmation counts for the text that the commit leaves.
    let both = json!([
        confirm("roadmap", anchor),
        page(&target, "Its goal is 450.")
    ]);
    world
        .update(EDITOR, world.head().await, both)
        .await
        .expect("edit and confirm");
    assert_eq!(world.citation(entry).await, CitationState::Current);
    assert_eq!(
        world
            .event(world.head().await)
            .await
            .as_array()
            .map(Vec::len),
        Some(1)
    );
}

#[tokio::test(start_paused = true)]
async fn a_quote_must_name_one_passage() {
    let world = world().await;
    let text = "Cells reach 450. Later cells reach 450 again, then 500.";
    let source = world.report("report", "default", text).await;
    let blank = page(&json!({"slug": "note"}), "Cells reach 450.");
    world.now(EDITOR, blank).await.expect("page");
    let absent = world
        .now(EDITOR, quote("note", source, 1, "reach 700"))
        .await;
    assert_eq!(kind(absent), ErrorKind::QuoteNotFound);
    let unclear = world
        .now(EDITOR, quote("note", source, 1, "reach 450"))
        .await;
    let unclear = unclear.expect_err("two passages");
    assert_eq!(unclear.kind(), ErrorKind::AmbiguousQuote);
    let candidates = &unclear.detail().candidates;
    assert_eq!(candidates.len(), 2);

    // A candidate is accepted unchanged, and only unchanged.
    let cite = |proposal: Value| json!({"cite": {"entry": {"name": "note"}, "block": "b7", "proposal": proposal}});
    let good = serde_json::to_value(&candidates[1]).expect("JSON");
    world
        .now(EDITOR, cite(good.clone()))
        .await
        .expect("chosen passage");
    for (pointer, value) in [
        ("/selectors/0/start", json!("6")),
        ("/selectors/1/exact", json!("reach 500")),
        ("/representation_id", json!(Uuid::from_u128(5))),
        ("/revision", json!(format!("{}/r1", Uuid::from_u128(5)))),
    ] {
        let mut changed = good.clone();
        *changed.pointer_mut(pointer).expect("field") = value;
        let refused = world.now(EDITOR, cite(changed)).await;
        assert_eq!(kind(refused), ErrorKind::InvalidUpdate, "{pointer}");
    }

    // Text from a second extractor makes every quote ambiguous until one is chosen.
    world
        .now(EDITOR, quote("note", source, 1, "then 500"))
        .await
        .expect("one text");
    world.extract(text, 2..=2).await;
    let two = world
        .now(EDITOR, quote("note", source, 1, "then 500"))
        .await;
    let two = two.expect_err("two texts");
    assert_eq!(two.detail().candidates.len(), 2);

    let mut other = cite(good);
    other["cite"]["block"] = "b9".into();
    let missing = world.now(EDITOR, other).await;
    assert_eq!(kind(missing), ErrorKind::BlockNotFound);
    for update in [
        quote("note", source, 2, "then 500"),
        quote("note", EntryId(Uuid::from_u128(5)), 1, "then 500"),
        confirm("note", &Uuid::from_u128(5).to_string()),
    ] {
        assert_eq!(kind(world.now(EDITOR, update).await), ErrorKind::NotFound);
    }
}

/// The update of the Northwind story: new text, a passage of the source that supports it, and
/// the old citation gone, all in one commit.
#[tokio::test(start_paused = true)]
async fn a_citation_is_removed_whatever_its_state() {
    let world = world().await;
    let source = world
        .report("report", "default", "Cells reach 450, later 500.")
        .await;
    let note = page(&json!({"slug": "note"}), "450");
    let made = world.now(EDITOR, note).await.expect("page");
    let id = &made.entries["note"];
    let target = json!({"entry_id": id});
    let cite = async |words: &str| {
        let made = world.now(EDITOR, quote("note", source, 1, words)).await;
        made.expect("citation").anchors.remove(0)
    };
    let old = cite("reach 450").await;
    let update = json!([
        page(&target, "500"),
        quote("note", source, 1, "later 500"),
        uncite("note", &old)
    ]);
    let made = world.now_all(update).await.expect("update");
    let new = &made.anchors[0];
    assert_eq!(&made.assigned_ids, std::slice::from_ref(new));
    let events = world.event(world.head().await).await;
    let change = |anchor: &str| json!({"entry": id, "block": "b7", "anchors": [anchor]});
    let events = events.as_array().expect("events");
    assert!(events.contains(&json!({"citation_removed": change(&old)})));
    assert!(events.contains(&json!({"citation_current": change(new)})));
    // Nobody is told that a citation went stale which is not there any more.
    assert!(
        events
            .iter()
            .all(|event| event.get("citation_stale").is_none())
    );

    let entry = EntryId(id.parse().expect("ID"));
    let live = async || {
        let (mut tx, _) = world.locked().await;
        let live = tx.citations(entry).await.expect("citations");
        let live = live.iter().map(|citation| citation.anchor.0.to_string());
        live.collect::<Vec<_>>()
    };
    assert_eq!(&live().await, std::slice::from_ref(new));
    // The anchor stays, as a fact about the source.
    let anchor = RowKey::Anchor(AnchorId(old.parse().expect("ID")));
    let (mut tx, _) = world.locked().await;
    assert_eq!(tx.current(&[anchor]).await.expect("anchor").len(), 1);
    drop(tx);

    // Neither can what is gone be removed or confirmed, nor in the same commit.
    for updates in [
        json!([uncite("note", &old)]),
        json!([confirm("note", &old)]),
        json!([uncite("note", new), uncite("note", new)]),
        json!([uncite("note", new), confirm("note", new)]),
    ] {
        let refused = world.now_all(updates.clone()).await;
        assert_eq!(kind(refused), ErrorKind::NotFound, "{updates}");
    }
    // The block is gone from the text, and the confirmation that came first does not count.
    let base = world.head().await;
    let mut blank = page(&target, "500");
    blank["put"]["blocks"] = json!([]);
    world.now(EDITOR, blank).await.expect("no block");
    assert_eq!(world.citation(entry).await, CitationState::Dropped);
    let late = world
        .update(EDITOR, base, json!([uncite("note", new)]))
        .await;
    assert_eq!(kind(late), ErrorKind::WriteConflict);
    let both = json!([confirm("note", new), uncite("note", new)]);
    world.now_all(both).await.expect("dropped citation");
    assert_eq!(live().await, Vec::<String>::new());
}

#[tokio::test(start_paused = true)]
async fn removing_a_citation_needs_the_page_and_a_look_at_the_source() {
    let world = world().await;
    let inside = world.report("inside", "internal", "Cells reach 450.").await;
    let hidden = world.report("hidden", "secret", "Cells reach 451.").await;
    let mut anchors = Vec::new();
    for (slug, label, source) in [
        ("open", "public", inside),
        ("theirs", "internal", inside),
        ("unseen", "public", hidden),
        ("later", "public", inside),
    ] {
        let new = json!({"slug": slug, "access_label": label});
        let made = json!([page(&new, "450"), quote(slug, source, 1, "Cells reach")]);
        anchors.push(world.now_all(made).await.expect("page").anchors.remove(0));
    }
    world
        .now(GUEST, uncite("open", &anchors[0]))
        .await
        .expect("own page");
    let denied = world.now(GUEST, uncite("theirs", &anchors[1])).await;
    assert_eq!(kind(denied), ErrorKind::PermissionDenied);
    // A citation of a hidden source looks like one that never was.
    let missing = world
        .now(GUEST, uncite("unseen", &Uuid::from_u128(5).to_string()))
        .await;
    assert_eq!(kind(missing.clone()), ErrorKind::NotFound);
    assert_eq!(
        world.now(GUEST, uncite("unseen", &anchors[2])).await,
        missing
    );

    // An erased source takes no new citation, but what still points at it can go.
    let linked = world.now(EDITOR, link("cites", "later", "inside")).await;
    let relation = linked.expect("relation").assigned_ids.remove(0);
    world.seed(vec![RowChange::Erase(inside)]).await;
    let clean = json!([uncite("later", &anchors[3]), unlink(&relation)]);
    let head = world.head().await;
    world.update(GUEST, head, clean).await.expect("cleaned up");
}

#[tokio::test(start_paused = true)]
async fn citing_needs_the_source_and_the_page() {
    let world = world().await;
    let inside = world.report("inside", "internal", "Cells reach 450.").await;
    let hidden = world.report("hidden", "secret", "Cells reach 451.").await;
    for (slug, label) in [("open", "public"), ("theirs", "internal")] {
        let new = json!({"slug": slug, "access_label": label});
        world.now(EDITOR, page(&new, "450")).await.expect("page");
    }
    let guest = |entry, source| world.now(GUEST, quote(entry, source, 1, "Cells reach"));
    let cited = guest("open", inside)
        .await
        .expect("own page, readable source");
    assert_eq!(
        kind(guest("theirs", inside).await),
        ErrorKind::PermissionDenied
    );
    // A hidden page answers a confirmation like a page that does not exist.
    let anchor = &cited.anchors[0];
    assert_eq!(
        world.now(GUEST, confirm("hidden", anchor)).await,
        world.now(GUEST, confirm("nothing", anchor)).await
    );
    let refused = guest("open", hidden).await;
    assert_eq!(refused, guest("open", EntryId(Uuid::from_u128(5))).await);
    assert_eq!(kind(refused), ErrorKind::NotFound);

    // Nothing can cite an erased source or write to it. What was cited still follows
    // its block.
    world.seed(vec![RowChange::Erase(inside)]).await;
    assert_eq!(kind(guest("open", inside).await), ErrorKind::Erased);
    let again = world.now(GUEST, confirm("open", &cited.anchors[0])).await;
    assert_eq!(kind(again), ErrorKind::Erased);
    let write = json!({"set_properties": {"entry": {"entry_id": inside.0}, "patch": {"year": 1}}});
    assert_eq!(kind(world.now(EDITOR, write).await), ErrorKind::Erased);
    let open = world.now(
        EDITOR,
        json!({"set_properties": {"entry": {"name": "open"}, "patch": {}}}),
    );
    open.await.expect("the page itself is fine");
}

#[tokio::test(start_paused = true)]
async fn citations_of_one_block_conflict_and_others_do_not() {
    let world = world().await;
    let source = world
        .report("report", "default", "Cells reach 450. Pilots start.")
        .await;
    let body = "450 Pilots";
    let blocks = json!([{"id": "b7", "start": 0, "end": 3}, {"id": "b8", "start": 4, "end": 10}]);
    let put = json!({"put": {"slug": "note", "kind": "Page", "body": body, "blocks": blocks}});
    let made = world.now(EDITOR, put).await.expect("page");
    let base = world.head().await;
    let cite = |block: &str, words| {
        let mut cite = quote("note", source, 1, words);
        cite["cite"]["block"] = block.into();
        world.update(EDITOR, base, json!([cite]))
    };
    cite("b7", "reach 450").await.expect("first");
    cite("b8", "Pilots start").await.expect("another block");
    let same = cite("b7", "Pilots start").await.expect_err("same block");
    assert_eq!(same.kind(), ErrorKind::WriteConflict);
    assert_eq!(same.detail().entry.as_ref(), Some(&made.entries["note"]));
    // Properties do not touch the text; a new body does.
    let edit = json!([{"set_properties": {"entry": {"name": "note"}, "patch": {"year": 1}}}]);
    world.update(EDITOR, base, edit).await.expect("properties");
    let base = world.head().await;
    let target = json!({"entry_id": made.entries["note"]});
    world
        .now(EDITOR, page(&target, "450"))
        .await
        .expect("new body");
    let late = world
        .update(EDITOR, base, json!([quote("note", source, 1, "reach 450")]))
        .await;
    assert_eq!(kind(late), ErrorKind::WriteConflict);
}

/// A small generator, so a failure repeats.
fn random(seed: u32) -> impl FnMut(usize) -> usize {
    let mut state = seed;
    move |below| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 16) as usize % below
    }
}

#[tokio::test(start_paused = true)]
async fn random_edits_leave_the_states_that_the_text_implies() {
    let world = world().await;
    let words = ["alpha", "beta", "gamma"];
    let source = world.report("report", "default", "alpha beta gamma").await;
    let made = world
        .now(EDITOR, page(&json!({"slug": "note"}), "alpha"))
        .await
        .expect("page");
    let id = &made.entries["note"];
    let entry = EntryId(id.parse().expect("ID"));
    let mut next = random(7);
    // The block's text now, if it is mapped, and the text each anchor was cited for.
    let mut text = Some(words[0]);
    let mut cited: BTreeMap<String, &str> = BTreeMap::new();
    let mut removed = 0;
    for step in 0..80 {
        match next(5) {
            4 if cited.len() > 2 => {
                let anchor = cited.keys().nth(next(cited.len())).expect("anchor").clone();
                world
                    .now(EDITOR, uncite("note", &anchor))
                    .await
                    .expect("removed");
                cited.remove(&anchor);
                removed += 1;
            }
            0 => {
                let update = quote("note", source, 1, words[next(3)]);
                match (world.now(EDITOR, update).await, text) {
                    (Ok(made), Some(text)) => _ = cited.insert(made.anchors[0].clone(), text),
                    (refused, _) => assert_eq!(kind(refused), ErrorKind::BlockNotFound),
                }
            }
            1 if !cited.is_empty() => {
                let anchor = cited.keys().nth(next(cited.len())).expect("anchor").clone();
                match (world.now(EDITOR, confirm("note", &anchor)).await, text) {
                    (Ok(_), Some(text)) => _ = cited.insert(anchor, text),
                    (refused, _) => assert_eq!(kind(refused), ErrorKind::BlockNotFound),
                }
            }
            _ => {
                let body = words[next(3)];
                let mut put = page(&json!({"entry_id": id}), body);
                text = (next(4) > 0).then_some(body);
                if text.is_none() {
                    put["put"]["blocks"] = json!([]);
                }
                world.now(EDITOR, put).await.expect("edit");
            }
        }
        let (mut tx, _) = world.locked().await;
        let stored = tx.citations(entry).await.expect("citations");
        assert_eq!(stored.len(), cited.len());
        for citation in stored {
            let expected = match text {
                None => CitationState::Dropped,
                Some(text) if text == cited[&citation.anchor.0.to_string()] => {
                    CitationState::Current
                }
                Some(_) => CitationState::Stale,
            };
            assert_eq!(citation.state, expected, "step {step}");
        }
    }
    assert!(cited.len() > 1 && removed > 1, "{} {removed}", cited.len());
}

#[tokio::test(start_paused = true)]
async fn random_writers_conflict_exactly_when_they_missed_a_change() {
    let world = world().await;
    let slugs = ["a", "b", "c"];
    world.update(EDITOR, 1, pages(&slugs)).await.expect("pages");
    let mut sessions = Vec::new();
    for _ in 0..3 {
        sessions.push((world.session(EDITOR, 3_600).await, 2));
    }
    let mut changed = [2; 3];
    let mut next = random(11);
    let mut conflicts = 0;
    for step in 0..80_u32 {
        let (session, base) = &mut sessions[next(3)];
        if next(4) == 0 {
            let head = world.refresh(EDITOR, session).await.expect("refresh");
            *base = head.expect("position");
            continue;
        }
        // One or two pages in one commit: a conflict on either refuses both.
        let written: BTreeSet<_> = (0..=next(2)).map(|_| next(3)).collect();
        let edit = |page: &usize| json!({"set_properties": {"entry": {"name": slugs[*page]}, "patch": {"year": step}}});
        let updates: Value = written.iter().map(edit).collect();
        let request = json!({"session": session, "idempotency_key": step.to_string(),
            "updates": updates});
        let missed = written.iter().any(|page| changed[*page] > *base);
        match world.commit(EDITOR, request).await {
            Ok(made) => {
                assert!(!missed, "step {step} overwrote an unseen change");
                let seq = made.commit.expect("commit").seq;
                written.iter().for_each(|page| changed[*page] = seq);
            }
            Err(refused) => {
                assert!(missed, "step {step} was refused without a conflict");
                assert_eq!(refused.kind(), ErrorKind::WriteConflict);
                conflicts += 1;
            }
        }
    }
    assert!(conflicts > 5);
}

#[tokio::test(start_paused = true)]
async fn no_combination_of_updates_reveals_a_hidden_entry() {
    let world = world().await;
    let page = |slug: &str, label: &str| json!({"put": {"slug": slug, "kind": "Page", "access_label": label}});
    let set = |entry: &Value| json!({"set_properties": {"entry": entry, "patch": {"year": 1}}});
    let pages = json!([
        page("inside", "internal"),
        page("hidden", "secret"),
        page("open", "public")
    ]);
    let made = world.now_all(pages).await.expect("pages");
    let name = |name: &str| json!({ "name": name });
    let cites =
        |to: &Value| json!({"add_relation": {"type": "cites", "from": name("open"), "to": to}});
    let hidden = [name("hidden"), json!({"entry_id": made.entries["hidden"]})];
    let missing = [name("missing"), json!({"entry_id": Uuid::from_u128(5)})];
    let after = |other: Value| move |entry: &Value| json!([set(entry), other]);
    let forbidden = after(set(&name("inside")));
    let unknown_type = after(link("nope", "open", "open"));
    let same_slug =
        |entry: &Value| json!([page("new", "public"), page("new", "public"), set(entry)]);
    let taken = after(page("open", "public"));
    let twice = |entry: &Value| json!([cites(entry), cites(entry)]);
    let forms: [&dyn Fn(&Value) -> Value; 5] =
        [&forbidden, &unknown_type, &same_slug, &taken, &twice];
    for (index, form) in forms.into_iter().enumerate() {
        for (hidden, missing) in hidden.iter().zip(&missing) {
            // An old base, so that a conflict could show too.
            let [hidden, missing] =
                [hidden, missing].map(|entry| world.update(GUEST, 1, form(entry)));
            let answer = missing.await;
            assert_eq!(hidden.await, answer, "form {index}");
            assert_eq!(kind(answer), ErrorKind::NotFound, "form {index}");
        }
    }
    // A name in use is in use, whether or not its entry was edited since the base.
    let base = world.head().await;
    world.now(EDITOR, set(&name("hidden"))).await.expect("edit");
    for base in [base, base + 1] {
        let create = json!([page("hidden", "public")]);
        assert_eq!(
            kind(world.update(GUEST, base, create).await),
            ErrorKind::NameTaken
        );
    }
}

#[tokio::test(start_paused = true)]
async fn preconditions_come_before_the_rules_of_an_update() {
    let world = world().await;
    world.update(EDITOR, 1, create("page")).await.expect("page");
    let request = |preconditions: Value| {
        let key = next_id().to_string();
        let request = json!({"base": {"seq": 2}, "idempotency_key": key,
            "preconditions": preconditions, "updates": create("page")});
        world.commit(EDITOR, request)
    };
    let absent = json!({"absent": "page"});
    assert_eq!(
        kind(request(json!([absent])).await),
        ErrorKind::PreconditionFailed
    );
    assert_eq!(kind(request(json!([])).await), ErrorKind::NameTaken);
    let mut entrant = commit_request(&json!({"updates": create("x")}));
    let many = vec![serde_json::from_value(absent).expect("precondition"); limits().updates + 1];
    entrant.preconditions = many;
    let gate = world
        .gate
        .enter(&credential(EDITOR), world.deadline())
        .await;
    let refused = commit::guard(limits()).check(gate.expect("caller"), entrant);
    assert_eq!(
        refused.map(|_| ()).map_err(|refusal| refusal.kind),
        Err(ErrorKind::TooLarge)
    );
}

fn commit_request(request: &Value) -> CommitRequest {
    decoded(request.clone())
}

#[tokio::test(start_paused = true)]
async fn erased_text_leaves_the_database_file() {
    let world = world().await;
    let words = "unmistakable passage";
    let source = world
        .report("report", "default", &format!("An {words}."))
        .await;
    let note = page(&json!({"slug": "note"}), "text");
    world.now(EDITOR, note).await.expect("page");
    let cite = quote("note", source, 1, words);
    world.now(EDITOR, cite).await.expect("citation");
    world.seed(vec![RowChange::Erase(source)]).await;
    let dir = world.dir;
    // The last connection to close empties the write-ahead log.
    drop((world.store, world.service, world.gate));
    for file in std::fs::read_dir(dir.path()).expect("directory") {
        let path = file.expect("file").path();
        // The blobs are a directory. Collection removes the bytes there.
        if path.is_dir() {
            continue;
        }
        let bytes = std::fs::read(&path).expect("contents");
        let mut windows = bytes.windows(words.len());
        assert!(!windows.any(|part| part == words.as_bytes()), "{path:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn random_creations_never_share_a_name() {
    let world = world().await;
    let mut next = random(23);
    let mut owners: BTreeMap<String, String> = BTreeMap::new();
    let mut claimed = BTreeMap::new();
    let mut refused = 0;
    for step in 0..60_u32 {
        let head = world.head().await;
        // Sometimes the writer has not seen the newest names.
        let base = head - (next(4) as u64).min(head - 1);
        let slugs: Vec<_> = (0..=next(3)).map(|_| format!("s{}", next(40))).collect();
        let distinct: BTreeSet<_> = slugs.iter().collect();
        let free = slugs.iter().all(|slug| !owners.contains_key(slug));
        let unseen = slugs
            .iter()
            .any(|slug| claimed.get(slug).is_some_and(|at| *at > base));
        let slugs: Vec<_> = slugs.iter().map(String::as_str).collect();
        match world.update(EDITOR, base, pages(&slugs)).await {
            Ok(made) => {
                assert!(free && distinct.len() == slugs.len(), "step {step}");
                let at = made.commit.expect("commit").seq;
                claimed.extend(made.entries.keys().map(|slug| (slug.clone(), at)));
                owners.extend(made.entries);
            }
            Err(error) => {
                assert!(!free || distinct.len() < slugs.len(), "step {step}");
                let repeated = distinct.len() < slugs.len();
                let expected = if unseen && !repeated {
                    ErrorKind::WriteConflict
                } else {
                    ErrorKind::NameTaken
                };
                assert_eq!(error.kind(), expected, "step {step}");
                refused += 1;
            }
        }
    }
    assert!(refused > 10 && owners.len() > 20);
    let (mut tx, _) = world.locked().await;
    for (slug, id) in owners {
        let owner = tx.name_owner(&name(&slug)).await.expect("lookup");
        assert_eq!(owner.map(|owner| owner.0.to_string()), Some(id));
    }
}

#[tokio::test(start_paused = true)]
async fn a_misstated_upload_does_not_block_the_right_one() {
    let world = world().await;
    let session = world.session(EDITOR, 60).await;
    let body = b"the right bytes";
    let put = async |size: usize| {
        let start = PutBlobStart {
            session: session.clone(),
            sha256: format!("sha256:{}", hex(&Sha256::digest(body))),
            size: size as u64,
        };
        let permit = world.permit(EDITOR, Guard::default(), start).await;
        let stream = tuskdb_blob::traits::bytes(body.to_vec());
        let stored = world.service.put_blob(permit, stream, world.deadline());
        stored.await.map(|stored| stored.size)
    };
    assert_eq!(kind(put(body.len() + 1).await), ErrorKind::InvalidUpdate);
    assert_eq!(put(body.len()).await, Ok(body.len() as u64));
    // The same holds once the bytes are there and in use.
    let used = page(&json!({"slug": "page"}), "the right bytes");
    world.now(EDITOR, used).await.expect("page");
    assert_eq!(kind(put(body.len() - 1).await), ErrorKind::InvalidUpdate);
    assert_eq!(put(body.len()).await, Ok(body.len() as u64));
}

#[tokio::test(start_paused = true)]
async fn a_named_text_is_read_however_many_there_are() {
    let world = world().await;
    let words = "We target 450 Wh/kg.";
    let source = world.report("report", "default", words).await;
    world.extract(words, 2..=101).await;
    let queries = query::Service::new(
        world.store.clone(),
        world.blobs.clone(),
        world.clock,
        QueryLimits::default(),
    );
    let read = async |request: Value| {
        let request: ReadRequest = decoded(request);
        let permit = world.permit(EDITOR, Guard::default(), request).await;
        queries.read(permit, world.deadline()).await
    };
    let key = RowKey::Representation(RepresentationKey {
        input: Sha256::digest(words).into(),
        producer: name("text"),
        version: name("57"),
        config: name("none"),
    });
    let (mut tx, _) = world.locked().await;
    let row = tx.current(&[key]).await.expect("text").remove(0);
    drop(tx);
    let Row::Representation(made) = &*row.row else {
        panic!("not a representation");
    };
    let entry = json!({"entry_id": source.0});
    let named = json!({"entry": entry, "parts": ["text"], "representation_id": made.id.0});
    let found = read(named).await.expect("one text").representations;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].producer_version, "57");
    assert_eq!(found[0].text.as_deref(), Some(words));
    let all = json!({"entry": entry, "parts": ["representations"]});
    assert_eq!(kind(read(all).await), ErrorKind::TooLarge);
}

#[tokio::test(start_paused = true)]
async fn uploaded_files_are_looked_up_together() {
    let world = world().await;
    let mut next = catalog(2);
    let page = next.kinds.get_mut(&name("Page")).expect("kind");
    page.interfaces = [name("Source")].into();
    let setting = (name("capture.source_kind"), "Page".into());
    next.settings = [setting].into();
    world.seed(vec![RowChange::Catalog(Arc::new(next))]).await;
    let mut files = Vec::new();
    for n in 0..40 {
        let upload = world.named(format!("file {n}").as_bytes()).await;
        files.push(
            json!({"origin": format!("{n}.txt"), "media_type": "text/plain", "upload": upload}),
        );
    }
    world.blobs.slow.store(true, Ordering::Relaxed);
    let request = json!({"files": files, "idempotency_key": "many"});
    let request: CaptureRequest = decoded(request);
    let guard = Guard::default().then(limits());
    let permit = world.permit(EDITOR, guard, request).await;
    let start = world.clock.now();
    let captured = world.service.capture(permit, world.deadline()).await;
    assert_eq!(captured.expect("capture").files.len(), 40);
    // Each lookup takes a second.
    assert!(world.clock.now() - start < Duration::from_secs(10));
}

#[tokio::test(start_paused = true)]
async fn an_upload_needs_a_current_grant() {
    let world = world().await;
    let session = world.session(EDITOR, 60).await;
    let body = b"late bytes";
    let start = PutBlobStart {
        session,
        sha256: format!("sha256:{}", hex(&Sha256::digest(body))),
        size: body.len() as u64,
    };
    // Admitted while the grant was there.
    let permit = world.permit(EDITOR, commit::upload_guard(), start).await;
    let read = [(Permission::Read, Target::Tenant)];
    world.seed(vec![account(EDITOR, &read)]).await;
    let stream = tuskdb_blob::traits::bytes(body.to_vec());
    let stored = world.service.put_blob(permit, stream, world.deadline());
    assert_eq!(kind(stored.await), ErrorKind::PermissionDenied);
    let key = BlobKey {
        tenant: TENANT,
        sha256: Sha256::digest(body).into(),
    };
    assert_eq!(world.blobs.head(&key, world.deadline()).await, Ok(None));
}

/// The copy found no outcome before its uploads were looked up. The first request then
/// commits, and its author loses the grant.
#[tokio::test(start_paused = true)]
async fn a_racing_copy_is_authorized_again() {
    for capture in [false, true] {
        let world = world().await;
        let mut next = catalog(2);
        let page = next.kinds.get_mut(&name("Page")).expect("kind");
        page.interfaces = [name("Source")].into();
        next.settings = [(name("capture.source_kind"), "Page".into())].into();
        world.seed(vec![RowChange::Catalog(Arc::new(next))]).await;
        let upload = world.named(b"text").await;
        let send = async || {
            if capture {
                let request = json!({"idempotency_key": "same", "files": [{"origin": "a.txt",
                    "media_type": "text/plain", "upload": upload}]});
                let request: CaptureRequest = decoded(request);
                let permit = world.permit(EDITOR, commit::capture_guard(limits()), request);
                let done = world.service.capture(permit.await, world.deadline());
                done.await.map(|_| ())
            } else {
                let request = json!({"base": {"seq": 2}, "idempotency_key": "same",
                    "updates": [{"put": {"slug": "p", "kind": "Page", "upload": upload}}]});
                world.commit(EDITOR, request).await.map(|_| ())
            }
        };
        world.blobs.slow.store(true, Ordering::Relaxed);
        let first = async {
            // The copy waits for the size of its upload.
            tokio::time::sleep(Duration::from_millis(500)).await;
            world.blobs.slow.store(false, Ordering::Relaxed);
            send().await.expect("the first request");
            world.seed(vec![account(EDITOR, &[])]).await;
        };
        let (copy, ()) = tokio::join!(send(), first);
        assert_eq!(kind(copy), ErrorKind::PermissionDenied);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_for_quotes_ends_at_the_deadline() {
    let world = world().await;
    let text = "We target four hundred watt hours per kilogram. ".repeat(20_000);
    let source = world.report("report", "default", &text).await;
    let note = page(&json!({"slug": "note"}), "x");
    world.now(EDITOR, note).await.expect("page");
    // Each quote begins like every sentence, so finding out takes a pass over the text.
    let words = "We target four hundred watt hours per kilogram. We";
    let updates: Value = (0..1000)
        .map(|n| quote("note", source, 1, &format!("{words} {n}")))
        .collect();
    let request = json!({"base": {"seq": world.head().await}, "idempotency_key": "quotes",
        "updates": updates});
    let request: CommitRequest = decoded(request);
    let permit = world.permit(EDITOR, commit::guard(limits()), request).await;
    let start = std::time::Instant::now();
    let deadline = Deadline(world.clock.now() + Duration::from_millis(500));
    let late = world.service.commit(permit, deadline).await;
    assert_eq!(kind(late), ErrorKind::DeadlineExceeded);
    let taken = start.elapsed();
    assert!(taken < Duration::from_secs(3), "{taken:?}");
}

#[tokio::test(start_paused = true)]
async fn a_session_that_cannot_be_is_refused_plainly() {
    let world = world().await;
    for session in ["s-17", &Uuid::from_u128(5).to_string()] {
        let request =
            json!({"session": session, "idempotency_key": "x", "updates": create("page")});
        assert_eq!(
            kind(world.commit(EDITOR, request).await),
            ErrorKind::SessionExpired
        );
        assert_eq!(
            kind(world.refresh(EDITOR, session).await),
            ErrorKind::SessionExpired
        );
    }
    let open = async |seconds: u64| {
        let ttl = Duration::from_secs(seconds).into();
        let request = OpenSessionRequest { ttl: Some(ttl) };
        let permit = world.permit(EDITOR, Guard::default(), request).await;
        world.service.open_session(permit, world.deadline()).await
    };
    // The longest one ends with the year 9999, and its answer can be written as JSON.
    let last = 253_402_300_799 - 1;
    let opened = open(last).await.expect("a long session");
    let expires = serde_json::to_value(&opened).expect("JSON")["expires_at"].take();
    assert!(
        expires
            .as_str()
            .is_some_and(|text| text.starts_with("9999-")),
        "{expires}"
    );
    for seconds in [last + 10, u64::MAX >> 1] {
        assert_eq!(kind(open(seconds).await), ErrorKind::InvalidUpdate);
    }
}

#[tokio::test(start_paused = true)]
async fn a_damaged_file_is_an_internal_error() {
    let world = world().await;
    let body = "Pilot lines start in 2027.";
    let page = json!([{"put": {"slug": "page", "kind": "Page", "body": body}}]);
    let made = world.update(EDITOR, 0, page).await.expect("page");
    let queries = query::Service::new(
        world.store.clone(),
        world.blobs.clone(),
        world.clock,
        QueryLimits::default(),
    );
    let read = async || {
        let request = json!({"entry": {"name": "page"}, "parts": ["body"]});
        let permit = world.permit(EDITOR, Guard::default(), decoded(request));
        let answer = queries.read(permit.await, world.deadline()).await;
        answer.map(|answer| answer.body)
    };
    assert_eq!(read().await, Ok(Some(body.into())));

    let key = world.entry(&made.entries["page"]).await.body.expect("body");
    let name = hex(&key.sha256);
    let tenant = world.dir.path().join(format!("blobs/t/{}/b", TENANT.0));
    let file = tenant.join(&name[..2]).join(&name[2..4]).join(&name);
    // One other digit, and then a file cut short.
    for damaged in [&*body.replace('7', "8"), &body[..9]] {
        std::fs::write(&file, damaged).expect("damage the file");
        assert_eq!(kind(read().await), ErrorKind::Internal, "{damaged}");
    }
}
