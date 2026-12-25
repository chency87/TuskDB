//! Entries by name.

use tuskdb_blob::traits::BlobStore;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::Deadline;
use tuskdb_contracts::v1::{ErrorKind, Member, ResolveRequest, ResolveResponse};
use tuskdb_store::model::{Entry, EntryRef, Row, VersionedRow};

use super::service::Service;
use crate::Metadata;
use crate::failure::Failure;
use crate::guard::Permit;
use crate::snapshot::Pinned;
use crate::wire::{commit, entry};

/// An entry as listings show it.
pub(super) fn member(row: &VersionedRow) -> Result<(Member, &Entry), Failure> {
    let Row::Entry(entry) = &*row.row else {
        return Err(ErrorKind::Internal.into());
    };
    let member = Member {
        entry_id: entry.id.0.to_string(),
        slug: entry.slug.to_string(),
        version: Some(commit(row.at)),
    };
    Ok((member, entry))
}

impl<M: Metadata, B: BlobStore, C: Clock> Service<M, B, C> {
    pub(super) async fn name(
        &self,
        permit: Permit<ResolveRequest>,
        d: Deadline,
    ) -> Result<ResolveResponse, Failure> {
        let (caller, request) = permit.into_parts();
        let wanted = entry(request.entry)?;
        let options = request.options.unwrap_or_default();
        let pinned = Pinned::choose(&*self.store, &caller, options, d).await?;
        let read = pinned.read(&caller);
        let found = self.find(read, &wanted, d).await?;
        let matched_as = match &wanted {
            EntryRef::Id(_) => None,
            EntryRef::Name(name) => {
                let row = self.store.entry(read, found.entry, d).await?;
                let row = row.ok_or(ErrorKind::NotFound)?;
                let slug = member(&row)?.1.slug == *name;
                Some(if slug { "slug" } else { "alias" }.to_owned())
            }
        };
        let redirects = found.redirects.iter().map(|id| id.0.to_string());
        Ok(ResolveResponse {
            entry_id: found.entry.0.to_string(),
            redirects: redirects.collect(),
            matched_as,
            at: pinned.at,
        })
    }
}
