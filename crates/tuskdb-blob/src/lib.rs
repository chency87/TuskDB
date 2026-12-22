//! Blob storage interface, shared processing stages and backends.

pub mod traits {}
pub mod conformance {}
pub mod stages {}
#[cfg(feature = "localfs")]
pub mod localfs {}
#[cfg(feature = "s3")]
pub mod s3 {}
