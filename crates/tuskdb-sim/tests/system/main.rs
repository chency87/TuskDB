//! System tests: the whole of TuskDB on a real database and real files, driven only by the
//! JSON requests that a client sends. The tests play every person and program around it, so
//! nothing here needs an agent, a model or a network.
//!
//! The scenario follows document 07, section 6. Everything is closed and opened again
//! between its chapters, and [audit] then checks what is stored against the invariants.

mod administration;
mod audit;
mod browsing;
mod deployment;
mod reading;
mod scenario;

mod sqlite {
    use tuskdb_core::Metadata;
    use tuskdb_store::sqlite::SqliteStore;

    use super::{browsing, deployment, scenario};

    async fn open(database: &std::path::Path) -> impl Metadata + use<> {
        let store = SqliteStore::open(
            database,
            deployment::SystemClock,
            deployment::next_session,
            deployment::POOL,
            deployment::WRITER_WAIT,
        );
        store.await.expect("open SQLite")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn northwind() {
        let files = tempfile::tempdir().expect("directory");
        let database = files.path().join("metadata.sqlite");
        scenario::northwind(files.path(), async || open(&database).await).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn browsing_by_path() {
        let files = tempfile::tempdir().expect("directory");
        let database = files.path().join("metadata.sqlite");
        browsing::paths(files.path(), open(&database).await).await;
    }
}

#[cfg(feature = "duckdb")]
mod duckdb {
    use tuskdb_core::Metadata;
    use tuskdb_store::duckdb::DuckDbStore;

    use super::{browsing, deployment, scenario};

    async fn open(database: &std::path::Path) -> impl Metadata + use<> {
        let store = DuckDbStore::open(
            database,
            deployment::SystemClock,
            deployment::next_session,
            deployment::POOL,
            deployment::WRITER_WAIT,
        );
        store.await.expect("open DuckDB")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn northwind() {
        let files = tempfile::tempdir().expect("directory");
        let database = files.path().join("metadata.duckdb");
        scenario::northwind(files.path(), async || open(&database).await).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn browsing_by_path() {
        let files = tempfile::tempdir().expect("directory");
        let database = files.path().join("metadata.duckdb");
        browsing::paths(files.path(), open(&database).await).await;
    }
}

#[cfg(feature = "postgres")]
mod postgres {
    use tuskdb_core::Metadata;
    use tuskdb_store::postgres::PostgresStore;

    use super::{browsing, deployment, scenario};

    async fn open(database: &deployment::server::Database) -> impl Metadata + use<> {
        let store = PostgresStore::open(
            database.location(),
            deployment::SystemClock,
            deployment::next_session,
            deployment::POOL,
            deployment::WRITER_WAIT,
        );
        store.await.expect("open PostgreSQL")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn northwind() {
        let files = tempfile::tempdir().expect("directory");
        let database = deployment::server::Database::new();
        scenario::northwind(files.path(), async || open(&database).await).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn browsing_by_path() {
        let files = tempfile::tempdir().expect("directory");
        let database = deployment::server::Database::new();
        browsing::paths(files.path(), open(&database).await).await;
    }
}
