//! The parts of a deployment on a simulated clock, for tests that need hours or weeks to
//! pass. Tokio's paused clock drives timers, lease expiry and retention together. Everything
//! else is what a deployment runs: SQLite, blobs in a local directory and API keys.

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use tuskdb_blob::object::{InvalidLocation, ObjectBlobs};
use tuskdb_blob::stages::{Layer, Verified, VerifyDigest};
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{Deadline, SessionId};
use tuskdb_store::sqlite::SqliteStore;
use tuskdb_store::traits::StoreError;
use uuid::Uuid;

/// A timeline whose absolute origin is supplied by the simulation.
#[derive(Clone, Copy, Debug)]
pub struct SimClock {
    origin: Instant,
    epoch: SystemTime,
}

impl SimClock {
    /// Start a timeline at epoch on the current Tokio runtime.
    pub fn new(epoch: SystemTime) -> Self {
        Self {
            origin: tokio::time::Instant::now().into_std(),
            epoch,
        }
    }
}

impl Clock for SimClock {
    fn now(&self) -> Instant {
        tokio::time::Instant::now().into_std()
    }

    fn wall_time(&self) -> SystemTime {
        self.epoch + self.now().duration_since(self.origin)
    }

    async fn sleep_until(&self, deadline: Deadline) {
        tokio::time::sleep_until(deadline.0.into()).await;
    }
}

// Connections a simulation opens at once; runs issue a handful of requests together.
const POOL_SIZE: NonZeroUsize = NonZeroUsize::new(8).expect("nonzero pool size");
// Real time: a writer waiting for the database lock blocks outside the simulated clock.
const WRITER_WAIT: Duration = Duration::from_secs(10);

/// Create metadata for one run in a single SQLite file under `root`, which should be a
/// fresh directory. Session IDs are deterministic.
///
/// # Errors
///
/// Returns Unavailable if `root` cannot be used.
pub async fn metadata(
    root: &Path,
    clock: SimClock,
) -> Result<SqliteStore<SimClock, impl Fn() -> SessionId + Send + Sync + 'static + use<>>, StoreError>
{
    let ids = AtomicU64::new(1);
    let next = move || SessionId(Uuid::from_u128(ids.fetch_add(1, Ordering::Relaxed).into()));
    let path = root.join("metadata.sqlite");
    SqliteStore::open(path, clock, next, POOL_SIZE, WRITER_WAIT).await
}

/// Open the blobs of one run in a directory under `root`, with digest verification.
///
/// # Errors
///
/// Returns InvalidLocation if `root` cannot be used.
pub fn blobs(
    root: &Path,
    clock: SimClock,
) -> Result<Verified<ObjectBlobs<SimClock>>, InvalidLocation> {
    let location = format!("file://{}/blobs", root.display());
    Ok(VerifyDigest.layer(ObjectBlobs::open(&location, [], clock)?))
}
