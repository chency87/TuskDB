//! Values passed across provider boundaries. Callers supply IDs and clock readings.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

macro_rules! id {
    ($($name:ident),+ $(,)?) => {$(
        #[doc = concat!("Opaque ", stringify!($name), " assigned by TuskDB.")]
        #[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub Uuid);
    )+};
}

id!(
    TenantId,
    EntryId,
    SessionId,
    CommitId,
    PrincipalId,
    CredentialId,
    RelationId,
    AnchorId,
    RepresentationId,
    GrantId,
    UploadId,
);

impl TenantId {
    /// The tenant of the operator's accounts. It holds the list of all tenants and no
    /// entries.
    pub const OPERATOR: Self = Self(Uuid::nil());
}

/// Sequence in one tenant’s gap-free commit history.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Seq(pub u64);

/// An immutable ID distinguishes commits with the same sequence after a restore.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CommitRef {
    pub seq: Seq,
    pub id: CommitId,
}

/// Tenant-scoped address of immutable bytes.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlobKey {
    pub tenant: TenantId,
    #[serde(with = "crate::base64")]
    pub sha256: [u8; 32],
}

/// Exact UTF-8 spelling. Catalog names, aliases and block IDs never undergo
/// the text normalization used for quote matching.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(try_from = "String")]
pub struct Name(String);

/// Where a source came from: a path, a URL or a connector's reference, in exact spelling.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(try_from = "String")]
pub struct Origin(String);

/// The text is empty, too long or contains NUL.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("must have 1 to {0} bytes and no NUL")]
pub struct InvalidName(usize);

fn within(value: String, limit: usize) -> Result<String, InvalidName> {
    if value.is_empty() || value.len() > limit || value.contains('\0') {
        return Err(InvalidName(limit));
    }
    Ok(value)
}

impl TryFrom<String> for Origin {
    type Error = InvalidName;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl Origin {
    /// Longest origin in bytes. Every database can index a key of this size.
    pub const MAX: usize = 2_048;

    /// Preserve the exact input spelling. Reject text that is empty, longer than
    /// [Origin::MAX] or contains NUL.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidName> {
        within(value.into(), Self::MAX).map(Self)
    }

    /// Borrow the original spelling.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Name {
    type Error = InvalidName;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Name {
    /// Longest name in bytes, as for a file name.
    pub const MAX: usize = 255;

    /// Preserve the exact input spelling. Reject text that is empty, longer than
    /// [Name::MAX] or contains NUL.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidName> {
        within(value.into(), Self::MAX).map(Self)
    }

    /// Borrow the original spelling for lookup or serialization.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Writer-assigned ID scoped to one entry.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId(pub Name);

/// Forward name of a registered relation type.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RelationType(pub Name);

/// Half-open offsets in the original body, measured in UTF-8 bytes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct BlockRange {
    pub id: BlockId,
    pub start: u64,
    pub end: u64,
}

/// A validated range with the SHA-256 of its normalized slice.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MappedBlock {
    pub range: BlockRange,
    #[serde(with = "crate::base64")]
    pub text_hash: [u8; 32],
}

/// Absolute time limit on the monotonic clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deadline(pub Instant);

impl Deadline {
    /// Return the time left at the supplied clock reading, or zero after expiry.
    pub fn remaining(self, now: Instant) -> Duration {
        self.0.saturating_duration_since(now)
    }
}

/// What a grant or a credential allows. Each is granted separately.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// Read entries.
    Read,
    /// Commit changes to entries, relations, aliases and citations, and capture sources.
    Write,
    /// Insert representations of a source.
    Represent,
    /// Insert embeddings.
    Embed,
    /// Change the tenant catalog and run administrative operations.
    Admin,
}

/// Distinguishes clients from internal processes recorded in history.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrincipalKind {
    Account,
    System,
}

/// Kinds on which a credential may use one permission.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Kinds {
    /// Every kind the principal's grants cover, including kinds registered later.
    Every,
    /// Only these kinds.
    Only(BTreeSet<Name>),
}

/// Limits of one credential, which only narrow its principal's grants. A permission that
/// is not listed cannot be used.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Scopes(pub BTreeMap<Permission, Kinds>);

/// Identity and effective credential scope for a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    pub id: PrincipalId,
    pub kind: PrincipalKind,
    pub scopes: Scopes,
}

/// Verified transport identity used for session ownership and commit attribution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    pub tenant: TenantId,
    pub credential: CredentialId,
    pub principal: Principal,
}

/// Logical write target compared against commits since the selected base.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConflictKey {
    Entry(EntryId),
    Relation(RelationId),
    RelationEnds(RelationType, EntryId, EntryId),
    Name(Name),
    Block(EntryId, BlockId),
}

impl ConflictKey {
    /// Return the key for an addition after resolving the catalog and both entry IDs.
    /// Only symmetric types share a key when the caller reverses the endpoints.
    pub fn relation_ends(kind: RelationType, from: EntryId, to: EntryId, symmetric: bool) -> Self {
        if symmetric && from > to {
            Self::RelationEnds(kind, to, from)
        } else {
            Self::RelationEnds(kind, from, to)
        }
    }
}

/// Visibility predicate for a resolved tenant snapshot, including session writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub tenant: TenantId,
    pub base: Seq,
    pub own: Vec<Seq>,
}
