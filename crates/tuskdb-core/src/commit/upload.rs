//! Store the bodies of a commit before its transaction, so no upload holds the head lock.

use std::collections::HashMap;

use bytes::{Bytes, BytesMut};
use futures_util::{StreamExt, TryStreamExt, stream};
use prost::Message;
use sha2::{Digest, Sha256};
use tuskdb_blob::traits::{BlobStore, bytes};
use tuskdb_common::blocks;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{BlobKey, BlockRange, Deadline, MappedBlock, TenantId};
use tuskdb_contracts::v1::{ErrorKind, PageBox, TextLayout};

use super::request::{Content, Extract, Update};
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
        self.check_size(tenant, updates, d).await?;
        let mut hashing = Vec::with_capacity(updates.len());
        for update in updates {
            hashing.push(async move {
                match update {
                    Update::Put(put) => {
                        self.hash(tenant, put.content.clone(), put.blocks.clone(), d)
                            .await
                    }
                    Update::PutRepresentation(made) => self.check_text(tenant, made, d).await,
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

    /// Bound what the commit names before reading or writing any of it.
    async fn check_size(
        &self,
        tenant: TenantId,
        updates: &[Update],
        d: Deadline,
    ) -> Result<(), Failure> {
        let mut total = 0_u64;
        // Each update that names an upload reads it again.
        let mut named: HashMap<[u8; 32], u64> = HashMap::new();
        for update in updates {
            match update {
                Update::Put(put) => match &put.content {
                    Content::Inline(body) => total += body.len() as u64,
                    Content::Uploaded(sha256) => *named.entry(*sha256).or_default() += 1,
                    Content::None => {}
                },
                Update::PutRepresentation(made) => {
                    for sha256 in made.layout.iter().chain([&made.text]) {
                        *named.entry(*sha256).or_default() += 1;
                    }
                }
                _ => {}
            }
        }
        let mut sizes = Vec::with_capacity(named.len());
        for (sha256, times) in named {
            sizes.push(async move {
                let size = self.size(&BlobKey { tenant, sha256 }, d).await?;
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

    async fn hash(
        &self,
        tenant: TenantId,
        content: Content,
        ranges: Vec<BlockRange>,
        d: Deadline,
    ) -> Result<Stored, Failure> {
        let (sha256, body) = match content {
            Content::None => return Ok(Stored::default()),
            Content::Inline(body) => (None, body),
            // A body without blocks need not be text, and nothing in it is hashed.
            Content::Uploaded(sha256) if ranges.is_empty() => (Some(sha256), Bytes::new()),
            Content::Uploaded(sha256) => {
                let body = self.whole(&BlobKey { tenant, sha256 }, d).await?;
                (Some(sha256), body)
            }
        };
        blocking(move || {
            let sha256 = sha256.unwrap_or_else(|| Sha256::digest(&body).into());
            let blocks = blocks::map(&body, ranges)
                .map_err(|error| Failure::from(ErrorKind::InvalidUpdate).hint(error.to_string()))?;
            Ok(Stored {
                body: Some(BlobKey { tenant, sha256 }),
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
        tenant: TenantId,
        made: &Extract,
        d: Deadline,
    ) -> Result<Stored, Failure> {
        let key = |sha256| BlobKey { tenant, sha256 };
        let (text, layout) = (key(made.text), made.layout.map(key));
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

/// Every box places some whole characters of the text inside a page.
fn check_layout(text: &str, pages: Bytes) -> Result<(), Failure> {
    let layout = TextLayout::decode(pages).map_err(|_| invalid("malformed layout"))?;
    let valid = |part: &PageBox| {
        let range = part.start.zip(part.end).and_then(|(start, end)| {
            let (start, end) = (usize::try_from(start).ok()?, usize::try_from(end).ok()?);
            text.get(start..end)
        });
        let inside = |at: f64, length: f64| at >= 0.0 && length > 0.0 && at + length <= 1.0;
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
