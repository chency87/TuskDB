//! One database holds the metadata of every tenant. A request borrows a pooled
//! connection: a read runs in one read transaction, and a write holds the tenant's
//! head lock in a write transaction until it commits or rolls back.

mod catalog;
mod commit;
mod driver;
mod feed;
mod metadata;
mod pool;
#[cfg(feature = "postgres")]
pub mod postgres;
mod snapshot;
mod statements;
mod versions;

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use tuskdb_common::clock::Clock;
use tuskdb_common::model::{Deadline, TenantId};

use crate::model::{BlobRecord, BlobState, check_live};
use crate::traits::StoreError;

use catalog::Catalogs;
#[cfg(feature = "duckdb")]
pub use driver::duckdb;
#[cfg(feature = "sqlite")]
pub use driver::sqlite;
use driver::{Driver, Sql, broken};
use pool::{Lease, Pool, awaited};
use statements::{access, blob, decode, get, head, json, lease, prior, save_blob, typed};
use versions::{padded, row_key, save_version, scrub_version};

type Result<T> = std::result::Result<T, StoreError>;

/// Metadata of all tenants in one database, reached through a connection pool.
pub struct Store<C, G, D: Driver> {
    pool: Arc<Pool<D>>,
    catalogs: Arc<Catalogs>,
    clock: C,
    next_session: G,
}

impl<C, G, D: Driver> Store<C, G, D> {
    /// Open or create the database and retain the clock and session ID generator.
    ///
    /// # Arguments
    ///
    /// * `location` - The driver's database: a file path, or PostgreSQL settings.
    /// * `pool_size` - Connections open at once. Each request borrows one, and a
    ///   commit keeps its connection from `lock_head` until it commits or drops.
    ///   Writers use at most one connection on SQLite and DuckDB and all but one on
    ///   PostgreSQL, so waiting writers never block reads unless `pool_size` is 1.
    /// * `writer_wait` - How long a writer waits in this process, for the other writers of
    ///   its tenant and then for its turn, and after that for the head lock, before failing
    ///   with Unavailable, in whole milliseconds from 1 to `i32::MAX`; other values are
    ///   clamped. A request whose deadline passes first returns then, but its
    ///   connection stays borrowed until the wait ends.
    ///
    /// # Errors
    ///
    /// Returns Unavailable if the database cannot be opened or its tables created.
    pub async fn open(
        location: impl Into<D::Location>,
        clock: C,
        next_session: G,
        pool_size: NonZeroUsize,
        writer_wait: Duration,
    ) -> Result<Self> {
        // PostgreSQL reads 0 ms as no limit, and SQLite and PostgreSQL store an i32.
        let writer_wait = writer_wait.clamp(
            Duration::from_millis(1),
            Duration::from_millis(i32::MAX.unsigned_abs().into()),
        );
        let location = location.into();
        let source = blocking(move || D::prepare(location, writer_wait)).await?;
        Ok(Self {
            pool: Arc::new(Pool::new(source, pool_size.get(), writer_wait)),
            catalogs: Arc::default(),
            clock,
            next_session,
        })
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    // A panic is a fault to look into. Trying again, as after a shutdown, does not help.
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| match error.is_panic() {
            true => broken(),
            false => StoreError::Unavailable,
        })?
}

impl<C: Clock, G: Sync, D: Driver> Store<C, G, D> {
    // An absent tenant has no rows, so it reads as empty and nothing is created.
    async fn read_db<T: Send + 'static>(
        &self,
        id: TenantId,
        d: Deadline,
        work: impl FnOnce(&dyn Sql) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let mut lease = self.pool.lease(&self.clock, d).await?;
        awaited::<D, _>(&self.clock, d, move |stop| lease.read(id, stop, work)).await
    }

    async fn write_db<T: Send + 'static>(
        &self,
        id: TenantId,
        d: Deadline,
        work: impl FnOnce(&dyn Sql) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let writer = self.pool.lock(&self.clock, d, id).await?;
        publish(&self.clock, d, id, writer, work).await
    }
}

// Run validation in the writer's open transaction. The connection comes back with
// the result. A request that stops waiting drops it, which rolls the transaction back.
async fn with_writer<T: Send + 'static, D: Driver>(
    clock: &impl Clock,
    d: Deadline,
    tenant: TenantId,
    mut writer: Lease<D>,
    work: impl FnOnce(&dyn Sql) -> Result<T> + Send + 'static,
) -> Result<(Lease<D>, Result<T>)> {
    awaited::<D, _>(clock, d, move |stop| {
        let result = writer.run(tenant, stop, work);
        Ok((writer, result))
    })
    .await
}

async fn publish<T: Send + 'static, D: Driver>(
    clock: &impl Clock,
    d: Deadline,
    tenant: TenantId,
    mut writer: Lease<D>,
    work: impl FnOnce(&dyn Sql) -> Result<T> + Send + 'static,
) -> Result<T> {
    let budget = clock.clone();
    // Check again before COMMIT so a long validation rolls back on expiry.
    awaited::<D, _>(clock, d, move |stop| {
        let result = budget.check(d).map_err(StoreError::from).and_then(|()| {
            writer.run(tenant, stop, |db| {
                let result = work(db)?;
                budget.check(d)?;
                Ok(result)
            })
        });
        writer.finish(result)
    })
    .await
}

#[cfg(all(test, any(feature = "sqlite", feature = "duckdb")))]
mod tests {
    use std::path::PathBuf;
    use std::time::{Instant, SystemTime};

    use uuid::Uuid;

    use super::*;

    #[derive(Clone, Copy)]
    struct TestClock;

    impl Clock for TestClock {
        fn now(&self) -> Instant {
            Instant::now()
        }
        fn wall_time(&self) -> SystemTime {
            SystemTime::now()
        }
        async fn sleep_until(&self, deadline: Deadline) {
            tokio::time::sleep_until(deadline.0.into()).await;
        }
    }

    // Runs for minutes unless it is stopped.
    fn endless(db: &dyn Sql) -> Result<Option<String>> {
        db.one(
            "WITH RECURSIVE n(i) AS
                 (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000000000 AND ?1 <> '')
             SELECT CAST(COUNT(*) AS TEXT) FROM n",
            &[],
        )
    }

    /// The only connection comes back as soon as nobody waits for its statement.
    async fn abandoned_statements_stop<D: Driver<Location = PathBuf>>() {
        let dir = tempfile::tempdir().expect("test directory");
        let store = Store::<_, _, D>::open(
            dir.path().join("metadata"),
            TestClock,
            (),
            NonZeroUsize::MIN,
            Duration::from_secs(10),
        )
        .await
        .expect("open database");
        let id = TenantId(Uuid::from_u128(1));
        let after = |time| Deadline(Instant::now() + time);
        let (short, long) = (Duration::from_millis(100), Duration::from_secs(20));
        let served = async || {
            let read = store
                .read_db(id, after(long), |db| statements::head(db))
                .await;
            assert_eq!(read, Ok(None));
            let write = store.write_db(id, after(long), |db| statements::head(db));
            assert_eq!(write.await, Ok(None));
        };

        let read = store.read_db(id, after(short), endless).await;
        assert!(matches!(read, Err(StoreError::Timeout(_))), "{read:?}");
        served().await;
        let write = store.write_db(id, after(short), endless).await;
        assert!(matches!(write, Err(StoreError::Timeout(_))), "{write:?}");
        served().await;
        // A caller can also leave before its deadline.
        let read = store.read_db(id, after(HOUR), endless);
        assert!(tokio::time::timeout(short, read).await.is_err());
        served().await;
    }

    const HOUR: Duration = Duration::from_secs(3_600);

    /// A fault in a statement's own code is not reported as a busy database, which would
    /// make callers try again for ever. The connection serves the next request.
    async fn a_panic_is_an_internal_error<D: Driver<Location = PathBuf>>() {
        let dir = tempfile::tempdir().expect("test directory");
        let path = dir.path().join("metadata");
        let wait = Duration::from_secs(10);
        let store = Store::<_, _, D>::open(path, TestClock, (), NonZeroUsize::MIN, wait);
        let store = store.await.expect("open database");
        let (id, d) = (
            TenantId(Uuid::from_u128(1)),
            Deadline(Instant::now() + HOUR),
        );
        let failed = store.read_db(id, d, |_| -> Result<()> { panic!("test") });
        assert_eq!(failed.await, Err(StoreError::Constraint));
        let failed = store.write_db(id, d, |_| -> Result<()> { panic!("test") });
        assert_eq!(failed.await, Err(StoreError::Constraint));
        assert_eq!(
            store.write_db(id, d, |db| statements::head(db)).await,
            Ok(None)
        );
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_stops_abandoned_statements() {
        abandoned_statements_stop::<rusqlite::Connection>().await;
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_reports_a_panic() {
        a_panic_is_an_internal_error::<rusqlite::Connection>().await;
    }

    #[cfg(feature = "duckdb")]
    #[tokio::test]
    async fn duckdb_stops_abandoned_statements() {
        abandoned_statements_stop::<duckdb::Connection>().await;
    }

    #[cfg(feature = "duckdb")]
    #[tokio::test]
    async fn duckdb_reports_a_panic() {
        a_panic_is_an_internal_error::<duckdb::Connection>().await;
    }
}
