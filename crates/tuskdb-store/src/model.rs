//! Provider values. No database driver or wire messages cross these boundaries.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tuskdb_common::model::{
    AnchorId, BlobKey, BlockId, CommitRef, CredentialId, EntryId, MappedBlock, Name, Origin,
    PrincipalId, RelationId, RelationType, RepresentationId, Seq, SessionId, TenantId,
};
use tuskdb_security::policy::{Account, IssuedCredential};
use uuid::Uuid;

/// Request identity shared by commits and unchanged outcomes. Keys are scoped to
/// the requesting principal, so equal names from different principals never meet.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub struct IdempotencyKey {
    /// Original requesting principal, including for delegated operations.
    pub requester: PrincipalId,
    /// Name the client chose for this request.
    pub name: Name,
}

/// One ordered return value. A reused object retains its original ID.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ResultId {
    /// Assigned identifier.
    pub id: Uuid,
    /// Whether this update reused an existing object.
    pub reused: bool,
    /// Revision number, if the object is a captured source.
    pub revision: Option<u64>,
}

/// Retained response for an authorized retry of one canonical request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StoredOutcome {
    /// Unique per requester within this tenant's history.
    pub key: IdempotencyKey,
    /// Digest of the canonical request.
    #[serde(with = "tuskdb_common::base64")]
    pub request_hash: [u8; 32],
    /// Absent for a successful unchanged write.
    pub commit: Option<CommitRef>,
    /// Base the request was checked against, to rebuild the writer's snapshot.
    pub base: Seq,
    /// Assigned IDs and flags in request order.
    pub results: Vec<ResultId>,
}

/// Immutable history record. Its outcome must carry the new commit reference.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CommitRecord {
    /// Effective author.
    pub principal: PrincipalId,
    /// Credential used for this commit.
    pub credential: CredentialId,
    /// Optional session whose overlay includes the commit.
    pub session: Option<SessionId>,
    /// Base used for conflict checks.
    pub base: Seq,
    /// Own commits after the base that the writer had read, in ascending order. The
    /// conflict check excluded exactly these.
    pub seen_own: Vec<Seq>,
    /// Catalog checked under the head lock.
    pub catalog: CatalogVersion,
    /// Provider wall clock when the commit was assembled. Sequences order commits.
    pub created: SystemTime,
    /// Description supplied by the writer.
    pub message: Option<String>,
    /// Replay binding and result.
    pub outcome: StoredOutcome,
}

/// A single lease tied to both principal and credential.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SessionRow {
    /// Server-assigned identity.
    pub id: SessionId,
    /// Tenant boundary.
    pub tenant: TenantId,
    /// Owning account or process.
    pub principal: PrincipalId,
    /// The original credential must still be presented.
    pub credential: CredentialId,
    /// Head at open or last refresh.
    pub base: Seq,
    /// Exclusive expiry on the provider wall clock.
    pub expires: SystemTime,
}

/// Tenant catalog revision. The empty catalog starts at zero.
#[derive(
    Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
pub struct CatalogVersion(pub u64);

/// How strictly properties are checked against a kind's schema.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaMode {
    /// Do not check.
    Off,
    /// Report violations and accept the write.
    Warn,
    /// Refuse the write.
    Enforce,
}

/// A registered kind.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct KindDefinition {
    /// Number of times the kind has been defined.
    pub version: u32,
    /// JSON schema of the properties.
    pub schema: Value,
    /// Interfaces the kind implements, such as `Source`.
    pub interfaces: BTreeSet<Name>,
    /// How violations are treated.
    pub mode: SchemaMode,
}

/// Whether a relation blocks deletion of its target.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strength {
    /// The target cannot be deleted while the relation is live.
    Strong,
    /// The relation has no effect on deletion.
    Weak,
}

/// A registered relation type.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RelationDefinition {
    /// Number of times the type has been defined.
    pub version: u32,
    /// Kinds allowed at the source end.
    pub from_kinds: BTreeSet<Name>,
    /// Kinds allowed at the target end.
    pub to_kinds: BTreeSet<Name>,
    /// Effect on deleting the target.
    pub strength: Strength,
    /// Both endpoint orders name the same relation.
    pub symmetric: bool,
    /// Display name of the opposite direction. Never used for lookup.
    pub inverse: Option<String>,
    /// A retired type accepts no new relations.
    pub retired: bool,
}

/// Definitions a tenant has registered, as one image per version. A change stores a new
/// image, so nothing that grows with principals or entries belongs here. Access of each
/// principal is a row of its own.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    /// Increases by one with every change to these definitions.
    pub version: CatalogVersion,
    /// Kinds by exact name.
    pub kinds: BTreeMap<Name, KindDefinition>,
    /// Relation types by forward name.
    pub relations: BTreeMap<RelationType, RelationDefinition>,
    /// Registered labels. The value is true once the label is retired.
    pub labels: BTreeMap<Name, bool>,
    /// Tenant settings that differ from their defaults.
    pub settings: BTreeMap<Name, Value>,
}

/// A live entry version. The map belongs to this row even when another row shares its blob.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Stable across renames.
    pub id: EntryId,
    /// Current primary name of this version.
    pub slug: Name,
    /// Registered kind.
    pub kind: Name,
    /// Historical label. Authorization uses the latest label.
    pub label: Name,
    /// Validated application properties.
    pub properties: BTreeMap<String, Value>,
    /// Immutable content address, absent for entries without bodies.
    pub body: Option<BlobKey>,
    /// Ordered, validated ranges and hashes for this version.
    pub blocks: Vec<MappedBlock>,
}

/// An exact passage in one revision. Never changes, except that erasing its source clears
/// the representation, the selectors and the quote hash.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Anchor {
    /// Stable identity.
    pub id: AnchorId,
    /// Source entry.
    pub source: EntryId,
    /// Revision the passage was quoted from.
    pub revision: u64,
    /// Text the quote was checked against.
    pub representation: Option<RepresentationId>,
    /// Matcher version that checked the quote.
    pub matcher: Name,
    /// Where the passage is.
    pub selectors: Value,
    /// Hash of the normalized quote.
    #[serde(with = "tuskdb_common::base64::optional")]
    pub quote_hash: Option<[u8; 32]>,
}

/// How an anchor's quote compares with a later revision.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchStatus {
    /// The quote is there.
    Exact,
    /// Only similar passages are there.
    Fuzzy,
    /// Nothing similar is there.
    Orphaned,
}

impl MatchStatus {
    /// Return the public spelling used by the `anchor_status` field.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Fuzzy => "fuzzy",
            Self::Orphaned => "orphaned",
        }
    }
}

/// Recorded result of looking for an anchor's quote in a later revision.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    /// What was compared, by which matcher.
    pub key: ComparisonKey,
    /// Outcome.
    pub status: MatchStatus,
    /// Passages found for a fuzzy match, with scores. Cleared by erasure.
    pub candidates: Vec<Value>,
}

/// A comparison that has not been made yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnchorInput {
    /// Key of the missing result.
    pub key: ComparisonKey,
    /// The anchor's selectors.
    pub selectors: Value,
}

/// Identity of one comparison.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ComparisonKey {
    /// Source entry.
    pub source: EntryId,
    /// Original anchor.
    pub anchor: AnchorId,
    /// Later source revision.
    pub revision: u64,
    /// Representation of that revision.
    pub representation: RepresentationId,
    /// Matcher identity.
    pub matcher: Name,
}

/// The raw file behind a source entry. Never changes and is never deleted, so an erased
/// origin stays reserved.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// Entry whose kind implements `Source`.
    pub entry: EntryId,
    /// One source per origin.
    pub origin: Origin,
}

/// One captured version of a source. Never changes, even after erasure.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    /// Source entry.
    pub source: EntryId,
    /// Counts from one, without gaps.
    pub number: u64,
    /// Raw bytes.
    pub blob: BlobKey,
    /// Media type stated at capture.
    pub media_type: String,
    /// Size of the raw bytes.
    pub size: u64,
    /// When the bytes were captured.
    pub captured: SystemTime,
    /// Who called capture.
    pub captured_by: PrincipalId,
}

/// What an extractor made, and from which bytes. One key has one content for good.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RepresentationKey {
    /// Digest of the raw bytes. Every revision that holds them shares the representation.
    #[serde(with = "tuskdb_common::base64")]
    pub input: [u8; 32],
    /// Name the extractor gives itself.
    pub producer: Name,
    /// Version the extractor gives itself.
    pub version: Name,
    /// Hash of whatever else shaped the output. Compared only for equality.
    pub config: Name,
}

/// Text that an extractor inserted for some raw bytes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Representation {
    /// Identity used by anchors.
    pub id: RepresentationId,
    /// Uniqueness key.
    pub key: RepresentationKey,
    /// Extracted text.
    pub text: BlobKey,
    /// Map from text positions to pages.
    pub layout: Option<BlobKey>,
    /// Properties the extractor found.
    pub extracted: BTreeMap<String, Value>,
}

/// Logical row identity. Tenant comes from the enclosing operation.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RowKey {
    /// Entry versions.
    Entry(EntryId),
    /// Exact alias spelling.
    Alias(Name),
    /// Single redirect per source.
    Redirect(EntryId),
    /// Relation identity.
    Relation(RelationId),
    /// Derivation edge.
    Citation(EntryId, BlockId, AnchorId),
    /// Recorded comparison.
    Comparison(ComparisonKey),
    /// Source by origin.
    Source(Origin),
    /// Source entry and revision number.
    Revision(EntryId, u64),
    /// Representation by its four-part key.
    Representation(RepresentationKey),
    /// Quoted passage.
    Anchor(AnchorId),
}

impl RowKey {
    /// Whether the row is written once and then neither replaced nor deleted.
    #[cfg(any(feature = "sqlite", feature = "duckdb", feature = "postgres"))]
    pub(crate) fn append_only(&self) -> bool {
        matches!(
            self,
            Self::Source(_)
                | Self::Revision(..)
                | Self::Representation(_)
                | Self::Anchor(_)
                | Self::Comparison(_)
        )
    }
}

/// A typed link between two entries.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Relation {
    /// Stable across changes to the other fields.
    pub id: RelationId,
    /// Registered type.
    pub kind: RelationType,
    /// Source end. For a symmetric type, the smaller of the two IDs.
    pub from: EntryId,
    /// Target end.
    pub to: EntryId,
    /// Application properties.
    pub properties: BTreeMap<String, Value>,
}

/// Whether a cited block still has the text it had when it was cited. This compares
/// hashes only. Whether the source supports the new text is the application's decision.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CitationState {
    /// The block has the cited text.
    Current,
    /// The block has different text.
    Stale,
    /// The block is no longer in the map.
    Dropped,
}

impl CitationState {
    /// Return the public spelling used by the `citation_state` field.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Stale => "stale",
            Self::Dropped => "dropped",
        }
    }
}

/// A derivation edge from a block of an entry to an anchor in a source.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Citation {
    /// Citing entry.
    pub entry: EntryId,
    /// Citing block.
    pub block: BlockId,
    /// Cited passage.
    pub anchor: AnchorId,
    /// Source entry that holds the passage.
    pub source: EntryId,
    /// Hash of the block's normalized text when it was cited or confirmed.
    #[serde(with = "tuskdb_common::base64")]
    pub text_hash: [u8; 32],
    /// Result of comparing that hash with the entry's current map.
    pub state: CitationState,
}

/// Whether a tenant is served.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum TenantState {
    /// Every call is answered.
    Active,
    /// Every call is refused until the operator resumes the tenant.
    Suspended,
    /// Every call is refused for good.
    Deleting,
}

impl TenantState {
    /// Return the public spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Suspended => "suspended",
            Self::Deleting => "deleting",
        }
    }
}

/// One tenant in the operator's list.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Tenant {
    /// Unique among the tenants that are not being deleted.
    pub name: Name,
    /// Whether it is served.
    pub state: TenantState,
}

/// A complete value supplied by the commit handlers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// Body and block map change together.
    Entry(Entry),
    /// Alias spelling and owner.
    Alias(Name, EntryId),
    /// Redirect source and destination.
    Redirect(EntryId, EntryId),
    /// Typed link. At most one live relation of a type joins the same ends.
    Relation(Relation),
    /// Derivation edge and its state.
    Citation(Citation),
    /// Match result for a later revision.
    Comparison(Comparison),
    /// Raw file behind a source entry.
    Source(Source),
    /// Captured version of a source.
    Revision(Revision),
    /// Inserted output of an extractor.
    Representation(Representation),
    /// Quoted passage.
    Anchor(Anchor),
}

macro_rules! typed_rows {
    ($($method:ident: $row:ident),+) => {
        impl Row {
            $(#[doc = concat!("Return the row if it is a ", stringify!($row), ".")]
            pub fn $method(&self) -> Option<&$row> {
                match self {
                    Self::$row(row) => Some(row),
                    _ => None,
                }
            })+
        }
    };
}

typed_rows!(
    as_entry: Entry,
    as_relation: Relation,
    as_citation: Citation,
    as_source: Source,
    as_revision: Revision,
    as_representation: Representation,
    as_anchor: Anchor
);

impl Row {
    /// Return the stable identity used to open or close this version.
    pub fn key(&self) -> RowKey {
        match self {
            Self::Entry(e) => RowKey::Entry(e.id),
            Self::Alias(name, _) => RowKey::Alias(name.clone()),
            Self::Redirect(id, _) => RowKey::Redirect(*id),
            Self::Relation(relation) => RowKey::Relation(relation.id),
            Self::Citation(c) => RowKey::Citation(c.entry, c.block.clone(), c.anchor),
            Self::Comparison(comparison) => RowKey::Comparison(comparison.key.clone()),
            Self::Anchor(anchor) => RowKey::Anchor(anchor.id),
            Self::Source(source) => RowKey::Source(source.origin.clone()),
            Self::Revision(revision) => RowKey::Revision(revision.source, revision.number),
            Self::Representation(made) => RowKey::Representation(made.key.clone()),
        }
    }

    /// Blobs that must exist for as long as this row is readable.
    #[cfg(any(feature = "sqlite", feature = "duckdb", feature = "postgres"))]
    pub(crate) fn blobs(&self) -> impl Iterator<Item = BlobKey> {
        let (first, second) = match self {
            Self::Entry(entry) => (entry.body, None),
            Self::Revision(revision) => (Some(revision.blob), None),
            Self::Representation(made) => (Some(made.text), made.layout),
            _ => (None, None),
        };
        first.into_iter().chain(second)
    }
}

/// One final change per key. Deletion closes the previous interval.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum RowChange {
    /// Open a replacement version, closing its predecessor if present.
    Put(Arc<Row>),
    /// Close a live row.
    Delete(RowKey),
    /// Replace the definitions at the next catalog version.
    Catalog(Arc<Catalog>),
    /// Replace a principal's account. Writers read it under the head lock.
    Account(PrincipalId, Arc<Account>),
    /// Add a credential of a principal, or replace its state.
    Credential(PrincipalId, CredentialId, Arc<IssuedCredential>),
    /// Replace a tenant in the operator's list. Only the operator's tenant has one.
    Tenant(TenantId, Tenant),
    /// Scrub the specified entry version even in historical reads.
    Redact(EntryId, Seq),
    /// Exclude a source and its comparison inputs across snapshots.
    Erase(EntryId),
}

/// A version selected by a snapshot or a transaction.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct VersionedRow {
    /// Opening commit.
    pub at: CommitRef,
    /// Immutable row.
    pub row: Arc<Row>,
    /// Whether this version has been scrubbed.
    pub redacted: bool,
}

/// Identifier supplied to the resolver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryRef {
    /// Stable identity.
    Id(EntryId),
    /// Slug or alias at the selected snapshot.
    Name(Name),
}

/// Where a name or an ID leads at the selected snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// The live entry.
    pub entry: EntryId,
    /// Merged entries on the way to it, in order.
    pub redirects: Vec<EntryId>,
}

/// Representations of one source revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Texts {
    /// Source entry.
    pub source: EntryId,
    /// Revision number.
    pub revision: u64,
    /// List only this one, if the revision has it.
    pub only: Option<RepresentationId>,
}

/// Rows that belong together. Each is found through an index.
#[derive(Clone, Debug)]
pub enum Listing {
    /// Live relations with this entry at either end.
    Relations(EntryId),
    /// Live citations of an entry, or of one of its blocks.
    Citations(EntryId, Option<BlockId>),
    /// Live citations of an anchor. The cost grows with all citations of its source.
    Citing(AnchorId),
    /// Revisions of a source, newest first.
    Revisions(EntryId),
    /// The raw files behind these source entries.
    Sources(Vec<EntryId>),
    /// Rows by key.
    Rows(Vec<RowKey>),
}

/// A field that some selected entry has a value for.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FieldName {
    /// Where its values come from, spelled as in the interface.
    pub namespace: String,
    /// Absent only for the entry kind.
    pub name: Option<String>,
}

/// One value of a field and how many selected entries have it.
#[derive(Clone, Debug, PartialEq)]
pub struct CountedValue {
    /// A boolean, a number or a string. For a relation, the slug at its other end.
    pub value: Value,
    /// Distinct entries with this value.
    pub count: u64,
    /// Whether some selected entry does not have it.
    pub narrows: bool,
}

/// A commit as one reader may see it.
#[derive(Clone, Debug, PartialEq)]
pub struct Described {
    /// Who made the commit, and when. The feed shows every commit to everyone.
    pub record: CommitRecord,
    /// Whether the reader may read everything the commit changed. If not, its message
    /// could tell of something hidden.
    pub open: bool,
}

/// Exclusive continuation bound and requested maximum for a provider page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRequest<K> {
    /// Last returned key, absent on the first page.
    pub after: Option<K>,
    /// Positive page limit.
    pub limit: usize,
}

/// A stable page. The application binds continuation keys to the request and snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page<T, K> {
    /// Ordered results.
    pub items: Vec<T>,
    /// Exclusive continuation, present only when more rows exist.
    pub next: Option<K>,
}

/// Narrow a search for missing comparisons to the event that made them possible.
#[derive(Clone, Debug)]
pub enum AnchorScope {
    /// Recovery scan.
    All,
    /// New anchor.
    Anchor(AnchorId),
    /// New representation.
    Representation(RepresentationId),
    /// A particular later revision of one source.
    Revision(EntryId, u64),
}

#[cfg(any(feature = "sqlite", feature = "duckdb", feature = "postgres"))]
/// Name occupied by this version, if any.
pub(crate) fn binding(row: &Row) -> Option<(&Name, EntryId)> {
    match row {
        Row::Entry(e) => Some((&e.slug, e.id)),
        Row::Alias(name, id) => Some((name, *id)),
        _ => None,
    }
}

#[cfg(any(feature = "sqlite", feature = "duckdb", feature = "postgres"))]
/// Include conflicts from both the previous and replacement versions.
pub(crate) fn conflicts(
    row: &Row,
    keys: &mut std::collections::HashSet<tuskdb_common::model::ConflictKey>,
) {
    use tuskdb_common::model::ConflictKey;
    match row {
        Row::Entry(e) => {
            keys.insert(ConflictKey::Entry(e.id));
        }
        Row::Redirect(id, _) => {
            keys.insert(ConflictKey::Entry(*id));
        }
        Row::Relation(r) => {
            keys.insert(ConflictKey::Relation(r.id));
            keys.insert(ConflictKey::RelationEnds(r.kind.clone(), r.from, r.to));
        }
        Row::Citation(c) => {
            keys.insert(ConflictKey::Block(c.entry, c.block.clone()));
        }
        // A name conflicts only when its owner changes, which one row cannot tell.
        Row::Alias(..)
        | Row::Comparison(_)
        | Row::Source(_)
        | Row::Revision(_)
        | Row::Representation(_)
        | Row::Anchor(_) => {}
    }
}

/// Entries whose history a row belongs to, each with the entry at the other end of an edge.
#[cfg(any(feature = "sqlite", feature = "duckdb", feature = "postgres"))]
pub(crate) fn touches(
    row: &Row,
    entries: &mut std::collections::HashSet<(EntryId, Option<EntryId>)>,
) {
    match row {
        Row::Entry(e) => {
            entries.insert((e.id, None));
        }
        Row::Alias(_, id) | Row::Redirect(id, _) => {
            entries.insert((*id, None));
        }
        Row::Relation(r) => {
            entries.insert((r.from, Some(r.to)));
            entries.insert((r.to, Some(r.from)));
        }
        Row::Citation(c) => {
            entries.insert((c.entry, Some(c.source)));
        }
        Row::Source(source) => {
            entries.insert((source.entry, None));
        }
        Row::Revision(revision) => {
            entries.insert((revision.source, None));
        }
        // What others made from a source or quoted from it does not change the source.
        Row::Comparison(_) | Row::Representation(_) | Row::Anchor(_) => {}
    }
}

#[cfg(any(feature = "sqlite", feature = "duckdb", feature = "postgres"))]
pub(crate) use lifecycle::{BlobRecord, BlobState, check_live};

#[cfg(any(feature = "sqlite", feature = "duckdb", feature = "postgres"))]
mod lifecycle {
    use std::time::SystemTime;

    use serde::{Deserialize, Serialize};

    use super::SessionRow;
    use crate::traits::StoreError;

    /// Reject a lease at or past its expiration instant.
    pub(crate) fn check_live(row: &SessionRow, now: SystemTime) -> Result<(), StoreError> {
        if row.expires <= now {
            Err(StoreError::SessionExpired)
        } else {
            Ok(())
        }
    }

    /// Tenant-local blob metadata. Blob bytes remain in the object store.
    #[derive(Clone, Copy, Serialize, Deserialize)]
    pub(crate) struct BlobRecord {
        pub(crate) state: BlobState,
    }

    #[derive(Clone, Copy, Serialize, Deserialize)]
    pub(crate) enum BlobState {
        /// Uploaded and held until the given time.
        Pending(SystemTime),
        Referenced(usize),
        /// Released by an erasure or redaction.
        Retired,
        /// Claimed for deletion until the given time.
        Deleting(SystemTime),
    }

    impl BlobRecord {
        /// Hold an upload, or extend its hold. Uploading retired bytes again brings them
        /// back, unless their deletion has started.
        pub(crate) fn hold(current: Option<Self>, until: SystemTime) -> Result<Self, StoreError> {
            let Some(mut record) = current else {
                return Ok(Self {
                    state: BlobState::Pending(until),
                });
            };
            record.state = match record.state {
                BlobState::Pending(held) => BlobState::Pending(held.max(until)),
                BlobState::Retired => BlobState::Pending(until),
                BlobState::Referenced(_) => record.state,
                BlobState::Deleting(_) => return Err(StoreError::MissingBlob),
            };
            Ok(record)
        }

        /// Apply a commit's net reference delta.
        pub(crate) fn adjust(&mut self, delta: isize) -> Result<(), StoreError> {
            let count = match self.state {
                BlobState::Pending(_) => 0,
                BlobState::Referenced(n) => n,
                _ => return Err(StoreError::MissingBlob),
            };
            let next = count
                .checked_add_signed(delta)
                .ok_or(StoreError::Constraint)?;
            self.state = if next == 0 {
                BlobState::Retired
            } else {
                BlobState::Referenced(next)
            };
            Ok(())
        }
    }

    impl BlobState {
        /// A deletion has one owner until its claim lapses; then it can be claimed again.
        pub(crate) fn eligible(self, now: SystemTime) -> bool {
            match self {
                Self::Pending(until) | Self::Deleting(until) => until <= now,
                Self::Retired => true,
                Self::Referenced(_) => false,
            }
        }
    }
}
