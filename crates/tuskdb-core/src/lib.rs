//! In-process services. Each service owns its application and domain logic.
//! Cross-service calls go through contracts, never another service's internals.

pub mod commit;
pub mod control;
pub mod failure;
pub mod guard;
mod history;
pub mod query;
pub mod quotes;
pub mod snapshot;
mod wire;
mod work;

use tuskdb_security::auth::AccessReader;
use tuskdb_store::feed::OutboxReader;
use tuskdb_store::traits::{CatalogStore, MetadataStore, SnapshotStore};

/// The metadata ports that services use. One store implements them all.
pub trait Metadata:
    MetadataStore + CatalogStore + SnapshotStore + OutboxReader + AccessReader
{
}

impl<T: MetadataStore + CatalogStore + SnapshotStore + OutboxReader + AccessReader> Metadata for T {}
