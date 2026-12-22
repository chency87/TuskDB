//! Validate block maps against the original bytes before any normalization.

use std::collections::BTreeSet;

use crate::model::BlockRange;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidMap {
    NotUtf8,
    DuplicateId(usize),
    OutOfOrderOrOverlapping(usize),
    InvalidRange(usize),
}

/// Return the unmodified text of each block in document order.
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
