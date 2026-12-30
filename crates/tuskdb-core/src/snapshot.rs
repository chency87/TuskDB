//! The opaque snapshot a caller carries between calls: a base, and which of its own later
//! commits the caller has seen. The server keeps nothing for it.
//!
//! The token is not secret and grants nothing. Every use checks that its commits are still
//! in history and that own commits are the caller's.

use serde::{Deserialize, Serialize};
use tuskdb_common::model::{Caller, CommitId, CommitRef, Deadline, Seq, Snapshot, TenantId};
use tuskdb_contracts::v1::{self, ErrorKind, ReadOptions};
use tuskdb_store::traits::Read;

use crate::Metadata;
use crate::failure::Failure;
use crate::wire::{At, commit, invalid, seal, selector, unseal};

/// A decoded snapshot token.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// Every commit up to here is in the snapshot.
    pub base: Seq,
    /// The caller's own commits after the base that it has seen, in ascending order. Others
    /// committed in between.
    pub own: Vec<Seq>,
    /// ID of the newest commit above. History is only ever cut at its end, by a restore,
    /// so finding this commit proves that all the others are there too. Absent before the
    /// first commit.
    pub tip: Option<CommitId>,
}

impl Token {
    /// Write the token as text.
    pub fn encode(&self) -> String {
        seal(self)
    }

    /// Read a token.
    ///
    /// # Errors
    ///
    /// Returns InvalidCursor for text that is not a token.
    pub fn decode(text: &str) -> Result<Self, ErrorKind> {
        let token: Self = unseal(text).ok_or(ErrorKind::InvalidCursor)?;
        let first = token.own.first().is_none_or(|first| *first > token.base);
        if first && token.own.is_sorted_by(|a, b| a < b) {
            Ok(token)
        } else {
            Err(ErrorKind::InvalidCursor)
        }
    }

    /// The state at a commit, or before the first one.
    pub(crate) fn at(at: Option<CommitRef>) -> Self {
        Self {
            base: at.map_or(Seq(0), |at| at.seq),
            own: Vec::new(),
            tip: at.map(|at| at.id),
        }
    }

    /// Add a commit that the caller just made. One that directly follows the base becomes the
    /// base, so the list grows only while others commit too.
    pub(crate) fn add(&mut self, at: CommitRef) {
        if self.own.is_empty() && self.base.0.checked_add(1) == Some(at.seq.0) {
            self.base = at.seq;
        } else {
            self.own.push(at.seq);
        }
        self.tip = Some(at.id);
    }

    /// Check that these commits are in history, and that the caller made its own.
    pub(crate) async fn verify(
        &self,
        store: &impl Metadata,
        caller: &Caller,
        d: Deadline,
    ) -> Result<(), Failure> {
        let newest = self.newest();
        let tip = store.commit_id(caller.tenant, newest, d).await?;
        if tip != self.tip || tip.is_none() != (newest == Seq(0)) {
            return Err(ErrorKind::InvalidCursor.into());
        }
        if self.own.is_empty() || store.wrote(caller, &self.own, d).await? {
            Ok(())
        } else {
            Err(ErrorKind::PermissionDenied.into())
        }
    }

    /// Sequence of the newest commit in the snapshot.
    pub fn newest(&self) -> Seq {
        self.own.last().copied().unwrap_or(self.base)
    }
}

/// The state that a read answers from.
#[derive(Clone, Debug)]
pub(crate) struct Pinned {
    /// For the caller to come back to.
    pub token: Token,
    /// Base commit, absent before the first one.
    pub at: Option<v1::CommitRef>,
    /// For the store.
    pub snapshot: Snapshot,
}

impl Pinned {
    /// Choose the state: a snapshot the caller got before, else a commit, else the latest one.
    pub(crate) async fn choose(
        store: &impl Metadata,
        caller: &Caller,
        options: ReadOptions,
        d: Deadline,
    ) -> Result<Self, Failure> {
        let tenant = caller.tenant;
        if options.min_commit.is_some() {
            let min = selector(options.min_commit)?;
            if let Err(failure) = position(store, tenant, min, d).await {
                if failure.kind() != ErrorKind::NotFound {
                    return Err(failure);
                }
                let applied = store.applied_head(tenant, d).await?;
                return Err(Failure::not_yet_applied(applied));
            }
        }
        let token = match (options.snapshot, options.at) {
            (Some(text), None) => {
                let token = Token::decode(&text)?;
                token.verify(store, caller, d).await?;
                token
            }
            (Some(_), Some(_)) => return Err(invalid("a snapshot replaces at")),
            (None, Some(at)) => Token::at(position(store, tenant, selector(Some(at))?, d).await?),
            (None, None) => Token::at(store.applied_head(tenant, d).await?),
        };
        Self::known(store, tenant, token, d).await
    }

    /// Use a token that was checked.
    pub(crate) async fn known(
        store: &impl Metadata,
        tenant: TenantId,
        token: Token,
        d: Deadline,
    ) -> Result<Self, Failure> {
        let base = if token.own.is_empty() {
            token.tip
        } else {
            store.commit_id(tenant, token.base, d).await?
        };
        let at = base.map(|id| CommitRef {
            seq: token.base,
            id,
        });
        Ok(Self {
            at: at.map(commit),
            snapshot: Snapshot {
                tenant,
                base: token.base,
                own: token.own.clone(),
            },
            token,
        })
    }

    /// Read this state as a caller.
    pub(crate) fn read<'a>(&'a self, caller: &'a Caller) -> Read<'a> {
        Read {
            snapshot: &self.snapshot,
            caller,
        }
    }
}

/// Find a commit in a tenant's history. Zero is the position before the first one.
pub(crate) async fn position(
    store: &impl Metadata,
    tenant: TenantId,
    at: At,
    d: Deadline,
) -> Result<Option<CommitRef>, Failure> {
    let found = match at {
        At::Seq(Seq(0)) => return Ok(None),
        At::Seq(seq) => {
            let id = store.commit_id(tenant, seq, d).await?;
            id.map(|id| CommitRef { seq, id })
        }
        At::Id(id) => store.find_commit(tenant, id, d).await?,
    };
    let missing = || Failure::from(ErrorKind::NotFound).hint("no such commit");
    found.map(Some).ok_or_else(missing)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    #[test]
    fn a_token_grows_only_while_others_commit() {
        let at = |seq| CommitRef {
            seq: Seq(seq),
            id: CommitId(Uuid::from_u128(seq.into())),
        };
        let mut token = Token::at(Some(at(42)));
        for (own, base, later) in [
            (43, 43, vec![]),
            (44, 44, vec![]),
            // Someone else made commit 45.
            (46, 44, vec![Seq(46)]),
            (47, 44, vec![Seq(46), Seq(47)]),
        ] {
            token.add(at(own));
            assert_eq!((token.base, &token.own), (Seq(base), &later));
            assert_eq!(token.tip, Some(at(own).id));
            assert_eq!(token.newest(), Seq(own));
        }
        assert_eq!(Token::decode(&token.encode()), Ok(token));
    }

    #[test]
    fn a_token_survives_the_trip_and_nonsense_does_not() {
        let mut token = Token {
            base: Seq(43),
            own: vec![Seq(45), Seq(46)],
            tip: Some(CommitId(Uuid::from_u128(46))),
        };
        assert_eq!(Token::decode(&token.encode()), Ok(token.clone()));
        assert_eq!(token.newest(), Seq(46));
        for own in [
            vec![Seq(43)],
            vec![Seq(46), Seq(45)],
            vec![Seq(45), Seq(45)],
        ] {
            token.own = own;
            assert_eq!(
                Token::decode(&token.encode()),
                Err(ErrorKind::InvalidCursor)
            );
        }
        for text in ["", "snap_53", "e30"] {
            assert_eq!(Token::decode(text), Err(ErrorKind::InvalidCursor));
        }
    }
}
