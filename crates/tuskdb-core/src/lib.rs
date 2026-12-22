//! In-process services. Each service owns its application and domain logic.
//! Cross-service calls go through contracts, never another service's internals.

pub mod commit {}
pub mod control {}
pub mod feed {}
pub mod projection {}
pub mod query {}
pub mod reanchor {}
