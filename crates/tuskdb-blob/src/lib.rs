//! Compiled-in byte backends and reusable stages. Only the root selects a backend.

pub mod conformance;
#[cfg(feature = "object")]
pub mod object;
pub mod stages;
pub mod traits;
