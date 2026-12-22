//! Metadata provider interfaces and implementations.
//! Service code depends on traits. Only composition roots select a provider.

pub mod traits {}
pub mod conformance {}
#[cfg(feature = "memory")]
pub mod memory {}
#[cfg(feature = "sqlite")]
pub mod sqlite {}
