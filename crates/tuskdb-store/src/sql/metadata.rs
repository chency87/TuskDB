//! Metadata writes take the tenant's head lock like a commit, so a blob record cannot change
//! underneath a transaction that holds it.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    BlobKey, CommitId, CommitRef, CredentialId, Deadline, PrincipalId, TenantId, UploadId,
};
use tuskdb_security::auth::{AccessReader, AuthError};
use tuskdb_security::policy::Access;

use crate::model::{Catalog, IdempotencyKey, StoredOutcome};
use crate::traits::{CatalogStore, MetadataStore, StoreError};

use super::commit::Transaction;
use super::statements::commit_ref;
use super::{BlobRecord, BlobState, Driver, Result, Store, access, blob, broken, prior, save_blob};

impl<C: Clock, D: Driver> MetadataStore for Store<C, D> {
    type Tx = Transaction<C, D>;

    async fn begin(&self, tenant: TenantId, d: Deadline) -> Result<Self::Tx> {
        Ok(Transaction::new(
            self.clock.clone(),
            tenant,
            self.pool.clone(),
            self.catalogs.clone(),
            d,
        ))
    }

    async fn prior_outcome(
        &self,
        tenant: TenantId,
        key: &IdempotencyKey,
        d: Deadline,
    ) -> Result<Option<StoredOutcome>> {
        let key = key.clone();
        self.read_db(tenant, d, move |db| prior(db, &key)).await
    }

    async fn find_commit(
        &self,
        tenant: TenantId,
        id: CommitId,
        d: Deadline,
    ) -> Result<Option<CommitRef>> {
        self.read_db(tenant, d, move |db| {
            db.one(
                "SELECT CAST(seq AS TEXT) || ':' || commit_id FROM commits
                 WHERE tenant_id = ?1 AND commit_id = ?2",
                &[&id.0.to_string()],
            )?
            .map(|value| commit_ref(&value))
            .transpose()
        })
        .await
    }

    async fn hold_blobs(
        &self,
        tenant: TenantId,
        uploads: &[BlobKey],
        until: SystemTime,
        d: Deadline,
    ) -> Result<()> {
        if uploads.iter().any(|key| key.tenant != tenant) {
            return Err(StoreError::Denied);
        }
        let uploads = uploads.to_vec();
        self.write_db(tenant, d, move |db| {
            uploads.into_iter().try_for_each(|key| {
                let record = BlobRecord::hold(blob(db, key)?, until)?;
                save_blob(db, key, record)
            })
        })
        .await
    }

    async fn hold_upload(
        &self,
        key: BlobKey,
        id: UploadId,
        until: SystemTime,
        d: Deadline,
    ) -> Result<UploadId> {
        self.write_db(key.tenant, d, move |db| {
            save_blob(db, key, BlobRecord::hold(blob(db, key)?, until)?)?;
            let digest = hex::encode(key.sha256);
            db.execute(
                "INSERT INTO uploads (tenant_id, digest, upload_id) VALUES (?1, ?2, ?3)
                 ON CONFLICT (tenant_id, digest) DO NOTHING",
                &[&digest, &id.0.to_string()],
            )?;
            let known = db.one(
                "SELECT upload_id FROM uploads WHERE tenant_id = ?1 AND digest = ?2",
                &[&digest],
            )?;
            let known = known.and_then(|known| known.parse().ok());
            known.map(UploadId).ok_or_else(|| broken())
        })
        .await
    }

    async fn uploads(
        &self,
        tenant: TenantId,
        ids: &[UploadId],
        d: Deadline,
    ) -> Result<Vec<Option<BlobKey>>> {
        let ids = ids.to_vec();
        self.read_db(tenant, d, move |db| {
            let find = |id: UploadId| {
                let digest = db.one(
                    "SELECT digest FROM uploads WHERE tenant_id = ?1 AND upload_id = ?2",
                    &[&id.0.to_string()],
                )?;
                let Some(digest) = digest else {
                    return Ok(None);
                };
                let mut sha256 = [0; 32];
                hex::decode_to_slice(digest, &mut sha256).map_err(|_| broken())?;
                Ok(Some(BlobKey { tenant, sha256 }))
            };
            ids.into_iter().map(find).collect()
        })
        .await
    }

    async fn claim_blob(&self, key: BlobKey, lease: Duration, d: Deadline) -> Result<bool> {
        let clock = self.clock.clone();
        self.write_db(key.tenant, d, move |db| {
            let Some(mut record) = blob(db, key)? else {
                return Ok(false);
            };
            let now = clock.wall_time();
            let eligible = record.state.eligible(now);
            if eligible {
                let until = now.checked_add(lease).ok_or_else(|| broken())?;
                record.state = BlobState::Deleting(until);
                save_blob(db, key, record)?;
            }
            Ok(eligible)
        })
        .await
    }

    async fn finish_delete(&self, key: BlobKey, d: Deadline) -> Result<()> {
        self.write_db(key.tenant, d, move |db| {
            if blob(db, key)?.is_some_and(|r| !matches!(r.state, BlobState::Deleting(_))) {
                return Err(broken());
            }
            let digest = hex::encode(key.sha256);
            for table in ["uploads", "blobs"] {
                db.execute(
                    &format!("DELETE FROM {table} WHERE tenant_id = ?1 AND digest = ?2"),
                    &[&digest],
                )?;
            }
            Ok(())
        })
        .await
    }
}

impl<C: Clock, D: Driver> CatalogStore for Store<C, D> {
    async fn catalog(&self, tenant: TenantId, d: Deadline) -> Result<Arc<Catalog>> {
        let catalogs = self.catalogs.clone();
        self.read_db(tenant, d, move |db| catalogs.current(db, tenant))
            .await
    }
}

impl<C: Clock, D: Driver> AccessReader for Store<C, D> {
    async fn access(
        &self,
        tenant: TenantId,
        principal: PrincipalId,
        credential: CredentialId,
        d: Deadline,
    ) -> std::result::Result<Option<Access>, AuthError> {
        let row = self.read_db(tenant, d, move |db| access(db, principal, Some(credential)));
        row.await.map_err(|error| match error {
            StoreError::Timeout(timeout) => AuthError::Timeout(timeout),
            StoreError::Unavailable => AuthError::Unavailable,
            _ => AuthError::Broken,
        })
    }
}
