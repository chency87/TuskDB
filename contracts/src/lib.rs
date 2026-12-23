//! Generated wire types and service interfaces. The schemas live in `proto/`.

/// Self-contained descriptor set including the public HTTP bindings.
pub const FILE_DESCRIPTOR_SET: &[u8] = tonic::include_file_descriptor_set!("tuskdb");

// pbjson emits &FIELDS in its generated JSON visitors.
#[allow(clippy::useless_borrows_in_formatting)]
pub mod v1 {
    tonic::include_proto!("tuskdb.v1");
    include!(concat!(env!("OUT_DIR"), "/tuskdb.v1.serde.rs"));
}

/// In-process and private service contracts. The public SDK exports only the public v1 module.
pub mod internal {
    /// Catalog and re-anchoring calls restricted to their service principals.
    pub mod v1 {
        tonic::include_proto!("tuskdb.internal.v1");
    }
}
