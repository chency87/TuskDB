//! Keep driver-specific types, parameter binding and transaction modes at the
//! connection boundary. Every driver runs the same statements on the same schema.

use std::time::Duration;

use super::pool::Stop;
use super::{Result, StoreError};

/// Why a driver call failed.
#[derive(Clone, Copy)]
pub enum Fault {
    /// A key or column constraint rejected a row, which validation should have caught.
    Constraint,
    /// Another writer held the lock for the whole wait. DuckDB's writers wait in the pool.
    #[cfg(any(feature = "sqlite", feature = "postgres"))]
    Busy,
    /// The statement was stopped, usually because its caller no longer waits.
    Interrupted,
    /// Anything else, such as a full disk or a lost connection.
    Other,
}

/// Log the cause, which the returned error does not carry. `cause` must not contain
/// row values, because they are tenant content.
pub fn report(driver: &str, fault: Fault, cause: &dyn std::fmt::Display) -> StoreError {
    match fault {
        Fault::Constraint => {
            tracing::error!(driver, %cause, "metadata constraint violated");
            StoreError::Constraint
        }
        #[cfg(any(feature = "sqlite", feature = "postgres"))]
        Fault::Busy => {
            tracing::debug!(driver, %cause, "metadata writer lock unavailable");
            StoreError::Unavailable
        }
        Fault::Interrupted => {
            tracing::debug!(driver, %cause, "metadata statement interrupted");
            StoreError::Unavailable
        }
        Fault::Other => {
            tracing::error!(driver, %cause, "metadata driver failed");
            StoreError::Unavailable
        }
    }
}

/// A stored value, or a commit that a service made, breaks a rule that earlier checks keep.
/// The caller only learns that something is wrong inside, so log where it was noticed.
#[track_caller]
pub fn broken() -> StoreError {
    let at = std::panic::Location::caller();
    tracing::error!(%at, "metadata breaks a rule");
    StoreError::Constraint
}

/// Statements of one tenant. `?1` is the tenant ID and `?N` binds `params[N - 2]`.
/// Every table a statement names is filtered or written with `tenant_id = ?1`, and
/// statements use only numbered placeholders. Each result row is one text column.
/// A number is selected as text, so sorting by it names the table, as in `ORDER BY c.seq`:
/// PostgreSQL takes a bare name for the selected text, in which 9 follows 10.
pub trait Sql {
    fn execute(&self, sql: &str, params: &[&str]) -> Result<()>;
    fn one(&self, sql: &str, params: &[&str]) -> Result<Option<String>>;
    fn query(&self, sql: &str, params: &[&str]) -> Result<Vec<String>>;
}

/// A driver connection. It binds `tenant` to `?1` and `params` to the placeholders
/// that follow. Statements are prepared once per connection and reused for the same text.
pub trait Bind {
    fn execute(&self, sql: &str, tenant: &str, params: &[&str]) -> Result<()>;
    fn one(&self, sql: &str, tenant: &str, params: &[&str]) -> Result<Option<String>>;
    fn query(&self, sql: &str, tenant: &str, params: &[&str]) -> Result<Vec<String>>;
}

/// Bind every statement to one tenant, and start none once the caller stopped waiting.
pub struct Scoped<'a> {
    pub db: &'a dyn Bind,
    pub tenant: &'a str,
    pub stop: &'a Stop,
}

impl Sql for Scoped<'_> {
    fn execute(&self, sql: &str, params: &[&str]) -> Result<()> {
        self.stop.check()?;
        self.db.execute(sql, self.tenant, params)
    }

    fn one(&self, sql: &str, params: &[&str]) -> Result<Option<String>> {
        self.stop.check()?;
        self.db.one(sql, self.tenant, params)
    }

    fn query(&self, sql: &str, params: &[&str]) -> Result<Vec<String>> {
        self.stop.check()?;
        self.db.query(sql, self.tenant, params)
    }
}

/// One database for all tenants, reached through pooled connections. Only the
/// connection setup and the transaction modes differ between drivers.
pub trait Driver: Bind + Sized + Send + 'static {
    const DIALECT: &'static str;
    /// Whether one writer at a time serves all tenants.
    const SINGLE_WRITER: bool;
    /// Whether calls wait on the network, so they must not run on an asynchronous
    /// worker thread. Local calls, such as a rollback on drop, run in place.
    const REMOTE: bool;
    /// What the store is opened with: a file path or connection settings.
    type Location: Send + 'static;
    /// The opened database that pooled connections attach to.
    type Source: Send + Sync + 'static;
    /// Open the database and create missing tables.
    fn prepare(location: Self::Location, writer_wait: Duration) -> Result<Self::Source>;
    /// Open another connection to the prepared database. Its writes wait up to
    /// `writer_wait` for the head lock.
    fn connect(source: &Self::Source, writer_wait: Duration) -> Result<Self>;
    /// Begin a transaction whose reads all see one committed state.
    fn begin_read(&mut self) -> Result<()>;
    /// Begin a write transaction that holds the tenant's head lock until it ends.
    /// A competing writer of the same tenant waits, or fails with Unavailable after
    /// the connection's `writer_wait`.
    fn begin_write(&mut self, tenant: &str) -> Result<()>;
    fn commit(&mut self) -> Result<()>;
    /// End the open transaction, if any.
    fn rollback(&mut self) -> Result<()>;
    /// Return a function that interrupts the statement running on this connection, from
    /// another thread. It does nothing if none is.
    fn interrupter(&self) -> impl Fn() + Send + 'static;
}

/// Tables and indexes, created only if missing. Every key leads with `tenant_id`.
pub(super) const SCHEMA: &str = include_str!("schema.sql");

// Enough for every fixed statement of a commit and the common reads.
pub(super) const STATEMENT_CACHE: usize = 64;

#[cfg(any(feature = "sqlite", feature = "duckdb"))]
macro_rules! bind {
    ($connection:ty, $driver:ident) => {
        impl Bind for $connection {
            fn execute(&self, sql: &str, tenant: &str, params: &[&str]) -> Result<()> {
                let values = std::iter::once(tenant).chain(params.iter().copied());
                self.prepare_cached(sql)
                    .and_then(|mut stmt| stmt.execute(::$driver::params_from_iter(values)))
                    .map(|_| ())
                    .map_err(failure)
            }

            fn one(&self, sql: &str, tenant: &str, params: &[&str]) -> Result<Option<String>> {
                let values = std::iter::once(tenant).chain(params.iter().copied());
                let mut stmt = self.prepare_cached(sql).map_err(failure)?;
                let mut rows = stmt
                    .query(::$driver::params_from_iter(values))
                    .map_err(failure)?;
                rows.next()
                    .map_err(failure)?
                    .map(|r| r.get(0).map_err(failure))
                    .transpose()
            }

            fn query(&self, sql: &str, tenant: &str, params: &[&str]) -> Result<Vec<String>> {
                let values = std::iter::once(tenant).chain(params.iter().copied());
                let mut stmt = self.prepare_cached(sql).map_err(failure)?;
                stmt.query_map(::$driver::params_from_iter(values), |row| row.get(0))
                    .map_err(failure)?
                    .collect::<std::result::Result<_, _>>()
                    .map_err(failure)
            }
        }
    };
}

/// SQLite metadata database in one file.
#[cfg(feature = "sqlite")]
pub mod sqlite {
    use std::path::PathBuf;
    use std::time::Duration;

    use rusqlite::{Connection, ErrorCode};

    use super::super::Store;
    use super::{Bind, Driver, Fault, Result, SCHEMA, STATEMENT_CACHE, report};
    use crate::traits::StoreError;

    /// Metadata of all tenants in one SQLite file.
    pub type SqliteStore<C> = Store<C, Connection>;

    bind!(Connection, rusqlite);

    fn failure(error: rusqlite::Error) -> StoreError {
        let fault = match error.sqlite_error_code() {
            Some(ErrorCode::ConstraintViolation) => Fault::Constraint,
            Some(ErrorCode::DatabaseBusy) => Fault::Busy,
            Some(ErrorCode::OperationInterrupted) => Fault::Interrupted,
            _ => Fault::Other,
        };
        report(<Connection as Driver>::DIALECT, fault, &error)
    }

    impl Driver for Connection {
        const DIALECT: &'static str = "sqlite";
        const SINGLE_WRITER: bool = true;
        const REMOTE: bool = false;
        type Location = PathBuf;
        type Source = PathBuf;

        fn prepare(path: PathBuf, writer_wait: Duration) -> Result<PathBuf> {
            let path = std::path::absolute(path)
                .map_err(|error| report(Self::DIALECT, Fault::Other, &error))?;
            let db = Self::connect(&path, writer_wait)?;
            // WAL lets readers see the last commit while a writer holds the lock.
            db.execute_batch(&format!(
                "PRAGMA journal_mode=WAL; BEGIN IMMEDIATE; {SCHEMA} COMMIT;"
            ))
            .map_err(failure)?;
            Ok(path)
        }

        fn connect(path: &PathBuf, writer_wait: Duration) -> Result<Self> {
            let db = Connection::open(path).map_err(failure)?;
            db.set_prepared_statement_cache_capacity(STATEMENT_CACHE);
            db.busy_timeout(writer_wait).map_err(failure)?;
            // Erased text must not stay in the free space of the file.
            db.execute_batch("PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;")
                .map_err(failure)?;
            Ok(db)
        }

        fn begin_read(&mut self) -> Result<()> {
            self.execute_batch("BEGIN").map_err(failure)
        }

        // SQLite has one write lock per file, so writers of all tenants serialize.
        fn begin_write(&mut self, _: &str) -> Result<()> {
            self.execute_batch("BEGIN IMMEDIATE").map_err(failure)
        }

        fn commit(&mut self) -> Result<()> {
            self.execute_batch("COMMIT").map_err(failure)
        }

        fn rollback(&mut self) -> Result<()> {
            if self.is_autocommit() {
                return Ok(());
            }
            self.execute_batch("ROLLBACK").map_err(failure)
        }

        fn interrupter(&self) -> impl Fn() + Send + 'static {
            let handle = self.get_interrupt_handle();
            move || handle.interrupt()
        }
    }
}

/// DuckDB metadata database in one file.
#[cfg(feature = "duckdb")]
pub mod duckdb {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    use super::super::Store;
    use super::{Bind, Driver, Fault, Result, SCHEMA, STATEMENT_CACHE, report};
    use crate::traits::StoreError;

    /// Metadata of all tenants in one DuckDB file.
    pub type DuckDbStore<C> = Store<C, Connection>;

    /// The database instance that owns the file.
    pub type Source = Mutex<::duckdb::Connection>;

    /// A pooled connection to the shared database instance.
    pub struct Connection {
        db: ::duckdb::Connection,
        open: bool,
    }

    impl Connection {
        fn batch(&self, sql: &str) -> Result<()> {
            self.db.execute_batch(sql).map_err(failure)
        }

        fn begin(&mut self) -> Result<()> {
            self.batch("BEGIN TRANSACTION")?;
            self.open = true;
            Ok(())
        }

        fn end(&mut self, sql: &str) -> Result<()> {
            let result = self.batch(sql);
            self.open = result.is_err();
            result
        }
    }

    bind!(::duckdb::Connection, duckdb);

    // The client reports no error class except in the message, which quotes row values.
    fn failure(error: ::duckdb::Error) -> StoreError {
        let message = error.to_string();
        let dialect = <Connection as Driver>::DIALECT;
        if message.starts_with("Constraint Error") {
            let cause = message.split('"').next().unwrap_or_default();
            report(dialect, Fault::Constraint, &cause)
        } else if message.starts_with("INTERRUPT Error") {
            report(dialect, Fault::Interrupted, &message)
        } else {
            report(dialect, Fault::Other, &message)
        }
    }

    impl Bind for Connection {
        fn execute(&self, sql: &str, tenant: &str, params: &[&str]) -> Result<()> {
            Bind::execute(&self.db, sql, tenant, params)
        }

        fn one(&self, sql: &str, tenant: &str, params: &[&str]) -> Result<Option<String>> {
            Bind::one(&self.db, sql, tenant, params)
        }

        fn query(&self, sql: &str, tenant: &str, params: &[&str]) -> Result<Vec<String>> {
            Bind::query(&self.db, sql, tenant, params)
        }
    }

    impl Driver for Connection {
        const DIALECT: &'static str = "duckdb";
        const SINGLE_WRITER: bool = true;
        const REMOTE: bool = false;
        type Location = PathBuf;
        type Source = Arc<Source>;

        fn prepare(path: PathBuf, _: Duration) -> Result<Arc<Source>> {
            let root = ::duckdb::Connection::open(path).map_err(failure)?;
            root.execute_batch(&format!(
                "SET enable_external_access=false; BEGIN TRANSACTION; {SCHEMA} COMMIT;"
            ))
            .map_err(failure)?;
            Ok(Arc::new(Mutex::new(root)))
        }

        fn connect(source: &Arc<Source>, _: Duration) -> Result<Self> {
            // Every connection must share the database instance that holds the file.
            let db = source
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .try_clone()
                .map_err(failure)?;
            db.set_prepared_statement_cache_capacity(STATEMENT_CACHE);
            Ok(Self { db, open: false })
        }

        fn begin_read(&mut self) -> Result<()> {
            self.begin()
        }

        fn begin_write(&mut self, _: &str) -> Result<()> {
            // Transactions are optimistic and report a conflict only at COMMIT. The pool
            // gives this driver one writer at a time, so there is none.
            self.begin()
        }

        fn commit(&mut self) -> Result<()> {
            self.end("COMMIT")
        }

        fn rollback(&mut self) -> Result<()> {
            if self.open {
                self.end("ROLLBACK")
            } else {
                Ok(())
            }
        }

        fn interrupter(&self) -> impl Fn() + Send + 'static {
            let handle = self.db.interrupt_handle();
            move || handle.interrupt()
        }
    }
}
