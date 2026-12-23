//! Provider time comes from the composition root, including timers for blocked operations.

use std::time::Instant;

use futures_util::future::{Either, select};
use thiserror::Error;

use crate::model::Deadline;

/// The absolute budget elapsed before an operation completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("provider deadline exceeded")]
pub struct Timeout;

/// A monotonic clock and its matching timer. Clones must observe the same timeline.
pub trait Clock: Clone + Send + Sync + 'static {
    /// Return the current instant.
    fn now(&self) -> Instant;
    /// Return the corresponding absolute time for persisted leases and retention.
    fn wall_time(&self) -> std::time::SystemTime;

    /// Complete when this clock reaches the supplied deadline.
    fn sleep_until(&self, deadline: Deadline) -> impl Future<Output = ()> + Send;

    /// Reject an expired deadline, including equality with the current instant.
    fn check(&self, deadline: Deadline) -> Result<(), Timeout> {
        if self.now() >= deadline.0 {
            Err(Timeout)
        } else {
            Ok(())
        }
    }

    /// Cancel a pending operation at its deadline. Use for cancel-safe waits such as
    /// acquiring a lock. Publish mutations only after returning from this method.
    fn within<T: Send>(
        &self,
        deadline: Deadline,
        work: impl Future<Output = T> + Send,
    ) -> impl Future<Output = Result<T, Timeout>> + Send {
        async move {
            self.check(deadline)?;
            let work = std::pin::pin!(work);
            let timer = std::pin::pin!(self.sleep_until(deadline));
            match select(work, timer).await {
                Either::Left((value, _)) => {
                    self.check(deadline)?;
                    Ok(value)
                }
                Either::Right(_) => Err(Timeout),
            }
        }
    }
}
