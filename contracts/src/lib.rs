//! Generated wire types and service interfaces. The schemas live in `proto/`.

/// Self-contained descriptor set including the public HTTP bindings.
pub const FILE_DESCRIPTOR_SET: &[u8] = tonic::include_file_descriptor_set!("tuskdb");

// pbjson emits &FIELDS in its generated JSON visitors.
#[allow(clippy::useless_borrows_in_formatting)]
pub mod v1 {
    tonic::include_proto!("tuskdb.v1");
    include!(concat!(env!("OUT_DIR"), "/tuskdb.v1.serde.rs"));
}

// Name every field, so that a new one has to be considered here.
impl std::fmt::Debug for v1::ManageTenantResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            tenant_id,
            state,
            admin_key,
        } = self;
        f.debug_struct("ManageTenantResponse")
            .field("tenant_id", tenant_id)
            .field("state", state)
            .field("admin_key", &redacted(admin_key.as_ref()))
            .finish()
    }
}

impl std::fmt::Debug for v1::ChangeCatalogResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            commit,
            catalog_version,
            assigned_id,
            issued_credential,
        } = self;
        f.debug_struct("ChangeCatalogResponse")
            .field("commit", commit)
            .field("catalog_version", catalog_version)
            .field("assigned_id", assigned_id)
            .field("issued_credential", &redacted(issued_credential.as_ref()))
            .finish()
    }
}

fn redacted(secret: Option<&String>) -> Option<&'static str> {
    secret.map(|_| "[REDACTED]")
}

/// In-process and private service contracts. The public SDK exports only the public v1 module.
pub mod internal {
    /// Catalog and re-anchoring calls restricted to their service principals.
    pub mod v1 {
        tonic::include_proto!("tuskdb.internal.v1");
    }
}
