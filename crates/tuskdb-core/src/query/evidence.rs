//! From words to a passage, and from a claim back to its source.

use std::collections::{BTreeSet, HashMap};

use tuskdb_blob::traits::BlobStore;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{AnchorId, BlockId, Deadline, RepresentationId};
use tuskdb_contracts::v1::{
    self, ErrorKind, LookupQuoteRequest, LookupQuoteResponse, ProvenanceRequest,
    ProvenanceResponse, provenance_request::Subject,
};
use tuskdb_store::model::{Anchor, Citation, Listing, PageRequest, RowKey, VersionedRow};
use tuskdb_store::traits::Read;

use super::paging::Paging;
use super::service::Service;
use crate::Metadata;
use crate::failure::Failure;
use crate::guard::Permit;
use crate::quotes::{Library, SourceRevision, Wanted, proposal};
use crate::snapshot::Pinned;
use crate::wire::{commit, entry, invalid, name, quote, revision, uuid};

impl<M: Metadata, B: BlobStore, C: Clock> Service<M, B, C> {
    pub(super) async fn quote(
        &self,
        permit: Permit<LookupQuoteRequest>,
        d: Deadline,
    ) -> Result<LookupQuoteResponse, Failure> {
        let (caller, request) = permit.into_parts();
        let revision = revision(&request.source, &request.revision)?;
        let within = request.representation_id.as_deref().map(uuid);
        let within = within.transpose()?.map(RepresentationId);
        let wanted = [Wanted::Quote(quote(request.quote)?, within)];
        let options = request.options.unwrap_or_default();
        let pinned = Pinned::choose(&*self.store, &caller, options, d).await?;
        let library = Library::new(&*self.store, &*self.blobs, &self.clock, self.limits.bytes);
        let found = library.search(pinned.read(&caller), revision, &wanted, d);
        let found = found.await?.ok_or(ErrorKind::NotFound)?;
        let passage = wanted[0].settle(found.into_iter().flatten().collect())?;
        Ok(LookupQuoteResponse {
            at: pinned.at,
            proposal: Some(passage.into_proposal()),
        })
    }

    pub(super) async fn trace(
        &self,
        permit: Permit<ProvenanceRequest>,
        d: Deadline,
    ) -> Result<ProvenanceResponse, Failure> {
        let (caller, mut request) = permit.into_parts();
        let paging: Paging<RowKey> = Paging::start(&*self.store, &caller, &mut request, d).await?;
        let read = paging.pinned.read(&caller);
        let subject = request.subject;
        let listing = match subject.ok_or_else(|| invalid("a block or an anchor is required"))? {
            Subject::Block(block) => {
                let id = BlockId(name(&block.block)?);
                let found = self.find(read, &entry(block.entry)?, d).await?;
                Listing::Citations(found.entry, Some(id))
            }
            Subject::Anchor(id) => {
                let id = AnchorId(uuid(&id)?);
                let rows = self.rows(read, vec![RowKey::Anchor(id)], d).await?;
                if rows.is_empty() {
                    return Err(ErrorKind::NotFound.into());
                }
                Listing::Citing(id)
            }
        };
        let page = self.store.list(read, &listing, paging.page.clone(), d);
        let page = page.await?;
        let citations = self.cited(read, &page.items, d).await?;
        Ok(ProvenanceResponse {
            citations,
            next_cursor: paging.next(page.next),
            at: paging.pinned.at,
        })
    }

    /// Tell what each citation names. Leaves out one whose source was erased meanwhile.
    pub(super) async fn cited(
        &self,
        read: Read<'_>,
        rows: &[VersionedRow],
        d: Deadline,
    ) -> Result<Vec<v1::Citation>, Failure> {
        let citations = rows.iter().map(|row| {
            let citation = row.row.as_citation().ok_or(ErrorKind::Internal)?;
            Ok((row, citation))
        });
        let citations: Vec<_> = citations.collect::<Result<_, Failure>>()?;
        if citations.is_empty() {
            return Ok(Vec::new());
        }
        let anchors: BTreeSet<_> = citations.iter().map(|(_, c)| c.anchor).collect();
        let anchors = anchors.into_iter().map(RowKey::Anchor).collect();
        let anchors = self.rows(read, anchors, d).await?;
        let anchors = anchors.iter().map(|row| {
            let anchor = row.row.as_anchor().ok_or(ErrorKind::Internal)?;
            Ok((anchor.id, anchor))
        });
        let anchors: HashMap<_, _> = anchors.collect::<Result<_, Failure>>()?;
        let sources: BTreeSet<_> = citations.iter().map(|(_, c)| c.source).collect();
        let page = PageRequest {
            after: None,
            limit: sources.len(),
        };
        let sources = Listing::Sources(sources.into_iter().collect());
        let sources = self.store.list(read, &sources, page, d).await?.items;
        let origins = sources.iter().map(|row| {
            let source = row.row.as_source().ok_or(ErrorKind::Internal)?;
            Ok((source.entry, source.origin.as_str()))
        });
        let origins: HashMap<_, _> = origins.collect::<Result<_, Failure>>()?;
        let known = citations.into_iter().filter_map(|(row, citation)| {
            let anchor = anchors.get(&citation.anchor)?;
            let origin = origins.get(&citation.source)?;
            Some(describe(row, citation, anchor, origin))
        });
        known.collect()
    }

    /// Read rows by key.
    pub(super) async fn rows(
        &self,
        read: Read<'_>,
        keys: Vec<RowKey>,
        d: Deadline,
    ) -> Result<Vec<VersionedRow>, Failure> {
        let page = PageRequest {
            after: None,
            limit: keys.len(),
        };
        let rows = self.store.list(read, &Listing::Rows(keys), page, d).await?;
        Ok(rows.items)
    }
}

fn describe(
    row: &VersionedRow,
    citation: &Citation,
    anchor: &Anchor,
    origin: &str,
) -> Result<v1::Citation, Failure> {
    let revision = SourceRevision {
        source: anchor.source,
        number: anchor.revision,
    };
    let selectors = serde_json::from_value(anchor.selectors.clone());
    let selectors = selectors.map_err(|_| ErrorKind::Internal)?;
    let place = anchor.representation;
    Ok(v1::Citation {
        entry_id: citation.entry.0.to_string(),
        block: citation.block.0.to_string(),
        anchor: citation.anchor.0.to_string(),
        state: citation.state.as_str().to_owned(),
        proposal: place.map(|id| proposal(revision, id, selectors)),
        matcher_version: anchor.matcher.to_string(),
        commit: Some(commit(row.at)),
        raw: Some(origin.to_owned()),
        comparisons: Vec::new(),
    })
}
