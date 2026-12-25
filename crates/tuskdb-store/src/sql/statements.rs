//! Point lookups shared by transactions and ordinary reads.

use serde::{Serialize, de::DeserializeOwned};
use tuskdb_common::model::{
    BlobKey, Caller, CommitId, CommitRef, CredentialId, PrincipalId, Seq, SessionId, TenantId,
};
use tuskdb_security::policy::Access;

use super::{BlobRecord, Result, Sql, StoreError};
use crate::model::{IdempotencyKey, SessionRow, StoredOutcome};

pub(super) fn json<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|_| StoreError::Constraint)
}

pub(super) fn decode<T: DeserializeOwned>(value: &str) -> Result<T> {
    serde_json::from_str(value).map_err(|_| StoreError::Constraint)
}

pub(super) fn get<T: DeserializeOwned>(
    db: &dyn Sql,
    sql: &str,
    params: &[&str],
) -> Result<Option<T>> {
    db.one(sql, params)?.map(|value| decode(&value)).transpose()
}

/// Parse a commit selected as `CAST(seq AS TEXT) || ':' || commit_id`.
pub(super) fn commit_ref(value: &str) -> Result<CommitRef> {
    let (seq, id) = value.split_once(':').ok_or(StoreError::Constraint)?;
    Ok(CommitRef {
        seq: Seq(seq.parse().map_err(|_| StoreError::Constraint)?),
        id: CommitId(id.parse().map_err(|_| StoreError::Constraint)?),
    })
}

pub(super) fn head(db: &dyn Sql) -> Result<Option<CommitRef>> {
    db.one(
        "SELECT CAST(seq AS TEXT) || ':' || commit_id FROM commits WHERE tenant_id = ?1
         ORDER BY seq DESC LIMIT 1",
        &[],
    )?
    .map(|value| commit_ref(&value))
    .transpose()
}

/// Every call starts from the caller's access, so a tenant that is not active is closed to
/// authentication, reads and commits alike. One statement finds the account and the one
/// credential, however many the account has.
pub(super) fn access(
    db: &dyn Sql,
    principal: PrincipalId,
    credential: Option<CredentialId>,
) -> Result<Option<Access>> {
    let credential = credential.map(|id| id.0.to_string()).unwrap_or_default();
    get(
        db,
        r#"SELECT '{"account":' || p.payload || ',"credential":'
                  || COALESCE(c.payload, 'null') || '}'
           FROM principals p
           LEFT JOIN credentials c ON c.tenant_id = ?1 AND c.credential_id = ?3
                AND c.principal_id = p.principal_id
           WHERE p.tenant_id = ?1 AND p.principal_id = ?2
           AND EXISTS (SELECT 1 FROM tenants t
                       WHERE t.tenant_id = ?4 AND t.managed_id = ?1 AND t.active = 'true')"#,
        &[
            &principal.0.to_string(),
            &credential,
            &TenantId::OPERATOR.0.to_string(),
        ],
    )
}

pub(super) fn prior(db: &dyn Sql, key: &IdempotencyKey) -> Result<Option<StoredOutcome>> {
    get(
        db,
        "SELECT payload FROM outcomes WHERE tenant_id = ?1 AND requester = ?2 AND request_key = ?3",
        &[&key.requester.0.to_string(), key.name.as_str()],
    )
}

pub(super) fn lease(db: &dyn Sql, caller: &Caller, id: SessionId) -> Result<SessionRow> {
    let row: SessionRow = get(
        db,
        "SELECT payload FROM sessions WHERE tenant_id = ?1 AND session_id = ?2",
        &[&id.0.to_string()],
    )?
    .ok_or(StoreError::SessionExpired)?;
    if row.tenant != caller.tenant
        || row.principal != caller.principal.id
        || row.credential != caller.credential
        || row.id != id
    {
        return Err(StoreError::Denied);
    }
    Ok(row)
}

pub(super) fn blob(db: &dyn Sql, key: BlobKey) -> Result<Option<BlobRecord>> {
    get(
        db,
        "SELECT payload FROM blobs WHERE tenant_id = ?1 AND digest = ?2",
        &[&hex::encode(key.sha256)],
    )
}

pub(super) fn save_blob(db: &dyn Sql, key: BlobKey, record: BlobRecord) -> Result<()> {
    db.execute(
        "INSERT INTO blobs (tenant_id, digest, payload) VALUES (?1, ?2, ?3)
         ON CONFLICT (tenant_id, digest) DO UPDATE SET payload = excluded.payload",
        &[&hex::encode(key.sha256), &json(&record)?],
    )
}
