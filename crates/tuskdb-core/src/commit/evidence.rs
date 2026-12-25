//! Find the passages that a commit cites, before its transaction.

use std::collections::{BTreeMap, HashMap};

use futures_util::{StreamExt, TryStreamExt, stream};
use tuskdb_blob::traits::BlobStore;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{Caller, Deadline, Seq, Snapshot};
use tuskdb_store::traits::Read;

use super::request::{Evidence, Update};
use super::service::Service;
use crate::Metadata;
use crate::failure::Failure;
use crate::quotes::{Library, Passage, SourceRevision, Wanted};
use crate::work::PARALLEL;

impl<M: Metadata, B: BlobStore, C: Clock, G> Service<M, B, C, G>
where
    G: Fn() -> uuid::Uuid + Send + Sync + 'static,
{
    /// Find the passage of every citation that names one, by the index of its update. A
    /// revision the caller cannot read has none, and the transaction finds out why.
    pub(super) async fn find_passages(
        &self,
        caller: &Caller,
        updates: &[Update],
        d: Deadline,
    ) -> Result<HashMap<usize, Passage>, Failure> {
        let mut asks: BTreeMap<SourceRevision, (Vec<usize>, Vec<Wanted>)> = BTreeMap::new();
        for (index, update) in updates.iter().enumerate() {
            let Update::Cite(cite) = update else {
                continue;
            };
            let (revision, wanted) = match &cite.evidence {
                Evidence::Quote(revision, words) => (revision, Wanted::Quote(words.clone(), None)),
                Evidence::Proposal(revision, id, selectors) => {
                    (revision, Wanted::Place(*id, selectors.clone()))
                }
                Evidence::Anchor(_) => continue,
            };
            let (indexes, all) = asks.entry(*revision).or_default();
            indexes.push(index);
            all.push(wanted);
        }
        if asks.is_empty() {
            return Ok(HashMap::new());
        }
        // Sources are written once, so their latest state holds for any base.
        let head = self.store.applied_head(caller.tenant, d).await?;
        let snapshot = Snapshot {
            tenant: caller.tenant,
            base: head.map_or(Seq(0), |head| head.seq),
            own: Vec::new(),
        };
        let read = Read {
            snapshot: &snapshot,
            caller,
        };
        let library = Library::new(&*self.store, &*self.blobs, &self.clock, self.limits.bytes);
        let library = &library;
        let mut searches = Vec::with_capacity(asks.len());
        for (revision, (indexes, wanted)) in asks {
            searches.push(async move {
                let found = library.search(read, revision, &wanted, d).await?;
                let found = found.into_iter().flatten();
                let settled = indexes.iter().zip(&wanted).zip(found);
                let settled = settled.map(|((index, wanted), found)| {
                    let passage = wanted.settle(found);
                    let passage =
                        passage.map_err(|failure| failure.hint(format!("update {index}")))?;
                    Ok((*index, passage))
                });
                settled.collect::<Result<Vec<_>, Failure>>()
            });
        }
        let found: Vec<_> = stream::iter(searches)
            .buffered(PARALLEL)
            .try_collect()
            .await?;
        Ok(found.into_iter().flatten().collect())
    }
}
