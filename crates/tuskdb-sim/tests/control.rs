//! The control plane from an empty database, with real API keys.

use std::cell::Cell;
use std::num::NonZeroU32;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use futures_util::FutureExt;
use prost::Message;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tuskdb_blob::traits::BlobStore;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{Deadline, Name, Seq, TenantId};
use tuskdb_contracts::v1::{
    CaptureResponse, ChangeCatalogResponse, CommitResponse, ErrorKind, GetSettingRequest,
    ManageTenantResponse, SubscribeResponse,
};
use tuskdb_core::Metadata;
use tuskdb_core::commit::{self, CommitLimits};
use tuskdb_core::control::{self, catalog_guard, operator_guard};
use tuskdb_core::failure::Failure;
use tuskdb_core::guard::{Gate, Guard, Permit, RateLimit, Request};
use tuskdb_security::auth::{ApiKeys, Credential, Secret};
use tuskdb_sim::{SimClock, blobs, metadata};
use tuskdb_store::feed::OutboxReader;
use tuskdb_store::model::RowChange;
use tuskdb_store::traits::{CommitTx, MetadataStore, SnapshotStore};
use uuid::Uuid;

const DAY: Duration = Duration::from_secs(24 * 3_600);
/// Expiry of every key here, on the simulated calendar.
const EXPIRES: &str = "1970-02-01T00:00:00Z";

type Control<M> = control::Service<M, SimClock, fn() -> Uuid, fn() -> Secret>;

struct World<M> {
    dir: tempfile::TempDir,
    clock: SimClock,
    store: Arc<M>,
    control: Control<M>,
    gate: Gate<ApiKeys<Arc<M>, SimClock>, SimClock>,
}

fn number() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn next_id() -> Uuid {
    Uuid::from_u128(number().into())
}

thread_local! {
    /// Stop the process where it makes the next key. Each test has a thread of its own.
    static CRASH: Cell<bool> = const { Cell::new(false) };
}

fn next_secret() -> Secret {
    assert!(!CRASH.take(), "the process died");
    let mut secret = [7; 32];
    secret[..8].copy_from_slice(&number().to_be_bytes());
    secret.into()
}

async fn world() -> World<impl Metadata> {
    let clock = SimClock::new(UNIX_EPOCH);
    let dir = tempfile::tempdir().expect("database directory");
    let store = Arc::new(metadata(dir.path(), clock).await.expect("metadata"));
    let rate = NonZeroU32::new(1_000_000).expect("positive rate");
    World {
        dir,
        clock,
        control: control::Service::new(
            store.clone(),
            clock,
            next_id as fn() -> Uuid,
            next_secret as fn() -> Secret,
        ),
        gate: Gate::new(
            ApiKeys::new(store.clone(), clock),
            RateLimit::new(clock, rate),
        ),
        store,
    }
}

fn kind<T>(result: Result<T, Failure>) -> ErrorKind {
    result.map(|_| ()).expect_err("refused").kind()
}

/// A request with a key of its own.
fn keyed(mut request: Value) -> Value {
    if request.get("idempotency_key").is_none() {
        request["idempotency_key"] = next_id().to_string().into();
    }
    request
}

impl<M: Metadata> World<M> {
    fn deadline(&self) -> Deadline {
        Deadline(self.clock.now() + Duration::from_secs(30))
    }

    async fn permit<R: Request + DeserializeOwned>(
        &self,
        key: &str,
        guard: Guard<R>,
        request: impl Serialize,
    ) -> Result<Permit<R>, Failure> {
        let key = Credential(key.to_owned().into());
        let entrant = self.gate.enter(&key, self.deadline()).await;
        let body = serde_json::to_vec(&request).expect("JSON");
        guard.admit(entrant?, &body)
    }

    async fn operator(&self) -> String {
        use secrecy::ExposeSecret;
        let expires = self.clock.wall_time() + DAY;
        let key = self.control.operator_key(expires, self.deadline()).await;
        key.expect("operator key").0.expose_secret().to_owned()
    }

    async fn manage(&self, key: &str, action: Value) -> Result<ManageTenantResponse, Failure> {
        let request = keyed(action);
        let permit = self.permit(key, operator_guard(), request).await?;
        self.control.manage_tenant(permit, self.deadline()).await
    }

    async fn change(&self, key: &str, change: Value) -> Result<ChangeCatalogResponse, Failure> {
        let request = keyed(change);
        let permit = self.permit(key, catalog_guard(), request).await?;
        self.control.change_catalog(permit, self.deadline()).await
    }

    /// Create a tenant and return its ID and its administrator's key.
    async fn tenant(&self, operator: &str, name: &str) -> (String, String) {
        let made = self.manage(operator, create(name)).await.expect("tenant");
        (made.tenant_id, made.admin_key.expect("first key"))
    }

    /// Create an account with one key, which can use its grants to the full.
    async fn account(&self, admin: &str, grants: &[Value], permissions: Value) -> String {
        let account = json!({"create_principal": {"display_name": "Agent"}});
        let account = self.change(admin, account).await.expect("account");
        let account = account.assigned_id.expect("ID");
        for grant in grants {
            let mut grant = grant.clone();
            grant["principal_id"] = account.as_str().into();
            self.change(admin, json!({ "grant": grant }))
                .await
                .expect("grant");
        }
        let issue = json!({"issue_credential": {"principal_id": account,
            "permissions": permissions, "expires_at": EXPIRES}});
        let issued = self.change(admin, issue).await.expect("key");
        issued.issued_credential.expect("new key")
    }

    fn commits(&self) -> commit::Service<M, impl BlobStore, SimClock, fn() -> Uuid> {
        let blobs = Arc::new(blobs(self.dir.path(), self.clock).expect("blobs"));
        let limits = CommitLimits::default();
        commit::Service::new(self.store.clone(), blobs, self.clock, next_id, limits)
    }

    async fn write(&self, key: &str, slug: &str) -> Result<CommitResponse, Failure> {
        self.send(
            key,
            json!({"base": {"seq": 0},
            "updates": [{"put": {"slug": slug, "kind": "Page"}}]}),
        )
        .await
    }

    async fn send(&self, key: &str, request: Value) -> Result<CommitResponse, Failure> {
        let guard = commit::guard(CommitLimits::default());
        let permit = self.permit(key, guard, keyed(request)).await?;
        self.commits().commit(permit, self.deadline()).await
    }

    async fn capture(&self, key: &str, origin: &str) -> Result<CaptureResponse, Failure> {
        let request = keyed(json!({"files": [{"origin": origin,
            "media_type": "text/plain", "data": "dGV4dA=="}]}));
        let guard = Guard::default().then(CommitLimits::default());
        let permit = self.permit(key, guard, request).await?;
        self.commits().capture(permit, self.deadline()).await
    }
}

fn create(name: &str) -> Value {
    json!({"create": {"name": name, "admin_key_expires_at": EXPIRES}})
}

fn page() -> Value {
    json!({"define_kind": {"kind": "Page", "schema": {"type": "object"}, "mode": "enforce"}})
}

fn whole(permission: &str) -> Value {
    json!({"permission": permission, "tenant": true})
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_means_nothing_in_another_tenant() {
    let world = world().await;
    let operator = world.operator().await;
    let write = || json!([{"permission": "write"}]);
    let mut agents = Vec::new();
    for name in ["acme", "globex"] {
        let (_, admin) = world.tenant(&operator, name).await;
        world.change(&admin, page()).await.expect("kind");
        agents.push(world.account(&admin, &[whole("write")], write()).await);
    }
    // Both tenants have the same positions, with commits of their own.
    let mut snapshots = Vec::new();
    for agent in &agents {
        let made = world.write(agent, "first").await.expect("page");
        snapshots.push(made.snapshot.expect("snapshot"));
    }
    let send = async |agent: &str, snapshot: &str| {
        let updates = json!([{"put": {"slug": "second", "kind": "Page"}}]);
        let request = json!({"snapshot": snapshot, "updates": updates});
        world.send(agent, request).await
    };
    assert_eq!(
        kind(send(&agents[1], &snapshots[0]).await),
        ErrorKind::InvalidCursor
    );
    send(&agents[1], &snapshots[1]).await.expect("its own");
}

#[tokio::test(start_paused = true)]
async fn an_empty_database_becomes_a_tenant_that_an_agent_writes_to() {
    let world = world().await;
    let operator = world.operator().await;
    let (tenant, admin) = world.tenant(&operator, "acme").await;
    world.change(&admin, page()).await.expect("kind");
    let write = json!([{"permission": "write"}]);
    let agent = world.account(&admin, &[whole("write")], write).await;
    let made = world.write(&agent, "northwind").await.expect("page");
    assert_eq!(made.entries.len(), 1);

    // Every change is a commit of its tenant with one event. Only the kind is a new version
    // of the definitions. Accounts, grants and keys leave them as they are.
    let id = TenantId(tenant.parse().expect("ID"));
    let events = world.store.read(id, Seq(1), 10, world.deadline()).await;
    let events = events.expect("events");
    let decoded = events
        .iter()
        .map(|event| SubscribeResponse::decode(&*event.payload));
    let decoded: Vec<_> = decoded.collect::<Result<_, _>>().expect("payloads");
    let versions = decoded.iter().map(|commit| {
        let event = serde_json::to_value(&commit.events).expect("JSON");
        event[0]["catalog_changed"]["version"].clone()
    });
    let versions: Vec<_> = versions.collect();
    assert_eq!(
        versions,
        [
            json!(null),
            json!("1"),
            json!("1"),
            json!("1"),
            json!("1"),
            json!(null)
        ]
    );
    let mut tx = world
        .store
        .begin(id, world.deadline())
        .await
        .expect("begin");
    tx.lock_head().await.expect("head");
    let mut images = Vec::new();
    for seq in 1..=6 {
        let changes = tx.changes_of(Seq(seq)).await.expect("changes");
        let image = |change: &RowChange| matches!(change, RowChange::Catalog(_));
        if changes.iter().any(image) {
            images.push(seq);
        }
        // A new key is stored by itself, so an account can have any number of them.
        let key = |change: &RowChange| matches!(change, RowChange::Credential(..));
        if seq == 5 {
            assert!(changes.len() == 1 && changes.iter().all(key), "{changes:?}");
        }
    }
    assert_eq!(images, [2]);
    drop(tx);

    // The operator sees nothing of it, and a second key opens the same account.
    assert_eq!(
        kind(world.write(&operator, "x").await),
        ErrorKind::PermissionDenied
    );
    let second = world.operator().await;
    assert_ne!(second, operator);
    let suspend = json!({ "suspend": tenant });
    assert_eq!(
        world.manage(&second, suspend).await.expect("suspend").state,
        "suspended"
    );
    for key in [&agent, &admin] {
        assert_eq!(
            kind(world.write(key, "x").await),
            ErrorKind::Unauthenticated
        );
    }
    let resume = json!({ "resume": tenant });
    world
        .manage(&operator, resume.clone())
        .await
        .expect("resume");
    world.write(&agent, "second").await.expect("open again");
    let deleted = world.manage(&operator, json!({ "delete": tenant })).await;
    assert_eq!(deleted.expect("delete").state, "deleting");
    assert_eq!(
        kind(world.write(&agent, "third").await),
        ErrorKind::Unauthenticated
    );
    assert_eq!(
        kind(world.manage(&operator, resume).await),
        ErrorKind::InvalidUpdate
    );
    // Its name is free again.
    let (next, _) = world.tenant(&operator, "acme").await;
    assert_ne!(next, tenant);
}

#[tokio::test(start_paused = true)]
async fn administrators_stay_inside_their_tenant() {
    let world = world().await;
    let operator = world.operator().await;
    let (acme, admin) = world.tenant(&operator, "acme").await;
    let (_, other) = world.tenant(&operator, "other").await;
    let suspend = json!({ "suspend": acme });
    for key in [&admin, &other] {
        let refused = world.manage(key, suspend.clone()).await;
        assert_eq!(kind(refused), ErrorKind::PermissionDenied);
    }
    // The operator's tenant has accounts but can never hold an entry.
    assert_eq!(
        kind(world.change(&operator, page()).await),
        ErrorKind::PermissionDenied
    );
    let admins = json!([{"permission": "admin"}]);
    let colleague = world.account(&operator, &[whole("admin")], admins).await;
    world
        .manage(&colleague, suspend)
        .await
        .expect("a second operator");
    // A new key works even if the operator's account was closed.
    let close = json!({ "disable_principal": Uuid::nil() });
    world.change(&colleague, close).await.expect("disable");
    let resume = json!({ "resume": acme });
    let closed = world.manage(&operator, resume.clone()).await;
    assert_eq!(kind(closed), ErrorKind::Unauthenticated);
    let operator = world.operator().await;
    world.manage(&operator, resume).await.expect("way back in");
    let own = json!({ "suspend": TenantId::OPERATOR.0 });
    assert_eq!(
        kind(world.manage(&operator, own).await),
        ErrorKind::InvalidUpdate
    );

    // Administration of a part, by the grant or by the key, administers nothing.
    world.change(&other, page()).await.expect("kind");
    let part = json!({"permission": "admin", "kind": "Page"});
    let label = json!({"permission": "admin", "access_label": "default"});
    let whole_key = json!([{"permission": "admin"}]);
    let narrow = world.account(&other, &[part, label], whole_key).await;
    let narrow_key = json!([{"permission": "admin", "kinds": ["Page"]}]);
    let narrow_key = world.account(&other, &[whole("admin")], narrow_key).await;
    for key in [narrow, narrow_key] {
        let change = json!({"define_label": "public"});
        assert_eq!(
            kind(world.change(&key, change).await),
            ErrorKind::PermissionDenied
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_grant_names_a_kind_and_a_label() {
    let world = world().await;
    let operator = world.operator().await;
    let (_, admin) = world.tenant(&operator, "acme").await;
    let note = json!({"define_kind": {"kind": "Note", "schema": {}, "mode": "off"}});
    for change in [page(), note, json!({"define_label": "secret"})] {
        world.change(&admin, change).await.expect("definition");
    }
    let write = |mut grant: Value| {
        grant["permission"] = "write".into();
        grant
    };
    // Without a label a grant is on `default`, and without a kind on every kind.
    let pages = [
        json!({"kind": "Page"}),
        json!({"kind": "Page", "access_label": "secret"}),
        json!({"kind": "Note"}),
    ];
    let every = [json!({"access_label": "secret"})];
    for (name, grants, expected) in [
        ("pages", &pages[..], [true, true, true, false]),
        ("every", &every[..], [false, true, false, true]),
    ] {
        let grants: Vec<_> = grants.iter().cloned().map(write).collect();
        let key = json!([{"permission": "write"}]);
        let key = world.account(&admin, &grants, key).await;
        let mut written = Vec::new();
        for (kind, label) in [
            ("Page", "default"),
            ("Page", "secret"),
            ("Note", "default"),
            ("Note", "secret"),
        ] {
            let slug = format!("{name}-{kind}-{label}").to_lowercase();
            let put = json!({"put": {"slug": slug, "kind": kind, "access_label": label}});
            let commit = json!({"base": {"seq": 0}, "updates": [put]});
            let answer = world.send(&key, commit).await;
            written.push(match answer {
                Ok(_) => true,
                Err(refused) => {
                    assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
                    false
                }
            });
        }
        assert_eq!(written, expected, "{name}");
    }

    let account = json!({"create_principal": {"display_name": "Agent"}});
    let account = world.change(&admin, account).await.expect("account");
    for (scope, expected) in [
        (json!({}), ErrorKind::InvalidUpdate),
        (
            json!({"tenant": true, "kind": "Page"}),
            ErrorKind::InvalidUpdate,
        ),
        (json!({"kind": "Other"}), ErrorKind::NotFound),
        (json!({"access_label": "other"}), ErrorKind::NotFound),
    ] {
        let mut grant = write(scope.clone());
        grant["principal_id"] = account.assigned_id.clone().into();
        let refused = world.change(&admin, json!({ "grant": grant })).await;
        assert_eq!(kind(refused), expected, "{scope}");
    }
}

#[tokio::test(start_paused = true)]
async fn keys_and_accounts_can_be_withdrawn() {
    let world = world().await;
    let operator = world.operator().await;
    let (_, admin) = world.tenant(&operator, "acme").await;
    world.change(&admin, page()).await.expect("kind");
    let account = json!({"create_principal": {"display_name": "Agent"}});
    let account = world
        .change(&admin, account)
        .await
        .expect("account")
        .assigned_id;
    let account = account.expect("ID");
    let grant = json!({"grant": {"principal_id": account, "permission": "write", "tenant": true}});
    let grant = world
        .change(&admin, grant)
        .await
        .expect("grant")
        .assigned_id;
    let issue = json!({"issue_credential": {"principal_id": account,
        "permissions": [{"permission": "write"}], "expires_at": EXPIRES}});
    let first = world
        .change(&admin, issue.clone())
        .await
        .expect("first key");
    let second = world.change(&admin, issue).await.expect("second key");
    let [one, two] = [&first, &second].map(|made| made.issued_credential.clone().expect("key"));

    let revoke = json!({"revoke_credential":
        {"principal_id": account, "credential_id": first.assigned_id}});
    world.change(&admin, revoke).await.expect("revoke one key");
    assert_eq!(
        kind(world.write(&one, "a").await),
        ErrorKind::Unauthenticated
    );
    let request = json!({"base": {"seq": 0}, "idempotency_key": "once",
        "updates": [{"put": {"slug": "a", "kind": "Page"}}]});
    let made = world.send(&two, request.clone()).await;
    let made = made.expect("the other key");
    assert_eq!(world.send(&two, request.clone()).await, Ok(made));
    let revoke = json!({"revoke_grant": {"principal_id": account, "grant_id": grant}});
    world
        .change(&admin, revoke.clone())
        .await
        .expect("revoke the grant");
    assert_eq!(
        kind(world.write(&two, "b").await),
        ErrorKind::PermissionDenied
    );
    // Nor does a retry still tell what the commit did.
    assert_eq!(
        kind(world.send(&two, request).await),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        kind(world.change(&admin, revoke).await),
        ErrorKind::NotFound
    );
    let disable = json!({ "disable_principal": account });
    world.change(&admin, disable).await.expect("disable");
    assert_eq!(
        kind(world.write(&two, "b").await),
        ErrorKind::Unauthenticated
    );
    // Keys end by themselves too.
    tokio::time::sleep(32 * DAY).await;
    assert_eq!(
        kind(world.change(&admin, page()).await),
        ErrorKind::Unauthenticated
    );
}

#[tokio::test(start_paused = true)]
async fn a_retry_repeats_the_answer_but_never_a_key() {
    let world = world().await;
    let operator = world.operator().await;
    let mut request = create("acme");
    request["idempotency_key"] = "t-1".into();
    let made = world
        .manage(&operator, request.clone())
        .await
        .expect("tenant");
    let again = world
        .manage(&operator, request.clone())
        .await
        .expect("retry");
    assert_eq!((&again.tenant_id, again.admin_key), (&made.tenant_id, None));
    request["create"]["name"] = "acme-2".into();
    assert_eq!(
        kind(world.manage(&operator, request).await),
        ErrorKind::IdempotencyMismatch
    );
    assert_eq!(
        kind(world.manage(&operator, create("acme")).await),
        ErrorKind::NameTaken
    );

    let admin = made.admin_key.expect("first key");
    let account = json!({"create_principal": {"display_name": "Agent"}});
    let account = world
        .change(&admin, account)
        .await
        .expect("account")
        .assigned_id;
    let issue = json!({"idempotency_key": "k-1", "issue_credential": {"principal_id": account,
        "permissions": [{"permission": "read"}], "expires_at": EXPIRES}});
    let issued = world.change(&admin, issue.clone()).await.expect("key");
    // Later changes do not alter the answer.
    let mut define = page();
    define["idempotency_key"] = "d-1".into();
    let defined = world.change(&admin, define.clone()).await.expect("kind");
    assert_eq!(defined.catalog_version, issued.catalog_version + 1);
    world.change(&admin, page()).await.expect("kind again");
    assert_eq!(world.change(&admin, define).await, Ok(defined));
    let again = world.change(&admin, issue).await.expect("retry");
    assert!(issued.issued_credential.is_some());
    let without_key = ChangeCatalogResponse {
        issued_credential: None,
        ..issued
    };
    assert_eq!(again, without_key);
}

#[tokio::test(start_paused = true)]
async fn definitions_follow_their_rules() {
    let world = world().await;
    let operator = world.operator().await;
    let (_, admin) = world.tenant(&operator, "acme").await;
    let relation = |symmetric: bool| {
        json!({"define_relation": {"name": "uses", "from_kinds": ["Page"], "to_kinds": ["Page"],
            "strength": "weak", "symmetric": symmetric}})
    };
    let setting =
        |kind: &str| json!({"set_setting": {"name": "capture.source_kind", "value": kind}});
    assert_eq!(
        kind(world.change(&admin, relation(false)).await),
        ErrorKind::NotFound
    );
    let report = json!({"define_kind": {"kind": "Report", "schema": {}, "mode": "off",
        "interfaces": ["Source"]}});
    let label = json!({"define_label": "public"});
    for change in [
        page(),
        report,
        relation(false),
        relation(false),
        setting("Report"),
        label,
    ] {
        world
            .change(&admin, change.clone())
            .await
            .unwrap_or_else(|e| panic!("{change}: {e}"));
    }
    let schema = json!({"kind": "Page", "schema": {"type": 7}, "mode": "off"});
    let expired = json!({"principal_id": Uuid::from_u128(5), "permissions": []});
    for (change, expected) in [
        (relation(true), ErrorKind::InvalidUpdate),
        (setting("Page"), ErrorKind::InvalidUpdate),
        (setting("Unknown"), ErrorKind::NotFound),
        (
            json!({"set_setting": {"name": "other", "value": 1}}),
            ErrorKind::NotFound,
        ),
        (json!({ "define_kind": schema }), ErrorKind::InvalidUpdate),
        (
            json!({"define_kind": {"kind": "Page", "mode": "strict"}}),
            ErrorKind::InvalidUpdate,
        ),
        (json!({"define_label": "public"}), ErrorKind::NameTaken),
        (json!({"define_label": "default"}), ErrorKind::NameTaken),
        (json!({"retire_label": "default"}), ErrorKind::NotFound),
        (json!({"retire_relation": "unknown"}), ErrorKind::NotFound),
        (json!({ "issue_credential": expired }), ErrorKind::NotFound),
        (
            json!({"define_space": {"name": "x"}}),
            ErrorKind::UnsupportedUpdate,
        ),
        (json!({}), ErrorKind::UnsupportedUpdate),
    ] {
        let refused = world.change(&admin, change.clone()).await;
        assert_eq!(kind(refused), expected, "{change}");
    }

    let grants = [whole("write")];
    let agent = world
        .account(&admin, &grants, json!([{"permission": "write"}]))
        .await;
    world.write(&agent, "page").await.expect("page");
    // Only an unused label can be retired. Defining it again brings it back.
    for change in ["retire_label", "define_label"] {
        world
            .change(&admin, json!({ change: "public" }))
            .await
            .expect(change);
    }
    world
        .change(&admin, json!({"retire_relation": "uses"}))
        .await
        .expect("retire");

    let read = async |name: &str| {
        let request = GetSettingRequest {
            name: name.to_owned(),
        };
        let permit = world.permit(&admin, Guard::default(), request).await?;
        world.control.get_setting(permit, world.deadline()).await
    };
    let value = read("capture.source_kind").await.expect("setting").setting;
    let value = serde_json::to_value(value.expect("setting").value).expect("JSON");
    assert_eq!(value, "Report");
    assert_eq!(kind(read("other").await), ErrorKind::NotFound);
}

#[tokio::test(start_paused = true)]
async fn a_capture_needs_a_kind_that_can_hold_revisions() {
    let world = world().await;
    let operator = world.operator().await;
    let (_, admin) = world.tenant(&operator, "acme").await;
    let report = |interfaces: Value| {
        json!({"define_kind": {"kind": "Report", "schema": {}, "mode": "off",
            "interfaces": interfaces}})
    };
    let write = json!([{"permission": "write"}]);
    let agent = world.account(&admin, &[whole("write")], write).await;
    let setting = json!({"set_setting": {"name": "capture.source_kind", "value": "Report"}});
    for change in [report(json!(["Source"])), setting, report(json!([]))] {
        world.change(&admin, change).await.expect("definition");
    }
    let refused = world.capture(&agent, "a.txt").await;
    assert_eq!(kind(refused), ErrorKind::InvalidUpdate);
    let restored = report(json!(["Source"]));
    world.change(&admin, restored).await.expect("definition");
    let captured = world.capture(&agent, "a.txt").await.expect("capture");
    assert_eq!(captured.files[0].created, Some(true));
}

#[tokio::test(start_paused = true)]
async fn the_operator_reopens_a_tenant_that_lost_its_keys() {
    let world = world().await;
    let operator = world.operator().await;
    let (tenant, admin) = world.tenant(&operator, "acme").await;
    world.change(&admin, page()).await.expect("kind");
    tokio::time::sleep(32 * DAY).await;
    let label = |name: &str| json!({ "define_label": name });
    let lost = world.change(&admin, label("a")).await;
    assert_eq!(kind(lost), ErrorKind::Unauthenticated);

    let operator = world.operator().await;
    let issue = json!({"idempotency_key": "again", "issue_admin_key":
        {"tenant_id": tenant, "admin_key_expires_at": "1970-04-01T00:00:00Z"}});
    let made = world.manage(&operator, issue.clone()).await.expect("key");
    assert_eq!((&made.tenant_id, made.state.as_str()), (&tenant, "active"));
    let admin = made.admin_key.expect("new key");
    world.change(&admin, label("a")).await.expect("open again");
    // The key is shown once, and only the operator can ask for one.
    let again = world.manage(&operator, issue.clone()).await.expect("retry");
    assert_eq!(again.admin_key, None);
    let mut own = issue.clone();
    own["idempotency_key"] = "own".into();
    let refused = world.manage(&admin, own.clone()).await;
    assert_eq!(kind(refused), ErrorKind::PermissionDenied);

    // A suspended tenant stays suspended. One that is being deleted gets no key.
    let change = async |action: &str| {
        let changed = world.manage(&operator, json!({ action: tenant })).await;
        changed.expect(action);
    };
    change("suspend").await;
    let made = world.manage(&operator, own).await.expect("key");
    assert_eq!(made.state, "suspended");
    let admin = made.admin_key.expect("new key");
    let closed = world.change(&admin, label("b")).await;
    assert_eq!(kind(closed), ErrorKind::Unauthenticated);
    change("resume").await;
    world.change(&admin, label("b")).await.expect("open");
    change("delete").await;
    let mut late = issue;
    late["idempotency_key"] = "late".into();
    let refused = world.manage(&operator, late).await;
    assert_eq!(kind(refused), ErrorKind::InvalidUpdate);
}

#[tokio::test(start_paused = true)]
async fn an_interrupted_creation_is_finished_unless_the_tenant_was_deleted() {
    let world = world().await;
    let operator = world.operator().await;
    for deleted in [false, true] {
        let mut request = create("acme");
        request["idempotency_key"] = format!("create-{deleted}").into();
        CRASH.set(true);
        let died = AssertUnwindSafe(world.manage(&operator, request.clone()));
        assert!(died.catch_unwind().await.is_err());
        let mut tx = world
            .store
            .begin(TenantId::OPERATOR, world.deadline())
            .await
            .expect("begin");
        tx.lock_head().await.expect("operator head");
        let acme = Name::new("acme").expect("name");
        let id = tx.tenant_named(&acme).await.expect("lookup");
        let id = id.expect("the tenant is listed");
        drop(tx);
        let delete = json!({ "delete": id.0 });
        if deleted {
            world.manage(&operator, delete).await.expect("delete");
            let late = world.manage(&operator, request).await;
            assert_eq!(kind(late), ErrorKind::InvalidUpdate);
            let head = world.store.applied_head(id, world.deadline()).await;
            assert_eq!(head, Ok(None));
        } else {
            let made = world.manage(&operator, request.clone()).await;
            let made = made.expect("retry");
            assert_eq!(made.tenant_id, id.0.to_string());
            let admin = made.admin_key.expect("first key");
            world.change(&admin, page()).await.expect("kind");
            world.manage(&operator, delete).await.expect("delete");
            // A creation that was finished keeps its answer.
            let again = world.manage(&operator, request).await.expect("retry");
            assert_eq!((again.state.as_str(), again.admin_key), ("active", None));
        }
    }
}
