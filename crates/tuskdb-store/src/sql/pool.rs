//! A bounded set of connections to the one metadata database. A request borrows a
//! connection for its transaction. Writers queue before borrowing one, first behind the
//! other writers of their tenant and then for their turn among all tenants. Writers waiting
//! for a lock therefore leave connections to reads and to the writers of other tenants. A
//! connection returned inside a transaction is rolled back before another request can borrow
//! it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::Duration;

use tokio::sync::{AcquireError, OwnedSemaphorePermit, Semaphore};
use tuskdb_common::clock::Clock;
use tuskdb_common::model::{Deadline, TenantId};
use uuid::Uuid;

use super::driver::{Driver, Scoped, Sql};
use super::{Result, StoreError, blocking};

/// How long a statement may go on after an interrupt before the next one is sent.
const RESEND: Duration = Duration::from_millis(50);

pub(super) struct Pool<D: Driver> {
    source: D::Source,
    writer_wait: Duration,
    idle: Mutex<Vec<D>>,
    permits: Arc<Semaphore>,
    writers: Arc<Semaphore>,
    // One permit per tenant with a writer. A queue lives as long as someone is in it.
    queues: Mutex<HashMap<TenantId, Weak<Semaphore>>>,
}

/// A writer's place at the head of its tenant's queue, and among the connections that
/// writers may use.
struct Turn {
    _tenant: OwnedSemaphorePermit,
    _writer: OwnedSemaphorePermit,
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
            queues: Mutex::default(),
        }
    }

    fn queue(&self, tenant: TenantId) -> Arc<Semaphore> {
        let mut queues = self.queues.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(queue) = queues.get(&tenant).and_then(Weak::upgrade) {
            return queue;
        }
        // Forget the empty queues before the map would grow. Doubling what is left spreads
        // the cost of the next pass over as many new queues.
        if queues.len() == queues.capacity() {
            queues.retain(|_, queue| queue.strong_count() > 0);
            let left = queues.len();
            queues.reserve(left + 1);
        }
        let queue = Arc::new(Semaphore::new(1));
        queues.insert(tenant, Arc::downgrade(&queue));
        queue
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
    async fn turn(&self, clock: &impl Clock, d: Deadline, tenant: TenantId) -> Result<Turn> {
        let limit = clock
            .now()
            .checked_add(self.writer_wait)
            .map_or(d, |end| Deadline(end.min(d.0)));
        let queue = self.queue(tenant);
        let turn = async {
            Ok(Turn {
                _tenant: queue.acquire_owned().await?,
                _writer: self.writers.clone().acquire_owned().await?,
            })
        };
        let Ok(turn) = clock.within(limit, turn).await else {
            clock.check(d)?;
            return Err(StoreError::Unavailable);
        };
        turn.map_err(|_: AcquireError| StoreError::Unavailable)
    }

    /// Borrow a connection and take the tenant's head lock in a write transaction.
    /// If the caller stops waiting, the lock is released as soon as it is acquired.
    pub(super) async fn lock(
        self: &Arc<Self>,
        clock: &impl Clock,
        d: Deadline,
        tenant: TenantId,
    ) -> Result<Lease<D>> {
        let turn = self.turn(clock, d, tenant).await?;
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
    // Present while statements run. The lock is held during an interrupt, so the task cannot
    // move on before the interrupt was sent.
    interrupt: Mutex<Option<Interrupt>>,
    ended: Condvar,
}

struct Interrupt {
    send: Box<dyn Fn() + Send>,
    sent: bool,
}

/// Ends the statements of a task, also when it panics.
struct Running<'a>(&'a Stop);

impl Running<'_> {
    /// Allow no more interrupts. Returns whether one was sent.
    fn end(&self) -> bool {
        let interrupt = self.0.interrupt().take();
        self.0.ended.notify_all();
        interrupt.is_some_and(|interrupt| interrupt.sent)
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.end();
    }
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

    fn interrupt(&self) -> std::sync::MutexGuard<'_, Option<Interrupt>> {
        self.interrupt
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Let `send` interrupt the statements that follow, until the result ends them.
    fn start(&self, send: impl Fn() + Send + 'static) -> Running<'_> {
        *self.interrupt() = Some(Interrupt {
            send: Box::new(send),
            sent: false,
        });
        Running(self)
    }

    fn send(&self) {
        if let Some(interrupt) = self.interrupt().as_mut() {
            interrupt.sent = true;
            (interrupt.send)();
        }
    }

    /// Interrupt until the statements end. A server ignores a request that arrives before
    /// the statement starts, and one can get lost on the way.
    fn send_until_ended(&self) {
        let mut pause = RESEND;
        let mut running = self.interrupt();
        while let Some(interrupt) = running.as_mut() {
            interrupt.sent = true;
            (interrupt.send)();
            let waited = self.ended.wait_timeout(running, pause);
            (running, _) = waited.unwrap_or_else(PoisonError::into_inner);
            pause *= 2;
        }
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
        // A remote interrupt must not block an asynchronous worker thread.
        if !self.remote {
            self.stop.send();
        } else if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let stop = self.stop.clone();
            runtime.spawn_blocking(move || stop.send_until_ended());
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
    turn: Option<Turn>,
}

impl<D: Driver> Lease<D> {
    fn connection(&mut self) -> Result<&mut D> {
        if self.db.is_none() {
            self.db = Some(D::connect(&self.pool.source, self.pool.writer_wait)?);
        }
        self.db.as_mut().ok_or(StoreError::Unavailable)
    }

    /// Begin a transaction. A pooled connection may have been lost since its last use, as
    /// after a restart of the database. Nothing ran on it yet, so a new one takes its place.
    fn begin(&mut self, begin: impl Fn(&mut D) -> Result<()>) -> Result<()> {
        let pooled = self.db.is_some();
        self.open = true;
        let mut begun = self.connection().and_then(&begin);
        if begun.is_err() {
            self.rollback();
            if pooled && self.db.is_none() {
                self.open = true;
                begun = self.connection().and_then(&begin);
            }
        }
        begun
    }

    /// Run `work` in one read transaction.
    pub(super) fn read<T>(
        &mut self,
        tenant: TenantId,
        stop: &Stop,
        work: impl FnOnce(&dyn Sql) -> Result<T>,
    ) -> Result<T> {
        let result = self
            .begin(D::begin_read)
            .and_then(|()| self.run(tenant, stop, work));
        self.finish(result)
    }

    fn begin_write(&mut self, tenant: TenantId, stop: &Stop) -> Result<()> {
        let mut buffer = Uuid::encode_buffer();
        let id = tenant.0.hyphenated().encode_lower(&mut buffer);
        let locked = self.begin(|db| db.begin_write(id));
        let locked = locked.and_then(|()| stop.check());
        if locked.is_err() {
            self.rollback();
        }
        locked
    }

    /// Run `work` within the open transaction with every statement bound to `tenant`. Fail
    /// if it was interrupted, even if it ended before the interrupt took effect.
    pub(super) fn run<T>(
        &mut self,
        tenant: TenantId,
        stop: &Stop,
        work: impl FnOnce(&dyn Sql) -> Result<T>,
    ) -> Result<T> {
        let db = self.db.as_ref().ok_or(StoreError::Unavailable)?;
        let mut buffer = Uuid::encode_buffer();
        let tenant = tenant.0.hyphenated().encode_lower(&mut buffer);
        let running = stop.start(db.interrupter());
        let result = work(&Scoped { db, tenant, stop });
        if !running.end() {
            return result;
        }
        // A server can act on an interrupt after the statement it was meant for, so nothing
        // else may use this connection. Closing it ends the transaction.
        if D::REMOTE {
            self.db = None;
        }
        Err(StoreError::Unavailable)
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

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::mpsc::channel;
    use std::thread;

    use super::{Duration, Stop};

    const LONG: Duration = Duration::from_secs(10);

    #[test]
    fn a_lost_interrupt_is_sent_again() {
        let stop = Stop::default();
        let (send, interrupts) = channel();
        let running = stop.start(move || send.send(()).unwrap_or_default());

        thread::scope(|scope| {
            let sender = scope.spawn(|| stop.send_until_ended());
            // The statement ends only with the third interrupt.
            for _ in 0..3 {
                interrupts.recv_timeout(LONG).expect("another interrupt");
            }
            assert!(running.end());
            sender.join().expect("the sender stops with the statement");
        });

        assert!(stop.interrupt().is_none());
    }

    #[test]
    fn statements_that_nobody_interrupted_keep_their_result() {
        let stop = Stop::default();
        assert!(!stop.start(|| ()).end());
        // Too late for these statements.
        stop.send_until_ended();
        assert!(!stop.start(|| ()).end());
    }

    #[test]
    fn a_panic_ends_the_statements() {
        let stop = Stop::default();
        let work = || {
            let _running = stop.start(|| ());
            panic!("work failed");
        };
        assert!(catch_unwind(AssertUnwindSafe(work)).is_err());
        stop.send_until_ended();
    }
}
