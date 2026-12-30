//! Run the same contract on a fresh database per test and check recovery on new
//! connections. PostgreSQL tests read the server URL from `TUSKDB_TEST_POSTGRES_URL`,
//! also loaded from `.env`, and create and drop one database per test.
#![cfg(any(feature = "sqlite", feature = "duckdb", feature = "postgres"))]

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use futures_util::future::join_all;
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{
    BlobKey, CredentialId, Deadline, EntryId, PrincipalId, Seq, SessionId, TenantId,
};
use tuskdb_security::auth::{AccessReader, AuthError};
use tuskdb_store::conformance::metadata;
use tuskdb_store::feed::{FeedError, OutboxReader};
use tuskdb_store::model::{Catalog, RowKey};
use tuskdb_store::traits::{CatalogStore, CommitTx, MetadataStore, SnapshotStore, StoreError};
use uuid::Uuid;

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

// Enough for a held commit, a waiting competitor and a concurrent read.
const POOL: NonZeroUsize = NonZeroUsize::new(4).expect("positive pool size");
const WRITER_WAIT: Duration = Duration::from_secs(10);
const HOUR: Duration = Duration::from_secs(3600);

// Every table, for checking that reads write nothing.
const TABLES: [&str; 22] = [
    "commits",
    "outcomes",
    "outbox",
    "catalogs",
    "principals",
    "credentials",
    "tenants",
    "sessions",
    "blobs",
    "uploads",
    "cursors",
    "versions",
    "properties",
    "names",
    "live_names",
    "live_citations",
    "entry_access",
    "erased",
    "conflicts",
    "touches",
    "replacements",
    "row_changes",
];

fn session_ids() -> impl Fn() -> SessionId + Send + Sync + 'static {
    let next = AtomicU64::new(1);
    move || SessionId(Uuid::from_u128(next.fetch_add(1, Ordering::Relaxed).into()))
}

fn deadline() -> Deadline {
    Deadline(Instant::now() + Duration::from_secs(30))
}

/// Statements that make history the checked reads must not decode unreadable.
fn unreadable(statements: &[(&str, &str)]) -> String {
    let tenant = Uuid::from_u128(1);
    statements
        .iter()
        .map(|(table, filter)| {
            format!(
                "UPDATE {table} SET payload = 'invalid' WHERE tenant_id = '{tenant}' AND {filter};"
            )
        })
        .collect()
}

async fn verify_selective_reads(store: &impl metadata::Provider, tenant: TenantId) {
    let d = deadline();
    let head = store
        .applied_head(tenant, d)
        .await
        .expect("open")
        .expect("head");
    assert_eq!(head.seq, Seq(4));
    let events = store.read(tenant, Seq(3), 1, d).await.expect("one event");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].at.seq, Seq(3));
    assert_eq!(
        store.read(tenant, Seq(4), 1, d).await,
        Err(FeedError::Broken)
    );

    let mut tx = store.begin(tenant, d).await.expect("begin");
    assert_eq!(tx.lock_head().await, Ok(head.seq));
    let key = RowKey::Entry(EntryId(Uuid::from_u128(5)));
    let rows = tx.current(&[key]).await.expect("current version");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].at, head);
    assert_eq!(
        tx.changes_of(Seq(4)).await.expect("latest changes").len(),
        1
    );
    assert_eq!(tx.changes_of(Seq(2)).await, Err(StoreError::Constraint));
}

macro_rules! database_tests {
    ($provider:ident, $store:ident, $fixture:ty) => {
        mod $provider {
            use super::*;
            use tuskdb_store::$provider::$store;

            async fn open(
                fixture: &$fixture,
                pool: NonZeroUsize,
            ) -> $store<TestClock, impl Fn() -> SessionId + Send + Sync + 'static> {
                let location = fixture.location();
                $store::open(location, TestClock, session_ids(), pool, WRITER_WAIT)
                    .await
                    .expect("open database")
            }

            #[tokio::test]
            async fn waiting_writer_fails_after_the_configured_wait() {
                let fixture = <$fixture>::new();
                // Zero is raised to the shortest wait. PostgreSQL would never time out on it.
                for wait in [Duration::ZERO, Duration::from_millis(50)] {
                    let location = fixture.location();
                    let store = $store::open(location, TestClock, session_ids(), POOL, wait)
                        .await
                        .expect("open database");
                    let (tenant, d) = (TenantId(Uuid::from_u128(1)), deadline());
                    // On a busy machine even a free lock can take longer than such a wait.
                    let _holder = loop {
                        let mut holder = store.begin(tenant, d).await.expect("begin");
                        match holder.lock_head().await {
                            Err(StoreError::Unavailable) => {}
                            locked => {
                                assert_eq!(locked, Ok(Seq(0)));
                                break holder;
                            }
                        }
                    };

                    // Unavailable, not Timeout: the wait ends before the request's deadline.
                    let mut waiting = store.begin(tenant, d).await.expect("begin");
                    assert_eq!(waiting.lock_head().await, Err(StoreError::Unavailable));
                }
            }

            #[tokio::test]
            async fn metadata_conforms() {
                let fixture = <$fixture>::new();
                let db = open(&fixture, POOL).await;
                metadata::check(&db, &TestClock).await;
                drop(db);
                let db = open(&fixture, POOL).await;
                metadata::verify_scrubbed(&db, &TestClock).await;
            }

            #[tokio::test]
            async fn tenants_are_isolated() {
                let fixture = <$fixture>::new();
                metadata::check_tenants(&open(&fixture, POOL).await, &TestClock).await;
            }

            #[tokio::test]
            async fn lapsed_delete_claim_resumes_after_reopen() {
                let fixture = <$fixture>::new();
                let first = open(&fixture, POOL).await;
                let d = deadline();
                let key = BlobKey {
                    tenant: TenantId(Uuid::from_u128(19)),
                    sha256: [1; 32],
                };
                first
                    .hold_blobs(key.tenant, &[key], TestClock.wall_time(), d)
                    .await
                    .expect("pending record");
                // The first process stops holding a claim whose lease has lapsed.
                assert_eq!(first.claim_blob(key, Duration::ZERO, d).await, Ok(true));
                drop(first);
                let second = open(&fixture, POOL).await;
                assert_eq!(second.claim_blob(key, HOUR, d).await, Ok(true));
                assert_eq!(second.claim_blob(key, HOUR, d).await, Ok(false));
                assert_eq!(second.finish_delete(key, d).await, Ok(()));
            }

            #[tokio::test]
            async fn acknowledged_writes_survive_reopen() {
                let fixture = <$fixture>::new();
                let first = open(&fixture, POOL).await;
                let session = metadata::seed(&first, &TestClock).await;
                drop(first);
                let reopened = open(&fixture, POOL).await;
                metadata::verify_reopened(&reopened, &TestClock, session).await;
            }

            #[tokio::test]
            async fn reopen_and_point_reads_skip_unrelated_history() {
                let fixture = <$fixture>::new();
                let store = open(&fixture, POOL).await;
                metadata::seed(&store, &TestClock).await;
                drop(store);

                // Make decoding a superseded version or an event beyond the requested
                // page fail deterministically, without a timing or RAM threshold.
                fixture.execute(&unreadable(&[
                    ("commits", "seq = 1"),
                    ("versions", "seq = 2"),
                    ("row_changes", "seq = 2"),
                    ("outbox", "seq = 4"),
                ]));

                let reopened = open(&fixture, POOL).await;
                verify_selective_reads(&reopened, TenantId(Uuid::from_u128(1))).await;
            }

            #[tokio::test]
            async fn stored_rows_that_cannot_be_read_are_not_a_busy_database() {
                let fixture = <$fixture>::new();
                let store = open(&fixture, POOL).await;
                metadata::seed(&store, &TestClock).await;
                drop(store);
                fixture.execute(&unreadable(&[
                    ("principals", "1 = 1"),
                    ("outbox", "seq = 4"),
                ]));

                let (tenant, d) = (TenantId(Uuid::from_u128(1)), deadline());
                let store = open(&fixture, POOL).await;
                let author = PrincipalId(Uuid::from_u128(3));
                let credential = CredentialId(Uuid::from_u128(4));
                let access = store.access(tenant, author, credential, d).await;
                assert_eq!(access, Err(AuthError::Broken));
                let events = store.read(tenant, Seq(4), 1, d).await;
                assert_eq!(events, Err(FeedError::Broken));
            }

            #[tokio::test]
            async fn historical_reads_skip_unrelated_history() {
                let fixture = <$fixture>::new();
                let store = open(&fixture, POOL).await;
                let session = metadata::seed(&store, &TestClock).await;
                metadata::merge(&store, &TestClock).await;
                drop(store);

                // Leave only the versions and commits that the checked reads return. Access
                // comes from the reader's own row, never from the catalog.
                fixture.execute(&unreadable(&[
                    ("commits", "seq < 6"),
                    ("catalogs", "revision = 1"),
                    ("versions", "seq = 2"),
                ]));

                let reopened = open(&fixture, POOL).await;
                metadata::verify_merged(&reopened, &TestClock, session).await;
            }

            #[tokio::test]
            async fn dropped_commit_is_absent_after_cold_reopen() {
                let fixture = <$fixture>::new();
                let store = open(&fixture, POOL).await;
                let session = metadata::seed(&store, &TestClock).await;

                metadata::abandon(&store, &TestClock).await;
                drop(store);

                let reopened = open(&fixture, POOL).await;
                metadata::verify_reopened(&reopened, &TestClock, session).await;
            }

            #[tokio::test]
            async fn reading_an_unknown_tenant_writes_nothing() {
                let fixture = <$fixture>::new();
                let store = open(&fixture, POOL).await;
                let tenant = TenantId(Uuid::from_u128(77));
                let d = deadline();

                let head = store.applied_head(tenant, d).await;
                let catalog = store.catalog(tenant, d).await;
                let events = store.read(tenant, Seq(1), 1, d).await;
                drop(store);

                assert_eq!(head, Ok(None));
                assert_eq!(catalog, Ok(Arc::new(Catalog::default())));
                assert_eq!(events, Ok(vec![]));
                assert_eq!(fixture.rows(&TABLES), 0);
            }

            #[tokio::test]
            async fn waiting_writers_leave_connections_to_reads() {
                let fixture = <$fixture>::new();
                let store = Arc::new(open(&fixture, POOL).await);
                let (tenant, d) = (TenantId(Uuid::from_u128(1)), deadline());
                let mut holder = store.begin(tenant, d).await.expect("begin");
                assert_eq!(holder.lock_head().await, Ok(Seq(0)));
                let waiting = (0..2 * POOL.get())
                    .map(|_| {
                        let store = store.clone();
                        tokio::spawn(async move {
                            let mut tx = store.begin(tenant, d).await.expect("begin");
                            tx.lock_head().await
                        })
                    })
                    .collect::<Vec<_>>();
                // Every writer is in the queue before the read starts.
                tokio::time::sleep(Duration::from_millis(100)).await;

                let read = Deadline(Instant::now() + Duration::from_secs(2));
                assert_eq!(store.applied_head(tenant, read).await, Ok(None));
                assert!(waiting.iter().all(|writer| !writer.is_finished()));

                drop(holder);
                for writer in waiting {
                    assert_eq!(writer.await.expect("writer task"), Ok(Seq(0)));
                }
            }

            #[tokio::test]
            async fn constraint_violation_is_not_reported_as_unavailable() {
                let fixture = <$fixture>::new();
                let store = open(&fixture, POOL).await;
                metadata::seed(&store, &TestClock).await;
                drop(store);
                fixture.execute(&format!(
                    "INSERT INTO row_changes (tenant_id, seq, ordinal, row_key, payload)
                     VALUES ('{}', 5, 0, '', '')",
                    Uuid::from_u128(1)
                ));

                let store = open(&fixture, POOL).await;
                assert_eq!(
                    metadata::publish_next(&store, &TestClock).await,
                    Err(StoreError::Constraint)
                );
                let head = store
                    .applied_head(TenantId(Uuid::from_u128(1)), deadline())
                    .await
                    .expect("store still serves reads")
                    .expect("head");
                assert_eq!(head.seq, Seq(4));
            }

            #[tokio::test]
            async fn edits_that_keep_a_name_add_no_name_rows() {
                let fixture = <$fixture>::new();
                let store = open(&fixture, POOL).await;
                metadata::seed(&store, &TestClock).await;
                drop(store);

                // Commit 2 claims three names. Commit 3 releases two and claims one.
                // Commit 4 edits an entry without renaming it.
                assert_eq!(fixture.rows(&["names"]), 6);
            }

            #[tokio::test]
            async fn only_live_sessions_are_stored() {
                let fixture = <$fixture>::new();
                let store = open(&fixture, POOL).await;
                let kept = metadata::seed(&store, &TestClock).await;
                let (owner, d) = (metadata::caller(), deadline());
                let session = async |ttl| {
                    let opened = store.open_session(&owner, ttl, d).await;
                    opened.expect("open session").id
                };
                for _ in 0..12 {
                    // Removes nothing yet: each lasts longer than the loop.
                    session(Duration::from_secs(1)).await;
                }
                assert_eq!(fixture.rows(&["sessions"]), 13);
                tokio::time::sleep(Duration::from_millis(1100)).await;

                // Each call removes at most ten.
                session(HOUR).await;
                assert_eq!(fixture.rows(&["sessions"]), 4);
                let last = session(HOUR).await;
                assert_eq!(fixture.rows(&["sessions"]), 3);

                store.close_session(&owner, last, d).await.expect("close");
                assert_eq!(fixture.rows(&["sessions"]), 2);
                assert_eq!(store.close_session(&owner, last, d).await, Ok(()));
                assert!(store.session(&owner, kept, d).await.is_ok());
            }

            #[tokio::test]
            async fn requests_beyond_the_pool_size_wait_and_complete() {
                let fixture = <$fixture>::new();
                let store = open(&fixture, NonZeroUsize::new(2).expect("two")).await;
                let d = deadline();
                let key = |id| BlobKey {
                    tenant: TenantId(Uuid::from_u128(id)),
                    sha256: [1; 32],
                };
                let writes = (1..=8).map(async |id| {
                    let upload = [key(id)];
                    let until = TestClock.wall_time();
                    store.hold_blobs(key(id).tenant, &upload, until, d).await
                });
                let reads = (1..=8).map(|id| store.applied_head(key(id).tenant, d));
                let (writes, reads) = tokio::join!(join_all(writes), join_all(reads));
                assert!(writes.iter().all(Result::is_ok), "{writes:?}");
                assert!(reads.iter().all(|head| head == &Ok(None)), "{reads:?}");
                for id in 1..=8 {
                    assert_eq!(store.claim_blob(key(id), HOUR, d).await, Ok(true));
                }
            }
        }
    };
}

#[cfg(any(feature = "sqlite", feature = "duckdb"))]
macro_rules! file_fixture {
    ($name:ident, $file:literal, $connection:path) => {
        /// A temporary directory holding one database file.
        struct $name(tempfile::TempDir);

        impl $name {
            fn new() -> Self {
                Self(tempfile::tempdir().expect("test directory"))
            }

            fn location(&self) -> std::path::PathBuf {
                self.0.path().join($file)
            }

            // Open only after the store is dropped: DuckDB locks its file.
            fn execute(&self, sql: &str) {
                <$connection>::open(self.location())
                    .expect("open database file")
                    .execute_batch(sql)
                    .expect("run statements");
            }

            fn rows(&self, tables: &[&str]) -> u64 {
                let db = <$connection>::open(self.location()).expect("open database file");
                tables
                    .iter()
                    .map(|table| {
                        db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                            row.get::<_, i64>(0)
                        })
                        .expect("count rows")
                        .unsigned_abs()
                    })
                    .sum()
            }
        }
    };
}

#[cfg(feature = "sqlite")]
file_fixture!(SqliteFile, "metadata.sqlite", ::rusqlite::Connection);
#[cfg(feature = "sqlite")]
database_tests!(sqlite, SqliteStore, SqliteFile);

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn unchanged_catalog_is_decoded_once() {
    let fixture = SqliteFile::new();
    let store = tuskdb_store::sqlite::SqliteStore::open(
        fixture.location(),
        TestClock,
        session_ids(),
        POOL,
        WRITER_WAIT,
    )
    .await
    .expect("open database");
    metadata::seed(&store, &TestClock).await;
    let tenant = TenantId(Uuid::from_u128(1));
    let first = store.catalog(tenant, deadline()).await.expect("catalog");

    fixture.execute(&unreadable(&[("catalogs", "revision = 1")]));

    let second = store.catalog(tenant, deadline()).await.expect("catalog");
    assert!(Arc::ptr_eq(&first, &second));
}

#[cfg(feature = "duckdb")]
file_fixture!(DuckDbFile, "metadata.duckdb", ::duckdb::Connection);
#[cfg(feature = "duckdb")]
database_tests!(duckdb, DuckDbStore, DuckDbFile);

#[cfg(feature = "postgres")]
mod server {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use postgres::{Client, Config, NoTls};

    // The synchronous client must not run on the test's asynchronous thread.
    fn off_runtime<T: Send>(work: impl FnOnce() -> T + Send) -> T {
        std::thread::scope(|scope| scope.spawn(work).join().expect("database thread"))
    }

    fn connect(config: &Config) -> Client {
        config.connect(NoTls).expect("connect to PostgreSQL")
    }

    fn admin() -> Config {
        let _ = dotenvy::dotenv();
        let url = std::env::var("TUSKDB_TEST_POSTGRES_URL").expect(
            "TUSKDB_TEST_POSTGRES_URL must name a PostgreSQL server, in the environment or .env",
        );
        url.parse().expect("valid TUSKDB_TEST_POSTGRES_URL")
    }

    /// The server's version, such as 150004 for 15.4.
    pub fn version() -> i32 {
        off_runtime(|| {
            let sql = "SELECT current_setting('server_version_num')::int";
            let version = connect(&admin()).query_one(sql, &[]);
            version.expect("server version").get(0)
        })
    }

    /// One database per test, created with the byte-order collation the driver needs
    /// and dropped afterwards, so tests and reruns never share tenants.
    pub struct Database {
        admin: Config,
        config: Config,
        name: String,
    }

    impl Database {
        pub fn new() -> Self {
            Self::with("LC_COLLATE 'C' LC_CTYPE 'C'")
        }

        /// A database whose text sorts by `locale`.
        pub fn with(locale: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let admin = admin();
            let started = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos();
            let name = format!(
                "tuskdb_test_{}_{started}_{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            off_runtime(|| {
                connect(&admin)
                    .batch_execute(&format!(
                        "CREATE DATABASE {name} TEMPLATE template0 ENCODING 'UTF8' {locale}"
                    ))
                    .expect("create test database");
            });
            let mut config = admin.clone();
            config.dbname(&name);
            Self {
                admin,
                config,
                name,
            }
        }

        pub fn location(&self) -> Config {
            self.config.clone()
        }

        pub fn execute(&self, sql: &str) {
            off_runtime(|| {
                connect(&self.config)
                    .batch_execute(sql)
                    .expect("run statements");
            });
        }

        pub fn rows(&self, tables: &[&str]) -> u64 {
            off_runtime(|| {
                let mut db = connect(&self.config);
                tables
                    .iter()
                    .map(|table| {
                        db.query_one(&format!("SELECT COUNT(*) FROM {table}"), &[])
                            .expect("count rows")
                            .get::<_, i64>(0)
                            .unsigned_abs()
                    })
                    .sum()
            })
        }
    }

    impl Drop for Database {
        fn drop(&mut self) {
            off_runtime(|| {
                connect(&self.admin)
                    .batch_execute(&format!(
                        "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                        self.name
                    ))
                    .expect("drop test database");
            });
        }
    }
}

#[cfg(feature = "postgres")]
database_tests!(postgres, PostgresStore, server::Database);

/// A server that accepts encrypted connections only and passes them on to the test server.
#[cfg(feature = "postgres")]
mod encrypted {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use postgres::Config;
    use postgres::config::{Host, SslMode};
    use rcgen::{CertifiedKey, generate_simple_self_signed};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_rustls::TlsAcceptor;
    use tokio_rustls::rustls::ServerConfig;
    use tokio_rustls::rustls::crypto::aws_lc_rs;

    // What a client asks for in the first bytes of a connection: encryption, or that a
    // statement is cancelled.
    const ENCRYPT: [u8; 8] = [0, 0, 0, 8, 4, 210, 22, 47];
    const CANCEL: [u8; 8] = [0, 0, 0, 16, 4, 210, 22, 46];

    /// Start the server and return its settings and its own certificate, as PEM. The first
    /// request to cancel a statement and then every second one is lost, as PostgreSQL does
    /// with one that comes before the statement starts.
    pub async fn server(behind: &Config, mode: SslMode) -> (Config, String) {
        let made = generate_simple_self_signed(["localhost".to_owned()]);
        let CertifiedKey { cert, signing_key } = made.expect("certificate");
        let tls = ServerConfig::builder_with_provider(aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], signing_key.into())
            .expect("server settings");
        let tls = TlsAcceptor::from(Arc::new(tls));
        let [Host::Tcp(host)] = behind.get_hosts() else {
            panic!("the test server has one host name");
        };
        let port = behind.get_ports().first().copied().unwrap_or(5432);
        let behind_address = (host.clone(), port);
        let listener = TcpListener::bind(("localhost", 0)).await.expect("listen");
        let port = listener.local_addr().expect("address").port();
        let lose = Arc::new(AtomicBool::new(true));
        tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                let (tls, address) = (tls.clone(), behind_address.clone());
                let lose = lose.clone();
                tokio::spawn(async move {
                    let mut asked = [0; 8];
                    client.read_exact(&mut asked).await?;
                    // Anyone who does not ask for encryption is hung up on.
                    if asked != ENCRYPT {
                        return Ok(());
                    }
                    client.write_all(b"S").await?;
                    let mut client = tls.accept(client).await?;
                    client.read_exact(&mut asked).await?;
                    if asked == CANCEL && lose.fetch_xor(true, Ordering::Relaxed) {
                        return Ok(());
                    }
                    let mut server = TcpStream::connect(address).await?;
                    server.write_all(&asked).await?;
                    copy_bidirectional(&mut client, &mut server).await?;
                    std::io::Result::Ok(())
                });
            }
        });
        let mut config = Config::new();
        config.host("localhost").port(port).ssl_mode(mode);
        config.user(behind.get_user().expect("user"));
        config.password(behind.get_password().unwrap_or_default());
        config.dbname(behind.get_dbname().expect("test database"));
        (config, cert.pem())
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_encrypts_as_its_settings_say() {
    use ::postgres::config::SslMode::{Disable, Prefer, Require};
    use tuskdb_store::postgres::PostgresStore;

    let fixture = server::Database::new();
    let opens = async |config| {
        let store = PostgresStore::open(config, TestClock, session_ids(), POOL, WRITER_WAIT);
        store.await.is_ok()
    };
    // No authority vouches for the certificate of this server, which refuses plain text.
    for (mode, expected) in [(Disable, false), (Prefer, true), (Require, false)] {
        let (config, _) = encrypted::server(&fixture.location(), mode).await;
        assert_eq!(opens(config).await, expected, "{mode:?}");
    }
    // The test server itself does not encrypt.
    for (mode, expected) in [(Disable, true), (Prefer, true), (Require, false)] {
        let mut config = fixture.location();
        config.ssl_mode(mode);
        assert_eq!(opens(config).await, expected, "{mode:?}");
    }
}

/// The authorities come from the environment, so the half that needs one runs in a process of
/// its own.
#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_checks_the_certificate_that_it_requires() {
    use ::postgres::config::SslMode;
    use tuskdb_store::postgres::PostgresStore;

    const SERVER: &str = "TUSKDB_TEST_ENCRYPTED_SERVER";
    if let Ok(settings) = std::env::var(SERVER) {
        let open = async |host: &str| {
            let config: ::postgres::Config =
                format!("{settings} host={host}").parse().expect("settings");
            PostgresStore::open(config, TestClock, session_ids(), POOL, WRITER_WAIT).await
        };
        let store = open("localhost").await.expect("trusted server");
        let head = store.applied_head(TenantId(Uuid::from_u128(1)), deadline());
        assert_eq!(head.await, Ok(None));
        // The certificate names localhost only.
        assert!(open("127.0.0.1").await.is_err());
        return;
    }
    let fixture = server::Database::new();
    let (config, certificate) = encrypted::server(&fixture.location(), SslMode::Require).await;
    let directory = tempfile::tempdir().expect("directory");
    let trusted = directory.path().join("authority.pem");
    std::fs::write(&trusted, certificate).expect("certificate file");
    let password = config.get_password().unwrap_or_default();
    let settings = format!(
        "port={} user={} password='{}' dbname={} sslmode=require",
        config.get_ports()[0],
        config.get_user().expect("user"),
        std::str::from_utf8(password).expect("password"),
        config.get_dbname().expect("test database"),
    );
    let mut child = tokio::process::Command::new(std::env::current_exe().expect("test binary"));
    child.args([
        "--exact",
        "postgres_checks_the_certificate_that_it_requires",
    ]);
    child.env(SERVER, settings).env("SSL_CERT_FILE", trusted);
    let done = child.output().await.expect("test process");
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stdout)
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_writers_of_different_tenants_do_not_wait() {
    use tuskdb_store::postgres::PostgresStore;

    let fixture = server::Database::new();
    let store = PostgresStore::open(
        fixture.location(),
        TestClock,
        session_ids(),
        POOL,
        WRITER_WAIT,
    )
    .await
    .expect("open database");
    let store = Arc::new(store);
    let d = deadline();
    let busy = TenantId(Uuid::from_u128(1));
    let mut first = store.begin(busy, d).await.expect("begin");
    assert_eq!(first.lock_head().await, Ok(Seq(0)));
    // More writers of the busy tenant than there are connections.
    let waiting = (0..2 * POOL.get()).map(|_| {
        let store = store.clone();
        tokio::spawn(async move { store.begin(busy, d).await?.lock_head().await })
    });
    let waiting = waiting.collect::<Vec<_>>();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let soon = Deadline(Instant::now() + Duration::from_secs(2));
    let mut second = store
        .begin(TenantId(Uuid::from_u128(2)), soon)
        .await
        .expect("begin");
    assert_eq!(second.lock_head().await, Ok(Seq(0)));
    assert!(waiting.iter().all(|writer| !writer.is_finished()));

    drop(first);
    for writer in waiting {
        assert_eq!(writer.await.expect("writer task"), Ok(Seq(0)));
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_replaces_lost_connections() {
    use tuskdb_store::postgres::PostgresStore;

    let fixture = server::Database::new();
    let location = fixture.location();
    let store = PostgresStore::open(location, TestClock, session_ids(), POOL, WRITER_WAIT)
        .await
        .expect("open database");
    let (tenant, d) = (TenantId(Uuid::from_u128(1)), deadline());
    let reads = async || {
        let reads = (0..POOL.get()).map(|_| store.applied_head(tenant, d));
        let heads = join_all(reads).await;
        assert!(heads.iter().all(|head| head == &Ok(None)), "{heads:?}");
    };
    // As a restart of the server does, end the session of every pooled connection.
    let restart = || {
        fixture.execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
             WHERE datname = current_database() AND pid <> pg_backend_pid()",
        );
    };
    reads().await;
    restart();
    reads().await;
    restart();
    let mut tx = store.begin(tenant, d).await.expect("begin");
    assert_eq!(tx.lock_head().await, Ok(Seq(0)));
}

/// A writer that waited for the lock must see what the holder committed.
#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_writers_ignore_the_default_isolation_level() {
    use tuskdb_common::model::{Name, PrincipalId};
    use tuskdb_store::model::{IdempotencyKey, StoredOutcome};
    use tuskdb_store::postgres::PostgresStore;

    let fixture = server::Database::new();
    let location = fixture.location();
    let database = location.get_dbname().expect("test database");
    fixture.execute(&format!(
        "ALTER DATABASE {database} SET default_transaction_isolation = 'repeatable read'"
    ));
    let store = PostgresStore::open(location, TestClock, session_ids(), POOL, WRITER_WAIT)
        .await
        .expect("open database");
    let (tenant, d) = (TenantId(Uuid::from_u128(1)), deadline());
    let outcome = StoredOutcome {
        key: IdempotencyKey {
            requester: PrincipalId(Uuid::from_u128(2)),
            name: Name::new("retry").expect("name"),
        },
        request_hash: [0; 32],
        commit: None,
        base: Seq(0),
        results: vec![],
    };
    let mut holder = store.begin(tenant, d).await.expect("begin");
    assert_eq!(holder.lock_head().await, Ok(Seq(0)));
    holder.record_noop(&outcome).await.expect("stage");
    let waiter = async {
        let mut tx = store.begin(tenant, d).await.expect("begin");
        assert_eq!(tx.lock_head().await, Ok(Seq(0)));
        tx.prior_outcome(&outcome.key).await
    };
    let release = async {
        // The waiter is in line for the lock by then.
        tokio::time::sleep(Duration::from_millis(300)).await;
        holder.commit().await
    };
    let (seen, released) = tokio::join!(waiter, release);
    assert_eq!(released, Ok(()));
    assert_eq!(seen, Ok(Some(outcome)));
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_stops_abandoned_statements() {
    let fixture = server::Database::new();
    stops_abandoned_statements(&fixture, fixture.location()).await;
}

/// A cancel request goes over a connection of its own, which must be encrypted as well. One
/// that is lost is sent again.
#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_stops_abandoned_statements_over_encrypted_connections() {
    let fixture = server::Database::new();
    let mode = ::postgres::config::SslMode::Prefer;
    let (location, _) = encrypted::server(&fixture.location(), mode).await;
    stops_abandoned_statements(&fixture, location).await;
}

#[cfg(feature = "postgres")]
async fn stops_abandoned_statements(fixture: &server::Database, location: ::postgres::Config) {
    use tuskdb_store::postgres::PostgresStore;

    let one = NonZeroUsize::MIN;
    let store = PostgresStore::open(location, TestClock, session_ids(), one, WRITER_WAIT)
        .await
        .expect("open database");
    // Every read of the outbox now takes a minute.
    fixture.execute(
        "ALTER TABLE outbox RENAME TO stored;
         CREATE VIEW outbox AS SELECT pg_sleep(60)::text AS tenant_id, seq, payload
         FROM (VALUES (1::bigint, '')) AS slow (seq, payload);",
    );
    let tenant = TenantId(Uuid::from_u128(1));
    let after = |time| Deadline(Instant::now() + time);
    let short = Duration::from_millis(300);
    assert_eq!(store.applied_head(tenant, after(HOUR)).await, Ok(None));
    fixture.execute(
        "CREATE TABLE pooled AS SELECT pid FROM pg_stat_activity
         WHERE datname = current_database() AND backend_type = 'client backend'
         AND pid <> pg_backend_pid()",
    );
    assert_eq!(fixture.rows(&["pooled"]), 1);
    let read = store.read(tenant, Seq(1), 1, after(short)).await;
    assert!(matches!(read, Err(FeedError::Timeout(_))), "{read:?}");
    // The only connection is free again long before the minute is over.
    let head = store.applied_head(tenant, after(Duration::from_secs(20)));
    assert_eq!(head.await, Ok(None));
    let read = store.read(tenant, Seq(1), 1, after(HOUR));
    assert!(tokio::time::timeout(short, read).await.is_err());
    let head = store.applied_head(tenant, after(Duration::from_secs(20)));
    assert_eq!(head.await, Ok(None));
    // The server may act on a cancel request late, so no other request got the connection
    // it was sent for.
    let closed = async {
        while fixture.rows(&["pooled JOIN pg_stat_activity USING (pid)"]) > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let closed = tokio::time::timeout(Duration::from_secs(10), closed).await;
    assert!(closed.is_ok(), "the interrupted connection is still open");
}

/// The order of names and cursors is the order of bytes. An ICU locale has another one, even
/// if the collation is called C.
#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_refuses_a_database_with_another_order() {
    use tuskdb_store::postgres::PostgresStore;

    let mut locales = vec!["LC_COLLATE 'en_US.utf8' LC_CTYPE 'en_US.utf8'"];
    // Older servers cannot have such a database.
    if server::version() >= 150_000 {
        locales.push("LC_COLLATE 'C' LC_CTYPE 'C' LOCALE_PROVIDER icu ICU_LOCALE 'en-US'");
    }
    for locale in locales {
        let fixture = server::Database::with(locale);
        let location = fixture.location();
        let opened = PostgresStore::open(location, TestClock, session_ids(), POOL, WRITER_WAIT);
        assert_eq!(
            opened.await.err(),
            Some(StoreError::Unavailable),
            "{locale}"
        );
    }
}
