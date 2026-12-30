//! Black-box contract for a complete metadata provider. Use a fresh, isolated
//! database for each run. The provider and the test must use the same clock.

mod anchors;
mod citations;
mod groups;
mod limits;
mod listings;
mod reads;
mod relations;
mod sources;
mod tenants;
mod writes;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    AnchorId, BlobKey, BlockId, BlockRange, Caller, CommitId, CommitRef, CredentialId, Deadline,
    EntryId, GrantId, Kinds, MappedBlock, Name, Origin, Permission, Principal, PrincipalId,
    PrincipalKind, RelationId, RelationType, RepresentationId, Scopes, Seq, SessionId, Snapshot,
    TenantId,
};
use tuskdb_security::auth::AccessReader;
use tuskdb_security::policy::{Access, Account, Grant, Target};
use uuid::Uuid;

use crate::feed::{ChangeEvent, ConsumerName, CursorStore, OutboxReader};
use crate::model::{
    Anchor, Catalog, CatalogVersion, CommitRecord, Entry, IdempotencyKey, KindDefinition, Relation,
    RelationDefinition, Representation, RepresentationKey, Resolved, ResultId, Revision, Row,
    RowChange, RowKey, SchemaMode, Source, StoredOutcome, Strength, Tenant, TenantState,
    VersionedRow,
};
use crate::traits::{CatalogStore, CommitTx, MetadataStore, SnapshotStore, StoreError};

pub use tenants::check_tenants;

/// All ports that must observe the same tenant history. Implemented automatically
/// for a provider exposing the writer, reader, catalog, outbox and cursor ports.
pub trait Provider:
    MetadataStore + SnapshotStore + CatalogStore + AccessReader + OutboxReader + CursorStore
{
}

impl<T> Provider for T where
    T: MetadataStore + SnapshotStore + CatalogStore + AccessReader + OutboxReader + CursorStore
{
}

const TENANT: TenantId = TenantId(Uuid::from_u128(1));
/// A deletion claim that outlives every case.
const HOUR: Duration = Duration::from_secs(3600);
const OTHER: TenantId = TenantId(Uuid::from_u128(2));
const AUTHOR: PrincipalId = PrincipalId(Uuid::from_u128(3));
const CREDENTIAL: CredentialId = CredentialId(Uuid::from_u128(4));
const PAGE: EntryId = EntryId(Uuid::from_u128(5));
const SOURCE: EntryId = EntryId(Uuid::from_u128(6));
const FORMER: EntryId = EntryId(Uuid::from_u128(15));
const BODY: BlobKey = BlobKey {
    tenant: TENANT,
    sha256: [7; 32],
};

/// An entry found without a redirect.
fn direct(entry: EntryId) -> Resolved {
    Resolved {
        entry,
        redirects: vec![],
    }
}

// One budget covers a whole check, which takes a minute on the slowest driver.
fn deadline(clock: &impl Clock) -> Deadline {
    Deadline(clock.now() + Duration::from_secs(300))
}

fn name(value: &str) -> Name {
    Name::new(value).expect("valid fixture name")
}

/// The author of the seeded history.
pub fn caller() -> Caller {
    Caller {
        tenant: TENANT,
        credential: CREDENTIAL,
        principal: Principal {
            id: AUTHOR,
            kind: PrincipalKind::Account,
            scopes: Scopes([(Permission::Read, Kinds::Only([name("Page")].into()))].into()),
        },
    }
}

pub(crate) fn catalog() -> Catalog {
    let page = KindDefinition {
        version: 1,
        schema: serde_json::json!({"type": "object"}),
        interfaces: BTreeSet::new(),
        mode: SchemaMode::Enforce,
    };
    let uses = RelationDefinition {
        version: 1,
        from_kinds: [name("Page")].into(),
        to_kinds: [name("Page")].into(),
        strength: Strength::Weak,
        symmetric: false,
        inverse: Some("used by".to_owned()),
        retired: false,
    };
    Catalog {
        version: CatalogVersion(1),
        kinds: [(name("Page"), page)].into(),
        relations: [
            (RelationType(name("uses")), uses.clone()),
            (
                RelationType(name("works_with")),
                RelationDefinition {
                    symmetric: true,
                    ..uses
                },
            ),
        ]
        .into(),
        labels: [(name("public"), false), (name("restricted"), false)].into(),
        settings: [(name("capture.source_kind"), "Page".into())].into(),
    }
}

fn access() -> Access {
    let grant = Grant {
        permission: Permission::Read,
        target: Target::Entries {
            kind: Some(name("Page")),
            label: name("public"),
        },
    };
    let account = Account {
        kind: PrincipalKind::Account,
        display_name: "Author".to_owned(),
        disabled: false,
        grants: [(GrantId(Uuid::from_u128(1)), grant)].into(),
    };
    Access {
        account,
        credential: None,
    }
}

/// The first commit of a tenant, which lets the author read public pages.
fn setup() -> [RowChange; 2] {
    [
        RowChange::Catalog(Arc::new(catalog())),
        RowChange::Account(AUTHOR, Arc::new(access().account)),
    ]
}

fn at(n: u64) -> CommitRef {
    CommitRef {
        seq: Seq(n),
        id: CommitId(Uuid::from_u128(100 + u128::from(n))),
    }
}

fn event(n: u64) -> ChangeEvent {
    ChangeEvent {
        tenant: TENANT,
        at: at(n),
        payload: n.to_be_bytes().into(),
    }
}

fn record(n: u64) -> CommitRecord {
    CommitRecord {
        principal: AUTHOR,
        credential: CREDENTIAL,
        session: None,
        base: Seq(n - 1),
        seen_own: vec![],
        catalog: CatalogVersion(u64::from(n > 1)),
        created: SystemTime::UNIX_EPOCH + Duration::from_secs(n),
        message: Some(format!("Commit {n}")),
        outcome: StoredOutcome {
            key: IdempotencyKey {
                requester: AUTHOR,
                name: name(&format!("request-{n}")),
            },
            request_hash: [n as u8; 32],
            commit: Some(at(n)),
            base: Seq(n - 1),
            results: vec![ResultId {
                id: PAGE.0,
                reused: false,
                revision: None,
            }],
        },
    }
}

fn noop() -> StoredOutcome {
    StoredOutcome {
        key: IdempotencyKey {
            requester: AUTHOR,
            name: name("unchanged"),
        },
        request_hash: [0; 32],
        commit: None,
        base: Seq(0),
        results: vec![ResultId {
            id: SOURCE.0,
            reused: true,
            revision: None,
        }],
    }
}

fn page(start: u64) -> Entry {
    Entry {
        id: PAGE,
        slug: name("northwind"),
        kind: name("Page"),
        label: name("public"),
        properties: [("active".to_owned(), true.into())].into(),
        body: Some(BODY),
        blocks: vec![MappedBlock {
            range: BlockRange {
                id: BlockId(name("b7")),
                start,
                end: start + 4,
            },
            text_hash: [start as u8; 32],
        }],
    }
}

fn source(slug: &str) -> Entry {
    Entry {
        id: SOURCE,
        slug: name(slug),
        body: None,
        blocks: vec![],
        ..page(0)
    }
}

fn former() -> Entry {
    Entry {
        id: FORMER,
        ..source("former")
    }
}

fn uses() -> Relation {
    Relation {
        id: RelationId(Uuid::from_u128(10)),
        kind: RelationType(name("uses")),
        from: PAGE,
        to: SOURCE,
        properties: [("since".to_owned(), 2026.into())].into(),
    }
}

/// A source with one revision, its text and one anchor in that text, all numbered `n`.
fn evidence(tenant: TenantId, source: EntryId, n: u8) -> ([RowChange; 4], [BlobKey; 2]) {
    let [raw, text] = [n, n + 100].map(|byte| BlobKey {
        tenant,
        sha256: [byte; 32],
    });
    let id = Uuid::from_u128(n.into());
    let label = name(&n.to_string());
    let rows = [
        Row::Source(Source {
            entry: source,
            origin: Origin::new(label.as_str()).expect("fixture origin"),
        }),
        Row::Revision(Revision {
            source,
            number: 1,
            blob: raw,
            media_type: "text/plain".to_owned(),
            size: 8,
            captured: SystemTime::UNIX_EPOCH,
            captured_by: AUTHOR,
        }),
        Row::Representation(Representation {
            id: RepresentationId(id),
            key: RepresentationKey {
                input: raw.sha256,
                producer: name("text"),
                version: name("1"),
                config: label,
            },
            text,
            layout: None,
            extracted: BTreeMap::new(),
        }),
        Row::Anchor(Anchor {
            id: AnchorId(id),
            source,
            revision: 1,
            representation: Some(RepresentationId(id)),
            matcher: name("1"),
            selectors: serde_json::json!([{"exact": "450 Wh/kg"}]),
            quote_hash: Some([n; 32]),
        }),
    ];
    (rows.map(put), [raw, text])
}

fn put(row: Row) -> RowChange {
    RowChange::Put(Arc::new(row))
}

fn version(n: u64, entry: Entry) -> VersionedRow {
    VersionedRow {
        at: at(n),
        row: Arc::new(Row::Entry(entry)),
        redacted: false,
    }
}

fn snapshot(base: u64) -> Snapshot {
    Snapshot {
        tenant: TENANT,
        base: Seq(base),
        own: vec![],
    }
}

async fn locked(store: &impl Provider, head: u64, d: Deadline) -> impl CommitTx {
    let mut tx = store
        .begin(TENANT, d)
        .await
        .expect("begin tenant transaction");
    assert_eq!(tx.lock_head().await, Ok(Seq(head)));
    tx
}

async fn stage(tx: &mut impl CommitTx, record: &CommitRecord, changes: &[RowChange]) {
    let at = record.outcome.commit.expect("fixture creates a commit");
    tx.put_commit(record).await.expect("stage history");
    tx.write(at.seq, changes).await.expect("stage all rows");
    tx.append_outbox(&event(at.seq.0))
        .await
        .expect("stage envelope");
    tx.advance_head(at.seq).await.expect("advance exactly once");
}

async fn publish(store: &impl Provider, n: u64, changes: &[RowChange], d: Deadline) {
    let mut tx = locked(store, n - 1, d).await;
    stage(&mut tx, &record(n), changes).await;
    tx.commit().await.expect("publish complete transaction");
}

/// Add an active tenant to the operator's list, so that its principals have access.
///
/// # Panics
/// Panics on a failed write.
pub async fn register(store: &impl Provider, tenant: TenantId, d: Deadline) {
    let active = Tenant {
        name: name(&tenant.0.to_string()),
        state: TenantState::Active,
    };
    let mut tx = store.begin(TenantId::OPERATOR, d).await.expect("begin");
    let next = tx.lock_head().await.expect("operator head").0 + 1;
    let mut record = record(next);
    record.catalog = CatalogVersion(0);
    tx.put_commit(&record).await.expect("stage history");
    let changes = [RowChange::Tenant(tenant, active)];
    tx.write(Seq(next), &changes).await.expect("stage tenant");
    let event = ChangeEvent {
        tenant: TenantId::OPERATOR,
        ..event(next)
    };
    tx.append_outbox(&event).await.expect("stage envelope");
    tx.advance_head(Seq(next)).await.expect("advance");
    tx.commit().await.expect("publish tenant");
}

/// Populate a fresh store with history, a session overlay, a no-op, a cursor and a
/// pruned outbox. Return the generated lease ID to pass to [verify_reopened].
///
/// # Panics
/// Panics on a failed write or an unexpected head.
pub async fn seed(store: &impl Provider, clock: &impl Clock) -> SessionId {
    let d = deadline(clock);
    register(store, TENANT, d).await;
    publish(store, 1, &setup(), d).await;
    store
        .hold_blobs(BODY.tenant, &[BODY], clock.wall_time(), d)
        .await
        .expect("record upload");
    let initial = [
        put(Row::Entry(page(0))),
        put(Row::Entry(source("report"))),
        put(Row::Alias(name("latest"), SOURCE)),
        put(Row::Relation(uses())),
    ];
    let mut tx = locked(store, 1, d).await;
    tx.reserve_blobs(&[BODY])
        .await
        .expect("reserve pending body");
    stage(&mut tx, &record(2), &initial).await;
    tx.commit().await.expect("publish initial entries");

    let lease = store
        .open_session(&caller(), Duration::from_secs(3600), d)
        .await
        .expect("open lease");
    assert_eq!(lease.base, Seq(2));
    publish(
        store,
        3,
        &[
            put(Row::Entry(source("revised"))),
            RowChange::Delete(RowKey::Alias(name("latest"))),
        ],
        d,
    )
    .await;
    let mut tx = locked(store, 3, d).await;
    assert_eq!(
        tx.lock_session(&caller(), lease.id).await,
        Ok(lease.clone())
    );
    tx.reserve_blobs(&[BODY]).await.expect("reuse shared body");
    let own = CommitRecord {
        session: Some(lease.id),
        base: lease.base,
        ..record(4)
    };
    stage(&mut tx, &own, &[put(Row::Entry(page(4)))]).await;
    tx.commit().await.expect("publish map-only edit");

    let mut tx = locked(store, 4, d).await;
    tx.record_noop(&noop())
        .await
        .expect("stage unchanged outcome");
    tx.commit().await.expect("save unchanged outcome");
    let consumer = ConsumerName(name("index"));
    assert_eq!(
        store.acknowledge(TENANT, AUTHOR, &consumer, at(3), d).await,
        Ok(at(3))
    );
    store
        .prune(TENANT, Seq(2), d)
        .await
        .expect("expire first event");
    lease.id
}

/// Check the state written by [seed], either immediately or after closing and reopening
/// the database. Supply the original lease ID and a clock within its one-hour lifetime.
///
/// # Panics
/// Panics if any acknowledged state was lost, leaked or reordered.
pub async fn verify_reopened(store: &impl Provider, clock: &impl Clock, session: SessionId) {
    let d = deadline(clock);
    assert_eq!(store.applied_head(TENANT, d).await, Ok(Some(at(4))));
    assert_eq!(
        store.find_commit(TENANT, at(3).id, d).await,
        Ok(Some(at(3)))
    );
    assert_eq!(store.find_commit(TENANT, at(9).id, d).await, Ok(None));
    assert_eq!(store.catalog(TENANT, d).await, Ok(Arc::new(catalog())));
    let found = store.access(TENANT, AUTHOR, CREDENTIAL, d).await;
    assert_eq!(found, Ok(Some(access())));
    let stranger = PrincipalId(Uuid::from_u128(11));
    let found = store.access(TENANT, stranger, CREDENTIAL, d).await;
    assert_eq!(found, Ok(None));
    for outcome in [record(4).outcome, noop()] {
        assert_eq!(
            store.prior_outcome(TENANT, &outcome.key, d).await,
            Ok(Some(outcome))
        );
    }
    assert_eq!(store.claim_blob(BODY, HOUR, d).await, Ok(false));
    let lease = store
        .session(&caller(), session, d)
        .await
        .expect("persisted lease");
    assert_eq!(lease.base, Seq(2));
    reads::snapshots(store, session, d).await;
    reads::outbox(store, d).await;
}

/// Stage a complete commit after [seed] and drop it before publication. The provider
/// must then still satisfy [verify_reopened], including after closing and reopening.
///
/// # Panics
/// Panics on a failed staging step or if the dropped commit became visible.
pub async fn abandon(store: &impl Provider, clock: &impl Clock) {
    let d = deadline(clock);
    let mut tx = locked(store, 4, d).await;
    stage(&mut tx, &record(5), &[put(Row::Entry(source("abandoned")))]).await;
    drop(tx);
    assert_eq!(store.applied_head(TENANT, d).await, Ok(Some(at(4))));
}

/// Publish a valid commit after [seed]. A driver test can first store a stray row that
/// only the database's own keys reject.
///
/// # Errors
/// Returns the provider's failure to publish.
///
/// # Panics
/// Panics on a failed staging step.
pub async fn publish_next(store: &impl Provider, clock: &impl Clock) -> Result<(), StoreError> {
    let mut tx = locked(store, 4, deadline(clock)).await;
    stage(&mut tx, &record(5), &[put(Row::Entry(former()))]).await;
    tx.commit().await
}

/// Extend [seed] with an entry published at commit 5 and merged into the page at
/// commit 6 by a redirect. Check the result with [verify_merged].
///
/// # Panics
/// Panics on a failed write.
pub async fn merge(store: &impl Provider, clock: &impl Clock) {
    let d = deadline(clock);
    publish(store, 5, &[put(Row::Entry(former()))], d).await;
    let merge = [
        RowChange::Delete(RowKey::Entry(FORMER)),
        put(Row::Redirect(FORMER, PAGE)),
    ];
    publish(store, 6, &merge, d).await;
}

/// Check point reads, pages and history at old and current bases after [seed] and
/// [merge]. Each read needs only the versions and commits it returns. A durable
/// provider can prove that by first making every version stored at commit 2 and
/// every commit record before commit 6 unreadable.
///
/// # Panics
/// Panics if a read returns a wrong row or touches unrelated history.
pub async fn verify_merged(store: &impl Provider, clock: &impl Clock, session: SessionId) {
    reads::merged(store, session, deadline(clock)).await;
}

/// Exercise all metadata ports on one fresh provider with the supplied clock.
/// For a durable backend also run [seed] and [verify_reopened] across a restart.
///
/// # Panics
/// Panics at the first contract violation.
pub async fn check(store: &impl Provider, clock: &impl Clock) {
    writes::competing_writers(store, clock).await;
    let session = seed(store, clock).await;
    verify_reopened(store, clock, session).await;
    let d = deadline(clock);
    reads::pages(store, d).await;
    reads::unrepresentable_positions(store, session, d).await;
    reads::cursors(store, d).await;
    writes::retry_and_conflicts(store, d).await;
    writes::leases(store, session, clock).await;
    writes::constraints(store, d).await;
    writes::collection(store, clock).await;
    reads::current_visibility(store, clock).await;
    verify_scrubbed(store, clock).await;
    writes::erase_versions(store, clock).await;
    citations::check(store, clock).await;
    relations::check(store, d).await;
    relations::paths(store, d).await;
    limits::check(store, clock).await;
    listings::check(store, clock).await;
    groups::check(store, clock).await;
    tenants::lifecycle(store, d).await;
    tenants::current_kind(store, d).await;
    tenants::positions_are_numbers(store, d).await;
    sources::check(store, clock).await;
    anchors::check(store, clock).await;
}

/// Check the final state of [check] after erasure, including on a reopened database.
///
/// # Panics
/// Panics if the change set used for revert still contains the removed content.
pub async fn verify_scrubbed(store: &impl Provider, clock: &impl Clock) {
    let mut tx = locked(store, 14, deadline(clock)).await;
    let block = tuskdb_common::model::ConflictKey::Block(PAGE, BlockId(name("b7")));
    assert_eq!(
        tx.changed_after(std::slice::from_ref(&block), Seq(2), &[])
            .await,
        // Redacting body text at commit 7 conflicts with citations to its blocks.
        Ok(vec![(block, Seq(7))])
    );
    let changes = tx.changes_of(Seq(2)).await.expect("scrubbed change set");
    for change in changes {
        if let RowChange::Put(row) = change
            && let Row::Entry(e) = row.as_ref()
        {
            assert!(e.body.is_none() && e.blocks.is_empty() && e.properties.is_empty());
        }
    }
}
