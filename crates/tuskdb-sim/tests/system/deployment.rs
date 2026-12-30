//! One running TuskDB and the way a client talks to it.

use std::collections::BTreeSet;
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use secrecy::ExposeSecret;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tuskdb_blob::object::ObjectBlobs;
use tuskdb_blob::stages::{Layer, Verified, VerifyDigest};
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{Deadline, SessionId};
use tuskdb_contracts::v1::{ErrorKind, PutBlobStart};
use tuskdb_core::Metadata;
use tuskdb_core::commit::{self, CommitLimits};
use tuskdb_core::control;
use tuskdb_core::failure::Failure;
use tuskdb_core::guard::{self, Gate, Guard, Permit, RateLimit, Refusal, Request};
use tuskdb_core::query::{self, QueryLimits};
use tuskdb_security::auth::{ApiKeys, Credential, Secret};
use uuid::Uuid;

pub const POOL: NonZeroUsize = NonZeroUsize::new(4).expect("positive pool size");
pub const WRITER_WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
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

// Counted, so a failing run repeats, and never reused after a restart in the same process.
fn number() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1 << 32);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn next_id() -> Uuid {
    Uuid::from_u128(number().into())
}

pub fn next_session() -> SessionId {
    SessionId(next_id())
}

fn next_secret() -> Secret {
    let mut secret = [7; 32];
    secret[..8].copy_from_slice(&number().to_be_bytes());
    secret.into()
}

pub fn deadline() -> Deadline {
    Deadline(Instant::now() + Duration::from_secs(60))
}

pub fn address(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256:{hex}")
}

pub type Blobs = Verified<ObjectBlobs<SystemClock>>;
type Ids = fn() -> Uuid;

/// A refused call, as a client sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    pub kind: ErrorKind,
    pub detail: Value,
}

impl From<Failure> for Refused {
    fn from(failure: Failure) -> Self {
        Self {
            kind: failure.kind(),
            detail: serde_json::to_value(failure.detail()).expect("error detail"),
        }
    }
}

/// The services of one process. Dropping it is a shutdown.
pub struct Deployment<M> {
    pub store: Arc<M>,
    pub blobs: Arc<Blobs>,
    commits: commit::Service<M, Blobs, SystemClock, Ids>,
    control: control::Service<M, SystemClock, Ids, fn() -> Secret>,
    queries: query::Service<M, Blobs, SystemClock>,
    gate: Gate<ApiKeys<Arc<M>, SystemClock>, SystemClock>,
    /// Every operation, and every kind of change, that has succeeded.
    used: Mutex<BTreeSet<String>>,
}

impl<M: Metadata> Deployment<M> {
    pub fn new(store: M, files: &Path) -> Self {
        let store = Arc::new(store);
        let location = format!("file://{}/blobs", files.display());
        let blobs = ObjectBlobs::open(&location, [], SystemClock).expect("blob directory");
        let blobs = Arc::new(VerifyDigest.layer(blobs));
        let rate = NonZeroU32::new(100_000).expect("positive rate");
        Self {
            commits: commit::Service::new(
                store.clone(),
                blobs.clone(),
                SystemClock,
                next_id,
                CommitLimits::default(),
            ),
            control: control::Service::new(store.clone(), SystemClock, next_id, next_secret),
            queries: query::Service::new(
                store.clone(),
                blobs.clone(),
                SystemClock,
                QueryLimits::default(),
            ),
            gate: Gate::new(
                ApiKeys::new(store.clone(), SystemClock),
                RateLimit::new(SystemClock, rate),
            ),
            store,
            blobs,
            used: Mutex::default(),
        }
    }

    /// Run `tuskdb-server operator-key`.
    pub async fn operator_key(&self) -> String {
        let expires = SystemTime::now() + Duration::from_secs(3_600);
        let key = self.control.operator_key(expires, deadline()).await;
        key.expect("operator key").0.expose_secret().to_owned()
    }

    async fn permit<R: Request>(
        &self,
        key: &str,
        guard: Guard<R>,
        request: R,
    ) -> Result<Permit<R>, Refused> {
        let refused = |refusal: Refusal| Refused::from(Failure::from(refusal));
        let key = Credential(key.to_owned().into());
        let entrant = self.gate.enter(&key, deadline()).await;
        guard
            .check(entrant.map_err(refused)?, request)
            .map_err(refused)
    }

    /// The operations and changes used since the last call of this function.
    pub fn used(&self) -> BTreeSet<String> {
        std::mem::take(&mut self.used.lock().expect("used operations"))
    }

    /// Make one call: the body of `POST /v1/<operation>` and its answer, both as JSON.
    pub async fn call(&self, key: &str, operation: &str, body: Value) -> Result<Value, Refused> {
        let cases = |change: &Value| -> Vec<String> {
            let fields = change.as_object().into_iter().flatten();
            let fields = fields.filter(|(name, _)| *name != "idempotency_key");
            fields
                .map(|(name, _)| format!("{operation} {name}"))
                .collect()
        };
        let names = match operation {
            "manage_tenant" | "change_catalog" => cases(&body),
            "commit" => {
                let updates = body["updates"].as_array().into_iter().flatten();
                updates.flat_map(cases).collect()
            }
            _ => vec![operation.to_owned()],
        };
        let answer = self.dispatch(key, operation, body).await?;
        self.used.lock().expect("used operations").extend(names);
        Ok(answer)
    }

    async fn dispatch(&self, key: &str, operation: &str, body: Value) -> Result<Value, Refused> {
        fn decode<R: Request + DeserializeOwned>(body: Value) -> Result<R, Failure> {
            guard::decode(body.to_string().as_bytes())
        }
        fn encode(answer: Result<impl Serialize, Failure>) -> Result<Value, Refused> {
            Ok(serde_json::to_value(answer?).expect("answer"))
        }
        let limits = CommitLimits::default();
        let d = deadline();
        match operation {
            "manage_tenant" => {
                let guard = control::operator_guard();
                let permit = self.permit(key, guard, decode(body)?).await?;
                encode(self.control.manage_tenant(permit, d).await)
            }
            "change_catalog" => {
                let guard = control::catalog_guard();
                let permit = self.permit(key, guard, decode(body)?).await?;
                encode(self.control.change_catalog(permit, d).await)
            }
            "get_setting" => {
                let permit = self.permit(key, Guard::default(), decode(body)?).await?;
                encode(self.control.get_setting(permit, d).await)
            }
            "open_session" => {
                let permit = self.permit(key, Guard::default(), decode(body)?).await?;
                encode(self.commits.open_session(permit, d).await)
            }
            "refresh_session" => {
                let permit = self.permit(key, Guard::default(), decode(body)?).await?;
                encode(self.commits.refresh_session(permit, d).await)
            }
            "close_session" => {
                let permit = self.permit(key, Guard::default(), decode(body)?).await?;
                encode(self.commits.close_session(permit, d).await)
            }
            "capture" => {
                let guard = commit::capture_guard(limits);
                let permit = self.permit(key, guard, decode(body)?).await?;
                encode(self.commits.capture(permit, d).await)
            }
            "commit" => {
                let permit = self
                    .permit(key, commit::guard(limits), decode(body)?)
                    .await?;
                encode(self.commits.commit(permit, d).await)
            }
            "resolve" => {
                let permit = self.permit(key, Guard::default(), decode(body)?).await?;
                encode(self.queries.resolve(permit, d).await)
            }
            "read" => {
                let permit = self.permit(key, Guard::default(), decode(body)?).await?;
                encode(self.queries.read(permit, d).await)
            }
            "query" => {
                let permit = self.permit(key, query::guard(), decode(body)?).await?;
                encode(self.queries.query(permit, d).await)
            }
            "lookup_quote" => {
                let permit = self.permit(key, Guard::default(), decode(body)?).await?;
                encode(self.queries.lookup_quote(permit, d).await)
            }
            "provenance" => {
                let permit = self.permit(key, Guard::default(), decode(body)?).await?;
                encode(self.queries.provenance(permit, d).await)
            }
            "history" => {
                let permit = self.permit(key, Guard::default(), decode(body)?).await?;
                encode(self.queries.history(permit, d).await)
            }
            other => panic!("no operation {other}"),
        }
    }

    /// Upload bytes with `put_blob`, stating what they and their size should be.
    pub async fn put_blob(
        &self,
        key: &str,
        session: &str,
        (stated, size): (&[u8], usize),
        bytes: &[u8],
    ) -> Result<Value, Refused> {
        let start = PutBlobStart {
            session: session.to_owned(),
            sha256: address(stated),
            size: size as u64,
        };
        let permit = self.permit(key, commit::upload_guard(), start).await?;
        let body = tuskdb_blob::traits::bytes(bytes.to_vec());
        let stored = self.commits.put_blob(permit, body, deadline()).await?;
        let name = "put_blob".to_owned();
        self.used.lock().expect("used operations").insert(name);
        Ok(serde_json::to_value(stored).expect("answer"))
    }

    /// Upload bytes and return the ID that names them.
    pub async fn upload(&self, key: &str, session: &str, bytes: &[u8]) -> String {
        let stored = self
            .put_blob(key, session, (bytes, bytes.len()), bytes)
            .await;
        let stored = stored.expect("upload");
        stored["upload"].as_str().expect("upload ID").to_owned()
    }
}

#[cfg(feature = "postgres")]
pub mod server {
    use std::time::{SystemTime, UNIX_EPOCH};

    use postgres::{Client, Config, NoTls};

    // The synchronous client must not run on the test's asynchronous thread.
    fn run(config: &Config, sql: &str) {
        let connect = || -> Client { config.connect(NoTls).expect("connect to PostgreSQL") };
        std::thread::scope(|scope| {
            let done = scope.spawn(|| connect().batch_execute(sql).expect("run statement"));
            done.join().expect("database thread");
        });
    }

    /// A database for one run, dropped afterwards.
    pub struct Database {
        admin: Config,
        name: String,
    }

    impl Database {
        pub fn new() -> Self {
            let _ = dotenvy::dotenv();
            let url = std::env::var("TUSKDB_TEST_POSTGRES_URL").expect(
                "TUSKDB_TEST_POSTGRES_URL must name a PostgreSQL server, in the environment or .env",
            );
            let started = SystemTime::now().duration_since(UNIX_EPOCH);
            let started = started.expect("clock after epoch").as_nanos();
            let database = Self {
                admin: url.parse().expect("valid TUSKDB_TEST_POSTGRES_URL"),
                name: format!("tuskdb_system_{}_{started}", std::process::id()),
            };
            let create = format!(
                "CREATE DATABASE {} TEMPLATE template0 ENCODING 'UTF8' LC_COLLATE 'C' LC_CTYPE 'C'",
                database.name
            );
            run(&database.admin, &create);
            database
        }

        pub fn location(&self) -> Config {
            let mut config = self.admin.clone();
            config.dbname(&self.name);
            config
        }
    }

    impl Drop for Database {
        fn drop(&mut self) {
            let drop = format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name);
            run(&self.admin, &drop);
        }
    }
}
