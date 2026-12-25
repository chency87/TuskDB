//! Store the bodies of a commit before its transaction, so no upload holds the head lock.

use std::collections::{HashMap, HashSet};

use bytes::{Bytes, BytesMut};
use futures_util::{StreamExt, TryStreamExt, stream};
use prost::Message;
use sha2::{Digest, Sha256};
use tuskdb_blob::traits::{BlobStore, bytes};
use tuskdb_common::blocks;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{BlobKey, BlockRange, Deadline, MappedBlock, TenantId, UploadId};
use tuskdb_contracts::v1::{ErrorKind, PageBox, TextLayout};

use super::request::{Content, Put, Update};
use super::service::Service;
use crate::Metadata;
use crate::failure::Failure;
use crate::wire::{address, invalid};
use crate::work::{PARALLEL, blocking};

/// A body in storage and the hashes of its blocks.
#[derive(Clone, Debug, Default)]
pub(super) struct Stored {
    pub body: Option<BlobKey>,
    pub blocks: Vec<MappedBlock>,
    /// Pages of a source text.
    pub layout: Option<BlobKey>,
}

impl<M: Metadata, B: BlobStore, C: Clock, G> Service<M, B, C, G>
where
    G: Fn() -> uuid::Uuid + Send + Sync + 'static,
{
    /// Store and hash the content of every update, in order. Updates that carry none get
    /// an empty result.
    pub(super) async fn store_bodies(
        &self,
        tenant: TenantId,
        updates: &[Update],
        d: Deadline,
    ) -> Result<Vec<Stored>, Failure> {
        let uploads = self.find_uploads(tenant, named(updates), d).await?;
        self.check_size(updates, &uploads, d).await?;
        let uploads = &uploads;
        let mut hashing = Vec::with_capacity(updates.len());
        for update in updates {
            hashing.push(async move {
                match update {
                    Update::Put(put) => {
                        let (content, uploaded) = match &put.content {
                            Content::Uploaded(id) => (Bytes::new(), Some(uploads[id])),
                            Content::Inline(body) => (body.clone(), None),
                            Content::None => return Ok(Stored::default()),
                        };
                        let blocks = put.blocks.clone();
                        self.hash(tenant, (content, uploaded), blocks, d).await
                    }
                    Update::PutRepresentation(made) => {
                        let layout = made.layout.map(|id| uploads[&id]);
                        self.check_text(uploads[&made.text], layout, d).await
                    }
                    _ => Ok(Stored::default()),
                }
            });
        }
        let hashed = stream::iter(hashing).buffered(PARALLEL);
        let stored: Vec<Stored> = hashed.try_collect().await?;
        let mut inline = HashMap::new();
        for (update, stored) in updates.iter().zip(&stored) {
            if let Update::Put(put) = update
                && let (Content::Inline(body), Some(key)) = (&put.content, stored.body)
            {
                inline.insert(key, body.clone());
            }
        }
        self.upload(inline.into_iter().collect(), d).await?;
        Ok(stored)
    }

    /// Find the bytes of the uploads that a request names.
    pub(super) async fn find_uploads(
        &self,
        tenant: TenantId,
        named: impl IntoIterator<Item = UploadId>,
        d: Deadline,
    ) -> Result<HashMap<UploadId, BlobKey>, Failure> {
        let named: HashSet<_> = named.into_iter().collect();
        let named: Vec<_> = named.into_iter().collect();
        if named.is_empty() {
            return Ok(HashMap::new());
        }
        let found = self.store.uploads(tenant, &named, d).await?;
        let found = named.into_iter().zip(found).map(|(id, key)| {
            let missing = || {
                let hint = format!("no upload {:?}", id.0.to_string());
                Failure::from(ErrorKind::BlobMissing).hint(hint)
            };
            Ok((id, key.ok_or_else(missing)?))
        });
        found.collect()
    }

    /// Bound what the commit names before reading or writing any of it.
    async fn check_size(
        &self,
        updates: &[Update],
        uploads: &HashMap<UploadId, BlobKey>,
        d: Deadline,
    ) -> Result<(), Failure> {
        let inline = updates.iter().map(|update| match update {
            Update::Put(Put {
                content: Content::Inline(body),
                ..
            }) => body.len() as u64,
            _ => 0,
        });
        let total: u64 = inline.sum();
        // Each update that names an upload reads it again.
        let mut times: HashMap<BlobKey, u64> = HashMap::new();
        for id in named(updates) {
            *times.entry(uploads[&id]).or_default() += 1;
        }
        let mut sizes = Vec::with_capacity(times.len());
        for (key, times) in times {
            sizes.push(async move {
                let size = self.size(&key, d).await?;
                Ok::<_, Failure>(size.saturating_mul(times))
            });
        }
        let sizes = stream::iter(sizes).buffered(PARALLEL);
        let sizes: Vec<u64> = sizes.try_collect().await?;
        let total = sizes.into_iter().fold(total, u64::saturating_add);
        if total > self.limits.bytes {
            return Err(ErrorKind::TooLarge.into());
        }
        Ok(())
    }

    /// Hash a body that came with the request, or the blocks of an uploaded one.
    async fn hash(
        &self,
        tenant: TenantId,
        (mut body, uploaded): (Bytes, Option<BlobKey>),
        ranges: Vec<BlockRange>,
        d: Deadline,
    ) -> Result<Stored, Failure> {
        // A body without blocks need not be text, and nothing in it is hashed.
        if let Some(key) = uploaded.filter(|_| !ranges.is_empty()) {
            body = self.whole(&key, d).await?;
        }
        blocking(move || {
            let key = uploaded.unwrap_or_else(|| BlobKey {
                tenant,
                sha256: Sha256::digest(&body).into(),
            });
            let blocks = blocks::map(&body, ranges)
                .map_err(|error| Failure::from(ErrorKind::InvalidUpdate).hint(error.to_string()))?;
            Ok(Stored {
                body: Some(key),
                blocks,
                layout: None,
            })
        })
        .await
    }

    /// Read an uploaded text and its layout and check their form. What they say is the
    /// extractor's business.
    async fn check_text(
        &self,
        text: BlobKey,
        layout: Option<BlobKey>,
        d: Deadline,
    ) -> Result<Stored, Failure> {
        let body = self.whole(&text, d).await?;
        let pages = match &layout {
            Some(layout) => Some(self.whole(layout, d).await?),
            None => None,
        };
        blocking(move || {
            let text = str::from_utf8(&body).map_err(|_| invalid("the text is not UTF-8"))?;
            match pages {
                Some(pages) => check_layout(text, pages),
                None => Ok(()),
            }
        })
        .await?;
        Ok(Stored {
            body: Some(text),
            blocks: Vec::new(),
            layout,
        })
    }

    /// Size of an uploaded blob.
    pub(super) async fn size(&self, key: &BlobKey, d: Deadline) -> Result<u64, Failure> {
        let size = self.blobs.head(key, d).await?;
        size.ok_or_else(|| Failure::from(ErrorKind::BlobMissing).hint(address(&key.sha256)))
    }

    pub(super) async fn whole(&self, key: &BlobKey, d: Deadline) -> Result<Bytes, Failure> {
        let chunks = self.blobs.get(key, None, d).await?;
        let body: BytesMut = chunks.try_collect().await?;
        Ok(body.freeze())
    }

    /// Store bodies that came with the request, each once.
    pub(super) async fn upload(
        &self,
        bodies: Vec<(BlobKey, Bytes)>,
        d: Deadline,
    ) -> Result<(), Failure> {
        let keys: Vec<_> = bodies.iter().map(|(key, _)| *key).collect();
        // The commit reserves the bodies before its deadline, or fails.
        let until = self.clock.wall_time() + d.remaining(self.clock.now());
        self.hold(&keys, until, d).await?;
        let mut puts = Vec::with_capacity(bodies.len());
        for (key, body) in bodies {
            puts.push(async move {
                let size = body.len() as u64;
                self.blobs.put_if_absent(&key, bytes(body), size, d).await
            });
        }
        let puts = stream::iter(puts).buffered(PARALLEL);
        puts.try_for_each(|_| async { Ok(()) }).await?;
        Ok(())
    }
}

/// The uploads that the updates name, each as often as it is named.
fn named(updates: &[Update]) -> impl Iterator<Item = UploadId> {
    updates
        .iter()
        .flat_map(|update| match update {
            Update::Put(Put {
                content: Content::Uploaded(id),
                ..
            }) => [Some(*id), None],
            Update::PutRepresentation(made) => [Some(made.text), made.layout],
            _ => [None, None],
        })
        .flatten()
}

/// Fractions of a page rarely add up to exactly one, least of all as 32-bit numbers.
const SLACK: f64 = 1e-6;

/// Every box places some whole characters of the text inside a page.
fn check_layout(text: &str, pages: Bytes) -> Result<(), Failure> {
    let layout = TextLayout::decode(pages).map_err(|_| invalid("malformed layout"))?;
    let valid = |part: &PageBox| {
        let range = part.start.zip(part.end).and_then(|(start, end)| {
            let (start, end) = (usize::try_from(start).ok()?, usize::try_from(end).ok()?);
            text.get(start..end)
        });
        let inside = |at: f64, length: f64| at >= 0.0 && length > 0.0 && at + length <= 1.0 + SLACK;
        range.is_some_and(|range| !range.is_empty())
            && part.page > 0
            && inside(part.x, part.width)
            && inside(part.y, part.height)
    };
    match layout.boxes.iter().position(|part| !valid(part)) {
        Some(index) => Err(invalid(format!("invalid layout box {index}"))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_may_fill_its_page_but_not_leave_it() {
        let checked = |x: f64, width: f64| {
            let part = PageBox {
                start: Some(0),
                end: Some(4),
                page: 1,
                x,
                y: 0.0,
                width,
                height: 1.0,
            };
            let layout = TextLayout { boxes: vec![part] };
            check_layout("text", layout.encode_to_vec().into())
        };
        // Fractions that an extractor computed from points, and as 32-bit numbers.
        for left in 0..612 {
            let (x, width) = (f64::from(left) / 612.0, f64::from(612 - left) / 612.0);
            assert_eq!(checked(x, width), Ok(()), "{left}");
            let (x, width) = (x as f32, width as f32);
            assert_eq!(checked(x.into(), width.into()), Ok(()), "{left}");
        }
        for (x, width) in [(0.5, 0.51), (-0.1, 0.5), (0.5, 0.0), (0.5, f64::NAN)] {
            assert!(checked(x, width).is_err(), "{x} {width}");
        }
    }
}
