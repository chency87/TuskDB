//! The tenant's head lock serializes validation and publication. Validation reads run
//! in the write transaction that holds the lock. Staged rows stay in memory until
//! commit, so a dropped transaction only rolls back the lock.

mod batch;

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    BlobKey, Caller, ConflictKey, CredentialId, Deadline, EntryId, Name, PrincipalId, RelationType,
    RepresentationId, Seq, SessionId, TenantId,
};
use tuskdb_security::policy::Access;

use crate::feed::ChangeEvent;
use crate::model::{
    Catalog, CatalogVersion, Citation, CommitRecord, IdempotencyKey, Relation, Representation,
    Revision, Row, RowChange, RowKey, SessionRow, StoredOutcome, Tenant, VersionedRow,
};
use crate::traits::{CommitTx, StoreError};

use self::batch::Batch;
use super::versions::{CITATION, REVISION};
use super::{
    BlobState, Driver, Lease, Pool, Result, Sql, access, blob, broken, check_live, decode, get,
    head, json, lease, prior, publish, row_key, typed, with_writer,
};

enum Stage {
    Started,
    Locked(Seq),
    Recorded(CommitRecord),
    Written(CommitRecord, Batch),
    Appended(CommitRecord, Batch, ChangeEvent),
    Ready(CommitRecord, Batch, ChangeEvent),
    Noop(StoredOutcome),
    Failed,
}

/// A change of a commit. What another table keeps for good is only named.
#[derive(Serialize, Deserialize)]
enum StoredChange {
    /// The new version of a row. Its change has an empty payload, and a read fills this in.
    Version(VersionedRow),
    Catalog(CatalogVersion),
    Other(RowChange),
}

/// One serialized metadata write, owned until atomic publication or drop.
pub struct Transaction<C, D: Driver> {
    clock: C,
    tenant: TenantId,
    pool: Arc<Pool<D>>,
    deadline: Deadline,
    writer: Option<Lease<D>>,
    session: Option<SessionRow>,
    reserved: HashSet<BlobKey>,
    stage: Stage,
}

impl<C: Clock, D: Driver> Transaction<C, D> {
    pub(super) fn new(clock: C, tenant: TenantId, pool: Arc<Pool<D>>, deadline: Deadline) -> Self {
        Self {
            clock,
            tenant,
            pool,
            deadline,
            writer: None,
            session: None,
            reserved: HashSet::new(),
            stage: Stage::Started,
        }
    }

    fn locked(&self) -> Result<Seq> {
        self.clock.check(self.deadline)?;
        match self.stage {
            Stage::Locked(seq) => Ok(seq),
            _ => Err(broken()),
        }
    }

    async fn read<T: Send + 'static>(
        &mut self,
        read: impl FnOnce(&dyn Sql) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.locked()?;
        self.validate(read).await
    }

    // After a timeout the connection is gone, its transaction rolls back and every
    // later step fails.
    async fn validate<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&dyn Sql) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let writer = self.writer.take().ok_or_else(|| broken())?;
        let (writer, result) =
            with_writer(&self.clock, self.deadline, self.tenant, writer, work).await?;
        self.writer = Some(writer);
        result
    }
}

fn ensure_fresh(db: &dyn Sql, key: &IdempotencyKey) -> Result<()> {
    if db
        .one(
            "SELECT request_key FROM outcomes
             WHERE tenant_id = ?1 AND requester = ?2 AND request_key = ?3",
            &[&key.requester.0.to_string(), key.name.as_str()],
        )?
        .is_some()
    {
        return Err(StoreError::DuplicateRequest);
    }
    Ok(())
}

fn current(db: &dyn Sql, key: &RowKey) -> Result<Option<VersionedRow>> {
    db.one(
        "SELECT payload FROM versions WHERE tenant_id = ?1 AND row_key = ?2
         ORDER BY seq DESC LIMIT 1",
        &[&row_key(key)],
    )?
    .filter(|row| !row.is_empty())
    .map(|row| decode(&row))
    .transpose()
}

pub(super) fn citations(db: &dyn Sql, entry: EntryId) -> Result<Vec<Citation>> {
    // Citation keys start with the entry and a delimiter, so one key range holds them all.
    let entry = entry.0;
    db.query(
        "SELECT c.payload FROM live_citations l
         JOIN versions c ON c.tenant_id = ?1 AND c.row_key = l.row_key AND c.seq = l.seq
         WHERE l.tenant_id = ?1 AND l.row_key > ?2 AND l.row_key < ?3
         ORDER BY l.row_key",
        &[
            &format!("{CITATION}{entry}!"),
            &format!("{CITATION}{entry}\""),
        ],
    )?
    .iter()
    .map(|payload| typed(payload, Row::as_citation))
    .collect()
}

pub(super) fn latest_revision(db: &dyn Sql, source: EntryId) -> Result<Option<Revision>> {
    // Numbers are padded, so the last key of the source's range is its newest revision.
    let source = source.0;
    let payload = db.one(
        "SELECT payload FROM versions WHERE tenant_id = ?1 AND row_key > ?2 AND row_key < ?3
         ORDER BY row_key DESC LIMIT 1",
        &[
            &format!("{REVISION}{source}"),
            &format!("{REVISION}{source}~"),
        ],
    )?;
    payload.map(|row| typed(&row, Row::as_revision)).transpose()
}

pub(super) fn representation(db: &dyn Sql, id: RepresentationId) -> Result<Option<Representation>> {
    let payload = db.one(
        "SELECT payload FROM versions
         WHERE tenant_id = ?1 AND representation_id = ?2 AND category = 'representation' LIMIT 1",
        &[&id.0.to_string()],
    )?;
    payload
        .map(|row| typed(&row, Row::as_representation))
        .transpose()
}

pub(super) fn relation_between(
    db: &dyn Sql,
    kind: &RelationType,
    from: EntryId,
    to: EntryId,
) -> Result<Option<Relation>> {
    let payload = db.one(
        "SELECT r.payload FROM versions r
         WHERE r.tenant_id = ?1 AND r.target_id = ?2 AND r.category = 'relation'
         AND r.kind = ?3 AND r.source_id = ?4 AND r.payload <> ''
         AND r.seq = (SELECT h.seq FROM versions h
                      WHERE h.tenant_id = ?1 AND h.row_key = r.row_key
                      ORDER BY h.seq DESC LIMIT 1)
         LIMIT 1",
        &[&to.0.to_string(), kind.0.as_str(), &from.0.to_string()],
    )?;
    payload.map(|row| typed(&row, Row::as_relation)).transpose()
}

fn is_erased(db: &dyn Sql, id: EntryId) -> Result<bool> {
    let row = db.one(
        "SELECT entry_id FROM erased WHERE tenant_id = ?1 AND entry_id = ?2",
        &[&id.0.to_string()],
    )?;
    Ok(row.is_some())
}

fn owner(db: &dyn Sql, name: &Name) -> Result<Option<EntryId>> {
    db.one(
        "SELECT owner FROM live_names WHERE tenant_id = ?1 AND name = ?2",
        &[name.as_str()],
    )?
    .map(|id| id.parse().map(EntryId).map_err(|_| broken()))
    .transpose()
}

fn image(db: &dyn Sql, version: CatalogVersion) -> Result<Arc<Catalog>> {
    get(
        db,
        "SELECT payload FROM catalogs WHERE tenant_id = ?1 AND revision = CAST(?2 AS BIGINT)",
        &[&version.0.to_string()],
    )?
    .ok_or_else(|| broken())
}

fn revision(db: &dyn Sql) -> Result<CatalogVersion> {
    Ok(get(
        db,
        "SELECT CAST(revision AS TEXT) FROM catalogs c WHERE tenant_id = ?1
         ORDER BY c.revision DESC LIMIT 1",
        &[],
    )?
    .unwrap_or_default())
}

/// Newest sequence after `base` that the caller's snapshot did not contain. At most
/// `seen_own.len()` rows can be skipped, so the scan is bounded by the snapshot size.
fn unseen(db: &dyn Sql, sql: &str, params: [&str; 2], seen_own: &[Seq]) -> Result<Option<Seq>> {
    let limit = i64::try_from(seen_own.len().saturating_add(1)).unwrap_or(i64::MAX);
    let [key, base] = params;
    let rows = db.query(sql, &[key, base, &limit.to_string()])?;
    for row in rows {
        let seq = Seq(row.parse().map_err(|_| broken())?);
        if !seen_own.contains(&seq) {
            return Ok(Some(seq));
        }
    }
    Ok(None)
}

// Own commits a writer has read are ascending positions after its base, up to the head.
fn own_after(base: Seq, seen_own: &[Seq], head: Seq) -> bool {
    seen_own.first().is_none_or(|first| *first > base)
        && seen_own.last().is_none_or(|last| *last <= head)
        && seen_own.windows(2).all(|pair| pair[0] < pair[1])
}

fn latest(db: &dyn Sql, key: &ConflictKey, base: Seq, seen_own: &[Seq]) -> Result<Option<Seq>> {
    let threshold = base.0.to_string();
    let direct = unseen(
        db,
        "SELECT CAST(seq AS TEXT) FROM conflicts c
         WHERE tenant_id = ?1 AND conflict_key = ?2 AND seq > CAST(?3 AS BIGINT)
         ORDER BY c.seq DESC LIMIT CAST(?4 AS BIGINT)",
        [&json(key)?, &threshold],
        seen_own,
    )?;
    let ConflictKey::Block(id, _) = key else {
        return Ok(direct);
    };
    // A body or map replacement also conflicts with citations to any of its blocks.
    let replacement = unseen(
        db,
        "SELECT CAST(seq AS TEXT) FROM replacements c
         WHERE tenant_id = ?1 AND entry_id = ?2 AND seq > CAST(?3 AS BIGINT)
         ORDER BY c.seq DESC LIMIT CAST(?4 AS BIGINT)",
        [&id.0.to_string(), &threshold],
        seen_own,
    )?;
    Ok(direct.max(replacement))
}

impl<C: Clock, D: Driver> CommitTx for Transaction<C, D> {
    async fn lock_head(&mut self) -> Result<Seq> {
        if !matches!(self.stage, Stage::Started) {
            return Err(broken());
        }
        self.writer = Some(
            self.pool
                .lock(&self.clock, self.deadline, self.tenant)
                .await?,
        );
        let seq = self.validate(head).await?.map_or(Seq(0), |at| at.seq);
        self.stage = Stage::Locked(seq);
        Ok(seq)
    }

    async fn prior_outcome(&mut self, key: &IdempotencyKey) -> Result<Option<StoredOutcome>> {
        let key = key.clone();
        self.read(move |db| prior(db, &key)).await
    }

    async fn record_noop(&mut self, outcome: &StoredOutcome) -> Result<()> {
        if outcome.commit.is_some() {
            return Err(broken());
        }
        let key = outcome.key.clone();
        self.read(move |db| ensure_fresh(db, &key)).await?;
        self.stage = Stage::Noop(outcome.clone());
        Ok(())
    }

    async fn lock_session(&mut self, caller: &Caller, id: SessionId) -> Result<SessionRow> {
        if self.session.is_some() {
            return Err(broken());
        }
        if caller.tenant != self.tenant {
            return Err(StoreError::Denied);
        }
        let caller = caller.clone();
        let row = self.read(move |db| lease(db, &caller, id)).await?;
        check_live(&row, self.clock.wall_time())?;
        self.session = Some(row.clone());
        Ok(row)
    }

    async fn changed_after(
        &mut self,
        keys: &[ConflictKey],
        base: Seq,
        seen_own: &[Seq],
    ) -> Result<Vec<(ConflictKey, Seq)>> {
        if base >= self.locked()? {
            return Ok(Vec::new());
        }
        let keys = keys.to_vec();
        let seen_own = seen_own.to_vec();
        self.read(move |db| {
            let mut result = Vec::with_capacity(keys.len());
            for key in keys {
                if let Some(seq) = latest(db, &key, base, &seen_own)? {
                    result.push((key, seq));
                }
            }
            Ok(result)
        })
        .await
    }

    async fn current(&mut self, keys: &[RowKey]) -> Result<Vec<VersionedRow>> {
        let keys = keys.to_vec();
        self.read(move |db| {
            keys.iter()
                .filter_map(|key| current(db, key).transpose())
                .collect()
        })
        .await
    }

    async fn citations(&mut self, entry: EntryId) -> Result<Vec<Citation>> {
        self.read(move |db| citations(db, entry)).await
    }

    async fn latest_revisions(&mut self, sources: &[EntryId]) -> Result<Vec<Revision>> {
        let sources = sources.to_vec();
        self.read(move |db| {
            sources
                .into_iter()
                .filter_map(|source| latest_revision(db, source).transpose())
                .collect()
        })
        .await
    }

    async fn relation_between(
        &mut self,
        kind: &RelationType,
        from: EntryId,
        to: EntryId,
    ) -> Result<Option<Relation>> {
        let kind = kind.clone();
        self.read(move |db| relation_between(db, &kind, from, to))
            .await
    }

    async fn erased(&mut self, entries: &[EntryId]) -> Result<Vec<EntryId>> {
        let entries = entries.to_vec();
        self.read(move |db| {
            let mut erased = Vec::new();
            for id in entries {
                if is_erased(db, id)? {
                    erased.push(id);
                }
            }
            Ok(erased)
        })
        .await
    }

    async fn name_owner(&mut self, name: &Name) -> Result<Option<EntryId>> {
        let name = name.clone();
        self.read(move |db| owner(db, &name)).await
    }

    async fn changes_of(&mut self, seq: Seq) -> Result<Vec<RowChange>> {
        // The head is gap-free. An empty batch is distinct from a missing commit.
        if seq > self.locked()? || seq == Seq(0) {
            return Err(StoreError::NotFound);
        }
        self.read(move |db| {
            db.query(
                r#"SELECT CASE WHEN x.payload = '' THEN '{"Version":' || v.payload || '}'
                               ELSE x.payload END
                   FROM row_changes x LEFT JOIN versions v
                     ON v.tenant_id = ?1 AND v.row_key = x.row_key AND v.seq = x.seq
                   WHERE x.tenant_id = ?1 AND x.seq = CAST(?2 AS BIGINT)
                   ORDER BY x.ordinal"#,
                &[&seq.0.to_string()],
            )?
            .iter()
            .map(|change| match decode(change)? {
                StoredChange::Version(version) => Ok(RowChange::Put(version.row)),
                StoredChange::Catalog(version) => image(db, version).map(RowChange::Catalog),
                StoredChange::Other(change) => Ok(change),
            })
            .collect()
        })
        .await
    }

    async fn record_of(&mut self, seq: Seq) -> Result<CommitRecord> {
        let position = i64::try_from(seq.0).map_err(|_| StoreError::NotFound)?;
        self.read(move |db| {
            let record = get(
                db,
                "SELECT payload FROM commits WHERE tenant_id = ?1 AND seq = CAST(?2 AS BIGINT)",
                &[&position.to_string()],
            )?;
            record.ok_or(StoreError::NotFound)
        })
        .await
    }

    async fn access(
        &mut self,
        principal: PrincipalId,
        credential: Option<CredentialId>,
    ) -> Result<Option<Access>> {
        self.read(move |db| access(db, principal, credential)).await
    }

    async fn listed(&mut self) -> Result<Option<Tenant>> {
        self.read(move |db| {
            get(
                db,
                "SELECT payload FROM tenants WHERE tenant_id = ?2 AND managed_id = ?1",
                &[&TenantId::OPERATOR.0.to_string()],
            )
        })
        .await
    }

    async fn tenant(&mut self, id: TenantId) -> Result<Option<Tenant>> {
        self.read(move |db| {
            get(
                db,
                "SELECT payload FROM tenants WHERE tenant_id = ?1 AND managed_id = ?2",
                &[&id.0.to_string()],
            )
        })
        .await
    }

    async fn tenant_named(&mut self, name: &Name) -> Result<Option<TenantId>> {
        let name = name.clone();
        self.read(move |db| {
            db.one(
                "SELECT managed_id FROM tenants WHERE tenant_id = ?1 AND name = ?2",
                &[name.as_str()],
            )?
            .map(|id| id.parse().map(TenantId).map_err(|_| broken()))
            .transpose()
        })
        .await
    }

    async fn label_used(&mut self, label: &Name) -> Result<bool> {
        let label = label.clone();
        self.read(move |db| {
            let entry = db.one(
                "SELECT entry_id FROM entry_access WHERE tenant_id = ?1 AND label = ?2 LIMIT 1",
                &[label.as_str()],
            )?;
            Ok(entry.is_some())
        })
        .await
    }

    async fn catalog_version(&mut self) -> Result<CatalogVersion> {
        self.read(revision).await
    }

    async fn reserve_blobs(&mut self, keys: &[BlobKey]) -> Result<()> {
        let tenant = self.tenant;
        let addresses = keys.to_vec();
        self.read(move |db| {
            for key in addresses {
                if key.tenant != tenant
                    || !blob(db, key)?.is_some_and(|record| {
                        matches!(
                            record.state,
                            BlobState::Pending(_) | BlobState::Referenced(_)
                        )
                    })
                {
                    return Err(StoreError::MissingBlob);
                }
            }
            Ok(())
        })
        .await?;
        self.reserved.extend(keys);
        Ok(())
    }

    async fn put_commit(&mut self, record: &CommitRecord) -> Result<()> {
        let head = self.locked()?;
        let at = record.outcome.commit.ok_or_else(|| broken())?;
        if head.0.checked_add(1) != Some(at.seq.0)
            || record.base > head
            || !own_after(record.base, &record.seen_own, head)
            || (record.session.is_none() && !record.seen_own.is_empty())
            || self.session.as_ref().map(|row| row.id) != record.session
            || self.session.as_ref().is_some_and(|row| {
                row.base != record.base
                    || row.principal != record.principal
                    || row.credential != record.credential
            })
        {
            return Err(broken());
        }
        let catalog = record.catalog;
        let key = record.outcome.key.clone();
        self.read(move |db| {
            if catalog != revision(db)?
                || db
                    .one(
                        "SELECT commit_id FROM commits WHERE tenant_id = ?1 AND commit_id = ?2",
                        &[&at.id.0.to_string()],
                    )?
                    .is_some()
            {
                return Err(broken());
            }
            ensure_fresh(db, &key)
        })
        .await?;
        self.stage = Stage::Recorded(record.clone());
        Ok(())
    }

    async fn write(&mut self, seq: Seq, changes: &[RowChange]) -> Result<()> {
        let Stage::Recorded(record) = std::mem::replace(&mut self.stage, Stage::Failed) else {
            return Err(broken());
        };
        if record.outcome.commit.map(|at| at.seq) != Some(seq) {
            return Err(broken());
        }
        let changes = changes.to_vec();
        let reserved = std::mem::take(&mut self.reserved);
        self.stage = self
            .validate(move |db| {
                let batch = Batch::prepare(db, &record, changes, &reserved)?;
                Ok(Stage::Written(record, batch))
            })
            .await?;
        Ok(())
    }

    async fn append_outbox(&mut self, event: &ChangeEvent) -> Result<()> {
        self.clock.check(self.deadline)?;
        let Stage::Written(record, batch) = std::mem::replace(&mut self.stage, Stage::Failed)
        else {
            return Err(broken());
        };
        if event.tenant != self.tenant || Some(event.at) != record.outcome.commit {
            return Err(broken());
        }
        self.stage = Stage::Appended(record, batch, event.clone());
        Ok(())
    }

    async fn advance_head(&mut self, seq: Seq) -> Result<()> {
        self.clock.check(self.deadline)?;
        let Stage::Appended(record, batch, event) =
            std::mem::replace(&mut self.stage, Stage::Failed)
        else {
            return Err(broken());
        };
        if event.at.seq != seq {
            return Err(broken());
        }
        self.stage = Stage::Ready(record, batch, event);
        Ok(())
    }

    async fn commit(self) -> Result<()> {
        let writer = self.writer.ok_or_else(|| broken())?;
        let clock = self.clock.clone();
        publish(&self.clock, self.deadline, self.tenant, writer, move |db| {
            if let Some(row) = self.session {
                check_live(&row, clock.wall_time())?;
            }
            let (key, seq, payload) = match self.stage {
                Stage::Noop(outcome) => {
                    let payload = json(&outcome)?;
                    (outcome.key, String::new(), payload)
                }
                Stage::Ready(record, batch, event) => {
                    batch.publish(db, &record, &event)?;
                    (
                        record.outcome.key,
                        event.at.seq.0.to_string(),
                        String::new(),
                    )
                }
                _ => return Err(broken()),
            };
            db.execute(
                "INSERT INTO outcomes (tenant_id, requester, request_key, seq, payload)
                 VALUES (?1, ?2, ?3, CAST(NULLIF(?4, '') AS BIGINT), ?5)",
                &[
                    &key.requester.0.to_string(),
                    key.name.as_str(),
                    &seq,
                    &payload,
                ],
            )
        })
        .await
    }
}
