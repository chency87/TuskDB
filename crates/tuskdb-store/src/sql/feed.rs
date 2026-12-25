//! Events can expire independently of the immutable commit IDs used for cursor checks.

use tuskdb_common::clock::Clock;
use tuskdb_common::model::{CommitId, CommitRef, Deadline, PrincipalId, Seq, TenantId};

use crate::feed::{ChangeEvent, ConsumerName, CursorStore, FeedError, OutboxReader};
use crate::traits::StoreError;

use super::{Driver, Sql, Store, broken, decode, get, head, json};

fn feed_error(error: StoreError) -> FeedError {
    match error {
        StoreError::Timeout(timeout) => FeedError::Timeout(timeout),
        StoreError::Unavailable => FeedError::Unavailable,
        _ => FeedError::Broken,
    }
}

fn oldest(db: &dyn Sql) -> super::Result<Seq> {
    if let Some(seq) = get(
        db,
        "SELECT CAST(seq AS TEXT) FROM outbox o WHERE tenant_id = ?1 ORDER BY o.seq LIMIT 1",
        &[],
    )? {
        return Ok(seq);
    }
    Ok(Seq(head(db)?.map_or(1, |at| at.seq.0.saturating_add(1))))
}

fn commit_id(db: &dyn Sql, seq: Seq) -> super::Result<Option<CommitId>> {
    let Ok(position) = i64::try_from(seq.0) else {
        return Ok(None);
    };
    db.one(
        "SELECT commit_id FROM commits WHERE tenant_id = ?1 AND seq = CAST(?2 AS BIGINT)",
        &[&position.to_string()],
    )?
    .map(|id| id.parse().map(CommitId).map_err(|_| broken()))
    .transpose()
}

impl<C: Clock, G: Send + Sync + 'static, D: Driver> OutboxReader for Store<C, G, D> {
    async fn read(
        &self,
        tenant: TenantId,
        from: Seq,
        max: usize,
        d: Deadline,
    ) -> Result<Vec<ChangeEvent>, FeedError> {
        self.read_db(tenant, d, move |db| {
            // Check retention and fetch the page on the same connection, excluding a
            // concurrent prune between the check and the range scan.
            let oldest = oldest(db)?;
            if from < oldest {
                return Ok(Err(FeedError::Truncated { oldest }));
            }
            let Ok(start) = i64::try_from(from.0) else {
                return Ok(Ok(Vec::new()));
            };
            let limit = i64::try_from(max).unwrap_or(i64::MAX);
            let events = db.query(
                "SELECT payload FROM outbox WHERE tenant_id = ?1 AND seq >= CAST(?2 AS BIGINT)
                 ORDER BY seq LIMIT CAST(?3 AS BIGINT)",
                &[&start.to_string(), &limit.to_string()],
            )?;
            let page = events
                .into_iter()
                .map(|e| decode(&e))
                .collect::<super::Result<_>>()?;
            Ok(Ok(page))
        })
        .await
        .map_err(feed_error)?
    }

    async fn commit_id(
        &self,
        tenant: TenantId,
        seq: Seq,
        d: Deadline,
    ) -> Result<Option<CommitId>, FeedError> {
        self.read_db(tenant, d, move |db| commit_id(db, seq))
            .await
            .map_err(feed_error)
    }

    async fn oldest_retained(&self, tenant: TenantId, d: Deadline) -> Result<Seq, FeedError> {
        self.read_db(tenant, d, oldest).await.map_err(feed_error)
    }

    async fn prune(&self, tenant: TenantId, before: Seq, d: Deadline) -> Result<(), FeedError> {
        self.write_db(tenant, d, move |db| {
            if let Ok(boundary) = i64::try_from(before.0) {
                db.execute(
                    "DELETE FROM outbox WHERE tenant_id = ?1 AND seq < CAST(?2 AS BIGINT)",
                    &[&boundary.to_string()],
                )
            } else {
                db.execute("DELETE FROM outbox WHERE tenant_id = ?1", &[])
            }
        })
        .await
        .map_err(feed_error)
    }
}

fn cursor(db: &dyn Sql, principal: &str, consumer: &str) -> super::Result<Option<CommitRef>> {
    get(
        db,
        "SELECT payload FROM cursors WHERE tenant_id = ?1 AND principal = ?2 AND consumer = ?3",
        &[principal, consumer],
    )
}

impl<C: Clock, G: Send + Sync + 'static, D: Driver> CursorStore for Store<C, G, D> {
    async fn get(
        &self,
        tenant: TenantId,
        principal: PrincipalId,
        consumer: &ConsumerName,
        d: Deadline,
    ) -> super::Result<Option<CommitRef>> {
        let consumer = consumer.clone();
        self.read_db(tenant, d, move |db| {
            cursor(db, &principal.0.to_string(), consumer.0.as_str())
        })
        .await
    }

    async fn acknowledge(
        &self,
        tenant: TenantId,
        principal: PrincipalId,
        consumer: &ConsumerName,
        at: CommitRef,
        d: Deadline,
    ) -> Result<CommitRef, FeedError> {
        let consumer = consumer.clone();
        self.write_db(tenant, d, move |db| {
            if commit_id(db, at.seq)? != Some(at.id) {
                return Ok(Err(FeedError::Truncated {
                    oldest: oldest(db)?,
                }));
            }
            let principal = principal.0.to_string();
            let name = consumer.0.as_str();
            if let Some(current) = cursor(db, &principal, name)?
                && current.seq >= at.seq
            {
                return Ok(Ok(current));
            }
            db.execute(
                "INSERT INTO cursors (tenant_id, principal, consumer, payload) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (tenant_id, principal, consumer)
                 DO UPDATE SET payload = excluded.payload",
                &[&principal, name, &json(&at)?],
            )?;
            Ok(Ok(at))
        })
        .await
        .map_err(feed_error)?
    }
}
