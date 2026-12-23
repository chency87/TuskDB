//! A bounded set of connections to the one metadata database. A request borrows a
//! connection for its transaction. Writers queue for their turn before borrowing one, so
//! writers waiting for a lock leave connections to reads. A connection returned inside a transaction is
//! rolled back before another request can borrow it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{Deadline, TenantId};
use uuid::Uuid;

use super::driver::{Driver, Scoped, Sql};
use super::{Result, StoreError, blocking};

pub(super) struct Pool<D: Driver> {
    source: D::Source,
    writer_wait: Duration,
    idle: Mutex<Vec<D>>,
    permits: Arc<Semaphore>,
    writers: Arc<Semaphore>,
}

impl<D: Driver> Pool<D> {
    pub(super) fn new(source: D::Source, size: usize, writer_wait: Duration) -> Self {
        let writers = if D::SINGLE_WRITER {
            1
        } else {
            size.saturating_sub(1).max(1)
        };
        Self {
            source,
            writer_wait,
            idle: Mutex::new(Vec::with_capacity(size)),
            permits: Arc::new(Semaphore::new(size)),
            writers: Arc::new(Semaphore::new(writers)),
        }
    }

    fn idle(&self) -> std::sync::MutexGuard<'_, Vec<D>> {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wait until fewer than `size` connections are borrowed. The connection itself
    /// opens on first use, inside the blocking task.
    pub(super) async fn lease(
        self: &Arc<Self>,
        clock: &impl Clock,
        d: Deadline,
    ) -> Result<Lease<D>> {
        let permit = clock
            .within(d, self.permits.clone().acquire_owned())
            .await?
            .map_err(|_| StoreError::Unavailable)?;
        Ok(Lease {
            db: self.idle().pop(),
            pool: self.clone(),
            open: false,
            permit: Some(permit),
            turn: None,
        })
    }

    // Fail with Unavailable after `writer_wait`, like a wait for the lock itself.
    async fn turn(&self, clock: &impl Clock, d: Deadline) -> Result<OwnedSemaphorePermit> {
        let limit = clock
            .now()
            .checked_add(self.writer_wait)
            .map_or(d, |end| Deadline(end.min(d.0)));
        let Ok(turn) = clock
            .within(limit, self.writers.clone().acquire_owned())
            .await
        else {
            clock.check(d)?;
            return Err(StoreError::Unavailable);
        };
        turn.map_err(|_| StoreError::Unavailable)
    }

    /// Borrow a connection and take the tenant's head lock in a write transaction.
    /// If the caller stops waiting, the lock is released as soon as it is acquired.
    pub(super) async fn lock(
        self: &Arc<Self>,
        clock: &impl Clock,
        d: Deadline,
        tenant: TenantId,
    ) -> Result<Lease<D>> {
        let turn = self.turn(clock, d).await?;
        let mut lease = self.lease(clock, d).await?;
        lease.turn = Some(turn);
        awaited::<D, _>(clock, d, move |stop| {
            lease.begin_write(tenant, stop)?;
            Ok(lease)
        })
        .await
    }
}

/// Whether the caller of a blocking task still waits for it, and how to interrupt the
/// statement that the task runs.
#[derive(Default)]
pub struct Stop {
    abandoned: AtomicBool,
    // Present while statements run. The lock is held during an interrupt, so none can
    // reach a connection that has moved on to another request.
    interrupt: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl Stop {
    /// Fail once the caller stopped waiting.
    pub fn check(&self) -> Result<()> {
        if self.abandoned.load(Ordering::Acquire) {
            Err(StoreError::Unavailable)
        } else {
            Ok(())
        }
    }

    fn interrupt(&self) -> std::sync::MutexGuard<'_, Option<Box<dyn Fn() + Send>>> {
        self.interrupt
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

// Held by the caller. Dropping it, at the deadline or with the request, stops the task.
struct Waiting {
    stop: Arc<Stop>,
    remote: bool,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        // A task that sets its interrupt after this sees the flag before any statement.
        self.stop.abandoned.store(true, Ordering::Release);
        if self.stop.interrupt().is_none() {
            return;
        }
        let stop = self.stop.clone();
        let interrupt = move || {
            if let Some(interrupt) = &*stop.interrupt() {
                interrupt();
            }
        };
        // A remote interrupt must not block an asynchronous worker thread.
        if !self.remote {
            interrupt();
        } else if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(interrupt);
        }
    }
}

/// Run `work` on the blocking pool and wait for it until the deadline. If the caller stops
/// waiting, the running statement is interrupted and the transaction rolls back, which
/// frees the connection. A COMMIT that has started is not interrupted.
pub(super) async fn awaited<D: Driver, T: Send + 'static>(
    clock: &impl Clock,
    d: Deadline,
    work: impl FnOnce(&Stop) -> Result<T> + Send + 'static,
) -> Result<T> {
    let stop = Arc::new(Stop::default());
    let _waiting = Waiting {
        stop: stop.clone(),
        remote: D::REMOTE,
    };
    clock.within(d, blocking(move || work(&stop))).await?
}

/// One borrowed connection. Its methods block and run on the blocking pool.
pub(super) struct Lease<D: Driver> {
    pool: Arc<Pool<D>>,
    db: Option<D>,
    // A transaction is open on `db`.
    open: bool,
    permit: Option<OwnedSemaphorePermit>,
    // A writer's place among the connections writers may use.
    turn: Option<OwnedSemaphorePermit>,
}

impl<D: Driver> Lease<D> {
    fn connection(&mut self) -> Result<&mut D> {
        if self.db.is_none() {
            self.db = Some(D::connect(&self.pool.source, self.pool.writer_wait)?);
        }
        self.db.as_mut().ok_or(StoreError::Unavailable)
    }

    /// Run `work` in one read transaction.
    pub(super) fn read<T>(
        &mut self,
        tenant: TenantId,
        stop: &Stop,
        work: impl FnOnce(&dyn Sql) -> Result<T>,
    ) -> Result<T> {
        self.open = true;
        let result = self
            .connection()
            .and_then(D::begin_read)
            .and_then(|()| self.run(tenant, stop, work));
        self.finish(result)
    }

    fn begin_write(&mut self, tenant: TenantId, stop: &Stop) -> Result<()> {
        self.open = true;
        let mut buffer = Uuid::encode_buffer();
        let id = tenant.0.hyphenated().encode_lower(&mut buffer);
        let locked = self.connection().and_then(|db| db.begin_write(id));
        let locked = locked.and_then(|()| stop.check());
        if locked.is_err() {
            self.rollback();
        }
        locked
    }

    /// Run `work` within the open transaction with every statement bound to `tenant`.
    pub(super) fn run<T>(
        &self,
        tenant: TenantId,
        stop: &Stop,
        work: impl FnOnce(&dyn Sql) -> Result<T>,
    ) -> Result<T> {
        let db = self.db.as_ref().ok_or(StoreError::Unavailable)?;
        let mut buffer = Uuid::encode_buffer();
        let tenant = tenant.0.hyphenated().encode_lower(&mut buffer);
        *stop.interrupt() = Some(Box::new(db.interrupter()));
        let result = work(&Scoped { db, tenant, stop });
        *stop.interrupt() = None;
        result
    }

    /// Commit after a successful `result`, otherwise roll back.
    pub(super) fn finish<T>(&mut self, result: Result<T>) -> Result<T> {
        let committed = result.and_then(|value| {
            self.connection()?.commit()?;
            Ok(value)
        });
        match committed {
            Ok(_) => self.open = false,
            Err(_) => self.rollback(),
        }
        committed
    }

    // A connection that cannot roll back is closed, which ends its transaction.
    fn rollback(&mut self) {
        self.open = false;
        if self.db.as_mut().is_some_and(|db| db.rollback().is_err()) {
            self.db = None;
        }
    }
}

impl<D: Driver> Drop for Lease<D> {
    fn drop(&mut self) {
        let permits = (self.permit.take(), self.turn.take());
        let Some(mut db) = self.db.take() else {
            return;
        };
        if !self.open {
            self.pool.idle().push(db);
            return;
        }
        let pool = self.pool.clone();
        let restore = move || {
            if db.rollback().is_ok() {
                pool.idle().push(db);
            }
            drop(permits);
        };
        // A remote rollback must not block an asynchronous worker thread. Without a
        // runtime the connection closes here instead, which also ends the transaction.
        if !D::REMOTE {
            restore();
        } else if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(restore);
        }
    }
}
