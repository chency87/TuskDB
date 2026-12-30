//! PostgreSQL driver for the shared metadata statements. Tables live in the first
//! schema of the connection's `search_path`. The synchronous client runs only on the
//! blocking pool.
//!
//! The `sslmode` of the settings decides about encryption. `disable` never encrypts.
//! `prefer`, the default, encrypts if the server can and takes any certificate, so it
//! protects against listening only. `require` also needs a certificate for the host's name
//! from an authority that the system, or the file in `SSL_CERT_FILE`, trusts.

mod tls;

use std::cell::{RefCell, RefMut};
use std::error::Error;
use std::time::Duration;

use bytes::BytesMut;
use hashlink::LruCache;
use postgres::config::SslMode;
use postgres::error::SqlState;
use postgres::fallible_iterator::FallibleIterator;
use postgres::types::{Format, IsNull, ToSql, Type, to_sql_checked};
use postgres::{Client, Config, Statement};
use tokio_postgres_rustls::MakeRustlsConnect;

use super::Store;
use super::driver::{Bind, Driver, Fault, SCHEMA, STATEMENT_CACHE, report};
use super::{Result, StoreError};

/// Metadata of all tenants in one PostgreSQL database.
pub type PostgresStore<C, G> = Store<C, G, Connection>;

/// The settings of the database, and what its connections are encrypted with.
pub struct Server {
    config: Config,
    tls: MakeRustlsConnect,
}

/// A pooled PostgreSQL session with its prepared statements.
pub struct Connection {
    // Always present until drop.
    client: RefCell<Option<Client>>,
    statements: RefCell<LruCache<String, Statement>>,
    writer_wait: Duration,
    // Cancelling a statement takes a connection of its own.
    tls: MakeRustlsConnect,
}

// Closing the client blocks on its connection, which must not happen on an
// asynchronous worker thread.
impl Drop for Connection {
    fn drop(&mut self) {
        let client = self.client.get_mut().take();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(move || drop(client));
        }
    }
}

// The detail of a database error quotes row values, so only its message is logged.
fn failure(error: postgres::Error) -> StoreError {
    let dialect = <Connection as Driver>::DIALECT;
    let Some(cause) = error.as_db_error() else {
        let cause = error.source().map(ToString::to_string).unwrap_or_default();
        return report(dialect, Fault::Other, &format_args!("{error}: {cause}"));
    };
    let fault = match cause.code() {
        code if code.code().starts_with("23") => Fault::Constraint,
        &SqlState::LOCK_NOT_AVAILABLE => Fault::Busy,
        &SqlState::QUERY_CANCELED => Fault::Interrupted,
        _ => Fault::Other,
    };
    report(dialect, fault, &cause.message())
}

// Send every parameter as text and let the server parse it as the type it inferred
// for the placeholder, such as BIGINT inside `CAST(?2 AS BIGINT)`.
#[derive(Debug)]
struct Text<'a>(&'a str);

impl ToSql for Text<'_> {
    fn to_sql(
        &self,
        _: &Type,
        out: &mut BytesMut,
    ) -> std::result::Result<IsNull, Box<dyn Error + Sync + Send>> {
        out.extend_from_slice(self.0.as_bytes());
        Ok(IsNull::No)
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }

    to_sql_checked!();
}

/// Rewrite the shared numbered placeholders `?N` as PostgreSQL's `$N`.
fn numbered(sql: &str) -> String {
    let mut quoted = false;
    sql.chars()
        .map(|c| {
            quoted ^= c == '\'';
            if c == '?' && !quoted { '$' } else { c }
        })
        .collect()
}

fn values<'a>(tenant: &'a str, params: &[&'a str]) -> Vec<Text<'a>> {
    std::iter::once(tenant)
        .chain(params.iter().copied())
        .map(Text)
        .collect()
}

impl Connection {
    fn client(&self) -> RefMut<'_, Client> {
        RefMut::map(self.client.borrow_mut(), |client| {
            client.as_mut().expect("the client is present until drop")
        })
    }

    fn statement(&self, sql: &str) -> Result<Statement> {
        if let Some(statement) = self.statements.borrow_mut().get(sql) {
            return Ok(statement.clone());
        }
        let statement = self.client().prepare(&numbered(sql)).map_err(failure)?;
        self.statements
            .borrow_mut()
            .insert(sql.to_owned(), statement.clone());
        Ok(statement)
    }

    /// Whether this session crosses a network without encryption.
    fn exposed(&self) -> Result<bool> {
        let sql = "SELECT inet_server_addr() IS NOT NULL AND NOT ssl
                   FROM pg_stat_ssl WHERE pid = pg_backend_pid()";
        let session = self.client().query_one(sql, &[]).map_err(failure)?;
        session.try_get(0).map_err(failure)
    }

    fn batch(&mut self, sql: &str) -> Result<()> {
        self.client().batch_execute(sql).map_err(failure)
    }
}

impl Bind for Connection {
    fn execute(&self, sql: &str, tenant: &str, params: &[&str]) -> Result<()> {
        let statement = self.statement(sql)?;
        self.client()
            .query_raw(&statement, values(tenant, params))
            .and_then(FallibleIterator::count)
            .map(|_| ())
            .map_err(failure)
    }

    fn one(&self, sql: &str, tenant: &str, params: &[&str]) -> Result<Option<String>> {
        let statement = self.statement(sql)?;
        let mut client = self.client();
        let mut rows = client
            .query_raw(&statement, values(tenant, params))
            .map_err(failure)?;
        rows.next()
            .map_err(failure)?
            .map(|row| row.try_get(0).map_err(failure))
            .transpose()
    }

    fn query(&self, sql: &str, tenant: &str, params: &[&str]) -> Result<Vec<String>> {
        let statement = self.statement(sql)?;
        self.client()
            .query_raw(&statement, values(tenant, params))
            .and_then(|rows| rows.map(|row| row.try_get(0)).collect())
            .map_err(failure)
    }
}

impl Driver for Connection {
    const DIALECT: &'static str = "postgres";
    const SINGLE_WRITER: bool = false;
    const REMOTE: bool = true;
    type Location = Config;
    type Source = Server;

    /// Pages and cursors compare text in byte order, so the database must use the C
    /// collation and UTF-8. Concurrent openers create the tables one at a time.
    fn prepare(config: Config, writer_wait: Duration) -> Result<Server> {
        let tls = tls::connector(config.get_ssl_mode())
            .map_err(|error| report(Self::DIALECT, Fault::Other, &error))?;
        let server = Server { config, tls };
        let mut db = Self::connect(&server, writer_wait)?;
        // With an ICU locale, which PostgreSQL 15 added, `datcollate` does not say the order.
        db.client()
            .query_opt(
                "SELECT 1 FROM pg_database d WHERE datname = current_database()
                 AND datcollate IN ('C', 'POSIX') AND encoding = pg_char_to_encoding('UTF8')
                 AND COALESCE(to_jsonb(d) ->> 'datlocprovider', 'c') <> 'i'",
                &[],
            )
            .map_err(failure)?
            .ok_or_else(|| {
                let cause = "the database must use the C collation, without ICU, and UTF-8";
                report(Self::DIALECT, Fault::Other, &cause)
            })?;
        // Two-key advisory locks never collide with the one-key tenant locks.
        db.batch(&format!(
            "BEGIN; SELECT pg_advisory_xact_lock(0, 0); {SCHEMA} COMMIT;"
        ))?;
        if server.config.get_ssl_mode() == SslMode::Prefer && db.exposed()? {
            tracing::warn!("PostgreSQL reports that its connections are not encrypted");
        }
        Ok(server)
    }

    /// Every statement is short and written to seek through an index. By its estimates
    /// PostgreSQL would sometimes read a whole table for each member of a selection, or
    /// compile a statement for longer than it runs.
    fn connect(server: &Server, writer_wait: Duration) -> Result<Self> {
        let tls = server.tls.clone();
        let mut client = server.config.connect(tls.clone()).map_err(failure)?;
        client
            .batch_execute("SET enable_seqscan = off; SET jit = off")
            .map_err(failure)?;
        Ok(Self {
            client: RefCell::new(Some(client)),
            statements: RefCell::new(LruCache::new(STATEMENT_CACHE)),
            writer_wait,
            tls,
        })
    }

    fn begin_read(&mut self) -> Result<()> {
        self.batch("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
    }

    // Once the lock is held, each statement has to see the last commit, whatever isolation
    // level the server uses by default.
    // Distinct tenants whose 64-bit hashes collide share a lock.
    fn begin_write(&mut self, tenant: &str) -> Result<()> {
        self.batch(&format!(
            "BEGIN ISOLATION LEVEL READ COMMITTED; SET LOCAL lock_timeout = {};",
            self.writer_wait.as_millis()
        ))?;
        self.execute(
            "SELECT pg_advisory_xact_lock(hashtextextended(?1, 0))",
            tenant,
            &[],
        )
    }

    fn commit(&mut self) -> Result<()> {
        self.batch("COMMIT")
    }

    fn rollback(&mut self) -> Result<()> {
        self.batch("ROLLBACK")
    }

    fn interrupter(&self) -> impl Fn() + Send + 'static {
        let token = self.client().cancel_token();
        let tls = self.tls.clone();
        move || {
            if let Err(error) = token.cancel_query(tls.clone()) {
                tracing::debug!(%error, "cannot reach PostgreSQL to interrupt a statement");
            }
        }
    }
}
