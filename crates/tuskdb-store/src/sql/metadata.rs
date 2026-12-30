//! Metadata writes take the tenant's head lock like a commit, so a lease or a blob
//! reservation cannot change underneath a transaction that holds it.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    BlobKey, Caller, CommitId, CommitRef, CredentialId, Deadline, PrincipalId, Seq, SessionId,
    TenantId, UploadId,
};
use tuskdb_security::auth::{AccessReader, AuthError};
use tuskdb_security::policy::Access;

use crate::model::{Catalog, IdempotencyKey, SessionRow, StoredOutcome};
use crate::traits::{CatalogStore, MetadataStore, StoreError};

use super::commit::Transaction;
use super::statements::commit_ref;
use super::{
    BlobRecord, BlobState, Driver, Result, Sql, Store, access, blob, broken, check_live, head,
    json, lease, prior, save_blob,
};

// A caller that passed the gate can have lost its tenant or its access since.
fn admit(db: &dyn Sql, principal: PrincipalId, credential: CredentialId) -> Result<()> {
    let access = access(db, principal, Some(credential))?;
    access
        .filter(|access| !access.is_barred())
        .map(|_| ())
        .ok_or(StoreError::Denied)
}

fn millis(time: SystemTime) -> Result<i64> {
    let since = time.duration_since(UNIX_EPOCH).map_err(|_| broken())?;
    i64::try_from(since.as_millis()).map_err(|_| broken())
}

/// Every new session makes room for itself, so expired ones cannot pile up and need no job of
/// their own. The limit bounds how long one call holds the tenant's lock.
fn remove_expired_sessions(db: &dyn Sql, now: SystemTime) -> Result<()> {
    // Both times are rounded down, so only a smaller one has surely passed.
    db.execute(
        "DELETE FROM sessions WHERE tenant_id = ?1 AND session_id IN (
             SELECT session_id FROM sessions
             WHERE tenant_id = ?1 AND expires < CAST(?2 AS BIGINT) ORDER BY expires LIMIT 10)",
        &[&millis(now)?.to_string()],
    )
}

impl<C: Clock, G: Fn() -> SessionId + Send + Sync + 'static, D: Driver> MetadataStore
    for Store<C, G, D>
{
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

    async fn open_session(
        &self,
        caller: &Caller,
        ttl: Duration,
        d: Deadline,
    ) -> Result<SessionRow> {
        if ttl.is_zero() {
            return Err(broken());
        }
        let id = (self.next_session)();
        let clock = self.clock.clone();
        let tenant = caller.tenant;
        let principal = caller.principal.id;
        let credential = caller.credential;
        self.write_db(tenant, d, move |db| {
            admit(db, principal, credential)?;
            let key = id.0.to_string();
            if db
                .one(
                    "SELECT session_id FROM sessions WHERE tenant_id = ?1 AND session_id = ?2",
                    &[&key],
                )?
                .is_some()
            {
                return Err(broken());
            }
            let now = clock.wall_time();
            remove_expired_sessions(db, now)?;
            let row = SessionRow {
                id,
                tenant,
                principal,
                credential,
                base: head(db)?.map_or(Seq(0), |at| at.seq),
                expires: now.checked_add(ttl).ok_or_else(|| broken())?,
            };
            db.execute(
                "INSERT INTO sessions (tenant_id, session_id, expires, payload)
                 VALUES (?1, ?2, CAST(?3 AS BIGINT), ?4)",
                &[&key, &millis(row.expires)?.to_string(), &json(&row)?],
            )?;
            Ok(row)
        })
        .await
    }

    async fn session(&self, caller: &Caller, id: SessionId, d: Deadline) -> Result<SessionRow> {
        let caller = caller.clone();
        let clock = self.clock.clone();
        self.read_db(caller.tenant, d, move |db| {
            let row = lease(db, &caller, id)?;
            check_live(&row, clock.wall_time())?;
            Ok(row)
        })
        .await
    }

    async fn refresh_session(
        &self,
        caller: &Caller,
        id: SessionId,
        d: Deadline,
    ) -> Result<SessionRow> {
        let caller = caller.clone();
        let clock = self.clock.clone();
        self.write_db(caller.tenant, d, move |db| {
            admit(db, caller.principal.id, caller.credential)?;
            let mut row = lease(db, &caller, id)?;
            row.base = head(db)?.map_or(Seq(0), |at| at.seq);
            check_live(&row, clock.wall_time())?;
            db.execute(
                "UPDATE sessions SET payload = ?2 WHERE tenant_id = ?1 AND session_id = ?3",
                &[&json(&row)?, &id.0.to_string()],
            )?;
            Ok(row)
        })
        .await
    }

    async fn close_session(&self, caller: &Caller, id: SessionId, d: Deadline) -> Result<()> {
        let caller = caller.clone();
        self.write_db(caller.tenant, d, move |db| match lease(db, &caller, id) {
            Ok(_) => db.execute(
                "DELETE FROM sessions WHERE tenant_id = ?1 AND session_id = ?2",
                &[&id.0.to_string()],
            ),
            Err(StoreError::SessionExpired) => Ok(()),
            Err(error) => Err(error),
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

impl<C: Clock, G: Send + Sync + 'static, D: Driver> CatalogStore for Store<C, G, D> {
    async fn catalog(&self, tenant: TenantId, d: Deadline) -> Result<Arc<Catalog>> {
        let catalogs = self.catalogs.clone();
        self.read_db(tenant, d, move |db| catalogs.current(db, tenant))
            .await
    }
}

impl<C: Clock, G: Send + Sync + 'static, D: Driver> AccessReader for Store<C, G, D> {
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
