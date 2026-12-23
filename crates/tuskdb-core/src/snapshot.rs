//! The opaque snapshot a caller carries between calls: a base and, for a session, exactly
//! which of its own commits the caller has seen.
//!
//! The token is not secret and grants nothing. Every use checks that its commits are still
//! in history and that own commits are the caller's.

use std::collections::HashSet;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use tuskdb_common::model::{
    Caller, CommitId, CommitRef, Deadline, Seq, SessionId, Snapshot, TenantId,
};
use tuskdb_contracts::v1::{self, ErrorKind, ReadOptions};
use tuskdb_store::model::SessionRow;
use tuskdb_store::traits::Read;

use crate::Metadata;
use crate::failure::Failure;
use crate::wire::{At, commit, invalid, selector, session};

/// A decoded snapshot token.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// Session that reads this snapshot, if any.
    pub session: Option<SessionId>,
    /// Base when the token was made.
    pub base: Seq,
    /// Own commits after the base, in ascending order.
    pub own: Vec<Seq>,
    /// ID of the newest commit above. History is only ever cut at its end, by a restore,
    /// so finding this commit proves that all the others are there too. Absent before the
    /// first commit.
    pub tip: Option<CommitId>,
}

impl Token {
    /// Write the token as text.
    pub fn encode(&self) -> String {
        let json = serde_json::to_vec(self).expect("a token has only plain fields");
        URL_SAFE_NO_PAD.encode(json)
    }

    /// Read a token.
    ///
    /// # Errors
    ///
    /// Returns InvalidCursor for text that is not a token.
    pub fn decode(text: &str) -> Result<Self, ErrorKind> {
        let json = URL_SAFE_NO_PAD
            .decode(text)
            .map_err(|_| ErrorKind::InvalidCursor)?;
        let token: Self = serde_json::from_slice(&json).map_err(|_| ErrorKind::InvalidCursor)?;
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
            session: None,
            base: at.map_or(Seq(0), |at| at.seq),
            own: Vec::new(),
            tip: at.map(|at| at.id),
        }
    }

    /// Check that the caller may still read this snapshot. Returns its session.
    pub(crate) async fn verify(
        &self,
        store: &impl Metadata,
        caller: &Caller,
        d: Deadline,
    ) -> Result<Option<SessionRow>, Failure> {
        let forged = || Failure::from(ErrorKind::InvalidCursor);
        let newest = self.newest();
        let tip = store.commit_id(caller.tenant, newest, d).await?;
        if tip != self.tip || tip.is_none() != (newest == Seq(0)) {
            return Err(forged());
        }
        let Some(session) = self.session else {
            return if self.own.is_empty() {
                Ok(None)
            } else {
                Err(forged())
            };
        };
        let row = store.session(caller, session, d).await?;
        let own = store.own_commits(caller.tenant, session, self.base, d);
        let own: HashSet<_> = own.await?.into_iter().collect();
        if self.own.iter().all(|seq| own.contains(seq)) {
            Ok(Some(row))
        } else {
            Err(forged())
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
    /// Choose the state: a snapshot the caller got before, else a commit, else a session
    /// with its own commits so far, else the latest commit.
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
        let token = match (options.snapshot, options.at, options.session) {
            (Some(text), None, None) => {
                let token = Token::decode(&text)?;
                token.verify(store, caller, d).await?;
                token
            }
            (Some(_), ..) => return Err(invalid("a snapshot replaces at and session")),
            (None, Some(at), _) => {
                Token::at(position(store, tenant, selector(Some(at))?, d).await?)
            }
            (None, None, Some(id)) => {
                let row = store.session(caller, session(&id)?, d).await?;
                let own = store.own_commits(tenant, row.id, row.base, d).await?;
                let newest = own.last().copied().unwrap_or(row.base);
                Token {
                    session: Some(row.id),
                    base: row.base,
                    own,
                    tip: store.commit_id(tenant, newest, d).await?,
                }
            }
            (None, None, None) => Token::at(store.applied_head(tenant, d).await?),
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
    fn a_token_survives_the_trip_and_nonsense_does_not() {
        let mut token = Token {
            session: Some(SessionId(Uuid::from_u128(17))),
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
