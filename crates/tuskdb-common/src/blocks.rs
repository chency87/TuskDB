//! Validate block maps against the original bytes before any normalization.

use std::collections::BTreeSet;

use thiserror::Error;

use crate::model::{BlockRange, MappedBlock};
use crate::text;

/// The body or the indexed map element violates the block range contract.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum InvalidMap {
    #[error("a mapped body must be valid UTF-8")]
    NotUtf8,
    #[error("duplicate block ID at index {0}")]
    DuplicateId(usize),
    #[error("block at index {0} starts before the previous end")]
    OutOfOrderOrOverlapping(usize),
    #[error("block at index {0} is empty or has invalid byte offsets")]
    InvalidRange(usize),
}

/// Return the unmodified text of each block in document order.
/// An invalid body or range returns the first validation error.
/// An empty map addresses no bytes and permits an opaque binary body.
pub fn slices<'a>(body: &'a [u8], blocks: &[BlockRange]) -> Result<Vec<&'a str>, InvalidMap> {
    if blocks.is_empty() {
        return Ok(Vec::new());
    }
    let text = str::from_utf8(body).map_err(|_| InvalidMap::NotUtf8)?;
    let mut ids = BTreeSet::new();
    let mut previous_end = 0;
    let mut result = Vec::with_capacity(blocks.len());
    for (index, block) in blocks.iter().enumerate() {
        if !ids.insert(&block.id) {
            return Err(InvalidMap::DuplicateId(index));
        }
        if block.start < previous_end {
            return Err(InvalidMap::OutOfOrderOrOverlapping(index));
        }
        let invalid = InvalidMap::InvalidRange(index);
        let start = usize::try_from(block.start).map_err(|_| invalid)?;
        let end = usize::try_from(block.end).map_err(|_| invalid)?;
        let slice = text
            .get(start..end)
            .filter(|s| !s.is_empty())
            .ok_or(invalid)?;
        result.push(slice);
        previous_end = block.end;
    }
    Ok(result)
}

/// Attach to each range the hash of its normalized text.
///
/// # Errors
///
/// Returns the first violation of the block range contract.
pub fn map(body: &[u8], blocks: Vec<BlockRange>) -> Result<Vec<MappedBlock>, InvalidMap> {
    let hashes = slices(body, &blocks)?.into_iter().map(text::hash);
    let hashes = hashes.collect::<Vec<_>>();
    let mapped = blocks.into_iter().zip(hashes);
    Ok(mapped
        .map(|(range, text_hash)| MappedBlock { range, text_hash })
        .collect())
}
