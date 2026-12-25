//! The operations and what they share.

use std::sync::Arc;

use tuskdb_blob::traits::BlobStore;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::Deadline;
use tuskdb_contracts::v1::{
    EntryQuery, ErrorKind, HistoryRequest, HistoryResponse, LookupQuoteRequest,
    LookupQuoteResponse, ProvenanceRequest, ProvenanceResponse, QueryResponse, ReadRequest,
    ReadResponse, ResolveRequest, ResolveResponse,
};
use tuskdb_store::model::{EntryRef, Listing, PageRequest, Resolved, VersionedRow};
use tuskdb_store::traits::Read;

use super::QueryLimits;
use crate::Metadata;
use crate::failure::{Failure, Reply};
use crate::guard::Permit;

/// Rows of one kind that a read returns with an entry, at most.
pub(super) const ROWS: usize = 100;

/// Answers reads. It keeps no state between calls and changes nothing.
pub struct Service<M, B, C> {
    pub(super) store: Arc<M>,
    pub(super) blobs: Arc<B>,
    pub(super) clock: C,
    pub(super) limits: QueryLimits,
}

impl<M: Metadata, B: BlobStore, C: Clock> Service<M, B, C> {
    /// Build the service.
    ///
    /// # Arguments
    ///
    /// * `store` - Metadata provider.
    /// * `blobs` - Blob provider that verifies digests.
    /// * `clock` - The clock both providers use.
    /// * `limits` - How much one read may take.
    pub fn new(store: Arc<M>, blobs: Arc<B>, clock: C, limits: QueryLimits) -> Self {
        Self {
            store,
            blobs,
            clock,
            limits,
        }
    }

    /// Find the entry that a name or an ID leads to, through merges.
    ///
    /// # Errors
    ///
    /// Returns NotFound if there is none, or if the caller may not read it.
    pub fn resolve(
        &self,
        permit: Permit<ResolveRequest>,
        d: Deadline,
    ) -> impl Reply<ResolveResponse> {
        async move { self.name(permit, d).await.map_err(Failure::in_query) }
    }

    /// Read an entry with the parts that the request names.
    ///
    /// # Errors
    ///
    /// Returns NotFound for an entry, revision or representation that is missing or hidden,
    /// InvalidQuery for an unknown part, or TooLarge if the parts exceed the limits.
    pub fn read(&self, permit: Permit<ReadRequest>, d: Deadline) -> impl Reply<ReadResponse> {
        async move { self.open(permit, d).await.map_err(Failure::in_query) }
    }

    /// Select entries by their fields and links.
    ///
    /// # Errors
    ///
    /// Returns InvalidQuery for a malformed selection, or InvalidCursor for a cursor of
    /// another request or of a state that is gone.
    pub fn query(&self, permit: Permit<EntryQuery>, d: Deadline) -> impl Reply<QueryResponse> {
        async move { self.select(permit, d).await.map_err(Failure::in_query) }
    }

    /// Find the one passage of a source revision that has the quoted words.
    ///
    /// # Errors
    ///
    /// Returns QuoteNotFound, or AmbiguousQuote with the passages to choose from.
    pub fn lookup_quote(
        &self,
        permit: Permit<LookupQuoteRequest>,
        d: Deadline,
    ) -> impl Reply<LookupQuoteResponse> {
        async move { self.quote(permit, d).await.map_err(Failure::in_query) }
    }

    /// List the citations of a block, or of an anchor, with the passages they name.
    ///
    /// # Errors
    ///
    /// Returns NotFound for an entry or anchor that is missing or hidden.
    pub fn provenance(
        &self,
        permit: Permit<ProvenanceRequest>,
        d: Deadline,
    ) -> impl Reply<ProvenanceResponse> {
        async move { self.trace(permit, d).await.map_err(Failure::in_query) }
    }

    /// List the commits that changed an entry, or those of a range, newest first.
    ///
    /// # Errors
    ///
    /// Returns NotFound for an entry or commit that is missing, or an entry that is hidden.
    pub fn history(
        &self,
        permit: Permit<HistoryRequest>,
        d: Deadline,
    ) -> impl Reply<HistoryResponse> {
        async move { self.commits(permit, d).await.map_err(Failure::in_query) }
    }

    pub(super) async fn find(
        &self,
        read: Read<'_>,
        entry: &EntryRef,
        d: Deadline,
    ) -> Result<Resolved, Failure> {
        let found = self.store.resolve(read, entry, d).await?;
        found.ok_or_else(|| ErrorKind::NotFound.into())
    }

    /// List rows that are few by nature. `hint` tells what to do when they are not.
    pub(super) async fn all(
        &self,
        read: Read<'_>,
        listing: &Listing,
        hint: &str,
        d: Deadline,
    ) -> Result<Vec<VersionedRow>, Failure> {
        let page = PageRequest {
            after: None,
            limit: ROWS,
        };
        let page = self.store.list(read, listing, page, d).await?;
        if page.next.is_some() {
            return Err(Failure::from(ErrorKind::TooLarge).hint(hint));
        }
        Ok(page.items)
    }
}
