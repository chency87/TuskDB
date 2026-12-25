//! Look for passages in the texts of a source. Each text is read once for everything that is
//! wanted from its revision.

use std::sync::atomic::{AtomicU64, Ordering};

use bytes::{Bytes, BytesMut};
use futures_util::TryStreamExt;
use prost::Message;
use tuskdb_blob::traits::BlobStore;
use tuskdb_common::anchoring::{CANDIDATES, find};
use tuskdb_common::clock::{Clock, Timeout};
use tuskdb_common::model::{BlobKey, Deadline, RepresentationId};
use tuskdb_common::text;
use tuskdb_contracts::v1::{ErrorKind, Proposal, Selector, TextLayout};
use tuskdb_store::model::{PageRequest, Representation, Texts};
use tuskdb_store::traits::Read;

use super::{SourceRevision, SourceText, proposal};
use crate::Metadata;
use crate::failure::Failure;
use crate::wire::address;
use crate::work::blocking;

/// Representations looked up at once.
const PAGE: usize = 32;

/// What to look for in a revision.
#[derive(Clone, Debug)]
pub(crate) enum Wanted {
    /// Words, in every text or only in one.
    Quote(String, Option<RepresentationId>),
    /// The place that a proposal names.
    Place(RepresentationId, Vec<Selector>),
}

impl Wanted {
    fn concerns(&self, id: RepresentationId) -> bool {
        match self {
            Self::Quote(_, within) => within.is_none_or(|within| within == id),
            Self::Place(named, _) => *named == id,
        }
    }

    /// Accept exactly one passage.
    pub(crate) fn settle(&self, mut found: Vec<Passage>) -> Result<Passage, Failure> {
        if found.len() == 1 {
            return Ok(found.remove(0));
        }
        Err(match self {
            Self::Quote(..) if found.is_empty() => ErrorKind::QuoteNotFound.into(),
            Self::Quote(..) => {
                found.truncate(CANDIDATES);
                let found = found.into_iter().map(Passage::into_proposal);
                Failure::ambiguous(found.collect())
            }
            Self::Place(..) => ErrorKind::InvalidUpdate.into(),
        })
    }
}

/// A passage that was found in a source.
#[derive(Clone, Debug)]
pub(crate) struct Passage {
    pub revision: SourceRevision,
    pub representation: RepresentationId,
    pub selectors: Vec<Selector>,
    pub quote_hash: [u8; 32],
}

impl Passage {
    pub(crate) fn into_proposal(self) -> Proposal {
        proposal(self.revision, self.representation, self.selectors)
    }
}

/// The texts of one tenant's sources, for one request.
pub(crate) struct Library<'a, M, B, C> {
    store: &'a M,
    blobs: &'a B,
    clock: &'a C,
    /// Bytes that this request may still read.
    left: AtomicU64,
}

impl<'a, M: Metadata, B: BlobStore, C: Clock> Library<'a, M, B, C> {
    /// Open the texts for a request that reads at most `bytes` of them.
    pub(crate) fn new(store: &'a M, blobs: &'a B, clock: &'a C, bytes: u64) -> Self {
        Self {
            store,
            blobs,
            clock,
            left: AtomicU64::new(bytes),
        }
    }

    /// Read a whole blob.
    pub(crate) async fn whole(&self, key: &BlobKey, d: Deadline) -> Result<Bytes, Failure> {
        let missing = || Failure::from(ErrorKind::BlobMissing).hint(address(&key.sha256));
        let size = self.blobs.head(key, d).await?.ok_or_else(missing)?;
        let take = |left: u64| left.checked_sub(size);
        let taken = self
            .left
            .try_update(Ordering::Relaxed, Ordering::Relaxed, take);
        taken.map_err(|_| ErrorKind::TooLarge)?;
        let chunks = self.blobs.get(key, None, d).await?;
        let body: BytesMut = chunks.try_collect().await?;
        Ok(body.freeze())
    }

    /// Read a text with its pages. Both were checked when they were inserted.
    pub(crate) async fn text(
        &self,
        made: &Representation,
        d: Deadline,
    ) -> Result<SourceText, Failure> {
        let text = self.whole(&made.text, d).await?;
        let layout = match &made.layout {
            Some(layout) => Some(TextLayout::decode(self.whole(layout, d).await?)),
            None => None,
        };
        Ok(SourceText {
            id: made.id,
            text: String::from_utf8(text.into()).map_err(|_| ErrorKind::Internal)?,
            layout: layout.transpose().map_err(|_| ErrorKind::Internal)?,
        })
    }

    /// Look in every text of a revision, one after another, and return the passages found
    /// for each thing wanted. Returns None for a revision the reader cannot see.
    pub(crate) async fn search(
        &self,
        read: Read<'_>,
        revision: SourceRevision,
        wanted: &[Wanted],
        d: Deadline,
    ) -> Result<Option<Vec<Vec<Passage>>>, Failure> {
        let mut found: Vec<Vec<Passage>> = vec![Vec::new(); wanted.len()];
        let mut after = None;
        loop {
            let page = PageRequest { after, limit: PAGE };
            let texts = Texts {
                source: revision.source,
                revision: revision.number,
                only: None,
            };
            let page = self.store.representations(read, texts, page, d);
            let Some(page) = page.await? else {
                return Ok(None);
            };
            for made in page.items {
                if !wanted.iter().any(|wanted| wanted.concerns(made.id)) {
                    continue;
                }
                let text = self.text(&made, d).await?;
                let (wanted, clock) = (wanted.to_vec(), self.clock.clone());
                // The answer comes on time, and the search ends soon after.
                let here = blocking(move || {
                    let check = || clock.check(d);
                    Ok(passages(revision, &text, &wanted, check)?)
                });
                let here = self.clock.within(d, here).await??;
                for (all, here) in found.iter_mut().zip(here) {
                    all.extend(here);
                }
            }
            after = page.next;
            if after.is_none() {
                return Ok(Some(found));
            }
        }
    }
}

/// Passages of one text for each thing wanted. A proposal names its place, so only quotes
/// are searched for.
fn passages(
    revision: SourceRevision,
    text: &SourceText,
    wanted: &[Wanted],
    check: impl Fn() -> Result<(), Timeout>,
) -> Result<Vec<Vec<Passage>>, Timeout> {
    let quotes = wanted.iter().map(|wanted| match wanted {
        Wanted::Quote(words, _) if wanted.concerns(text.id) => words.as_str(),
        _ => "",
    });
    let quoted = find(&text.text, &quotes.collect::<Vec<_>>(), CANDIDATES, &check)?;
    let passage = |place| Passage {
        revision,
        representation: text.id,
        selectors: text.selectors(&place),
        quote_hash: text::hash(&text.text[place]),
    };
    let wanted = wanted.iter().zip(quoted);
    wanted
        .map(|(wanted, quoted)| {
            check()?;
            Ok(match wanted {
                Wanted::Place(id, selectors) if *id == text.id => {
                    text.place(selectors).map(passage).into_iter().collect()
                }
                _ => quoted.into_iter().map(passage).collect(),
            })
        })
        .collect()
}
