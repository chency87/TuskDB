//! Storage ports for applications and independently selectable backends.
//! The metadata provider implements the traits in [traits] plus the outbox and
//! cursor traits in [feed].

pub mod conformance;
pub mod feed;
#[cfg(any(feature = "sqlite", feature = "duckdb", feature = "postgres"))]
mod sql;
#[cfg(feature = "duckdb")]
pub use sql::duckdb;
#[cfg(feature = "postgres")]
pub use sql::postgres;
#[cfg(feature = "sqlite")]
pub use sql::sqlite;
pub mod model;
pub mod traits;
