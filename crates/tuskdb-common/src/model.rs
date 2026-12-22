//! Values passed across provider boundaries. Callers supply IDs and clock readings.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use uuid::Uuid;

macro_rules! id {
    ($($name:ident),+ $(,)?) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub Uuid);
    )+};
}

id!(
    TenantId,
    EntryId,
    SessionId,
    CommitId,
    PrincipalId,
    RelationId,
    AnchorId,
    RepresentationId
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Seq(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CommitRef {
    pub seq: Seq,
    pub id: CommitId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlobKey {
    pub tenant: TenantId,
    pub sha256: [u8; 32],
}

/// Exact UTF-8 spelling. Catalog names, aliases and block IDs never undergo
/// the text normalization used for quote matching.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidName;

impl Name {
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidName> {
        let value = value.into();
        if value.is_empty() || value.contains('\0') {
            return Err(InvalidName);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId(pub Name);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RelationType(pub Name);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockRange {
    pub id: BlockId,
    pub start: u64,
    pub end: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MappedBlock {
    pub range: BlockRange,
    pub text_hash: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deadline(pub Instant);

impl Deadline {
    pub fn remaining(self, now: Instant) -> Duration {
        self.0.saturating_duration_since(now)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrincipalKind {
    Account,
    System,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scopes {
    pub operations: BTreeSet<Name>,
    pub kinds: BTreeSet<Name>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    pub id: PrincipalId,
    pub kind: PrincipalKind,
    pub scopes: Scopes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictKey {
    Entry(EntryId),
    Relation(RelationId),
    RelationEnds(RelationType, EntryId, EntryId),
    Name(Name),
    Block(EntryId, BlockId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub tenant: TenantId,
    pub base: Seq,
    pub own: Vec<Seq>,
}

impl Snapshot {
    /// Apply to a version interval of a row in this snapshot's tenant.
    pub fn sees_version(&self, opened: Seq, closed: Option<Seq>) -> bool {
        let visible = |seq| seq <= self.base || self.own.contains(&seq);
        visible(opened) && !closed.is_some_and(visible)
    }
}
