//! One rate limit per tenant, shared by every protocol of this process.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use tuskdb_common::clock::Clock;
use tuskdb_common::model::TenantId;

// Fewer tenants than this are never worth a scan for idle ones.
const PRUNE_FLOOR: usize = 1_024;

struct Tenants {
    // When a tenant's accepted requests will all have been paid for. An instant in the
    // past is the same as no entry.
    settled: HashMap<TenantId, Instant>,
    prune_at: usize,
}

/// Accepts a steady rate and a burst of up to one second's requests.
pub struct RateLimit<C> {
    clock: C,
    interval: Duration,
    burst: Duration,
    tenants: Mutex<Tenants>,
}

impl<C: Clock> RateLimit<C> {
    /// Limit each tenant to `admission.rate_limit` requests per second.
    pub fn new(clock: C, per_second: NonZeroU32) -> Self {
        let interval = Duration::from_secs(1) / per_second.get();
        Self {
            clock,
            interval,
            burst: interval * (per_second.get() - 1),
            tenants: Mutex::new(Tenants {
                settled: HashMap::new(),
                prune_at: PRUNE_FLOOR,
            }),
        }
    }

    /// Count one request, or return how long the tenant must wait. A refused request
    /// does not extend the wait.
    pub(super) fn admit(&self, tenant: TenantId) -> Result<(), Duration> {
        let now = self.clock.now();
        let mut tenants = self.tenants.lock().unwrap_or_else(PoisonError::into_inner);
        // Doubling keeps the scan's cost constant per request on average.
        if tenants.settled.len() >= tenants.prune_at {
            tenants.settled.retain(|_, settled| *settled > now);
            tenants.prune_at = PRUNE_FLOOR.max(2 * tenants.settled.len());
        }
        let settled = tenants.settled.entry(tenant).or_insert(now);
        let start = (*settled).max(now);
        let wait = (start - now).saturating_sub(self.burst);
        if !wait.is_zero() {
            return Err(wait);
        }
        *settled = start + self.interval;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::SystemTime;

    use tuskdb_common::model::Deadline;
    use uuid::Uuid;

    use super::*;

    #[derive(Clone)]
    struct ManualClock(Arc<Mutex<Instant>>);

    impl ManualClock {
        fn advance(&self, by: Duration) {
            *self.0.lock().expect("clock") += by;
        }
    }

    impl Clock for ManualClock {
        fn now(&self) -> Instant {
            *self.0.lock().expect("clock")
        }
        fn wall_time(&self) -> SystemTime {
            SystemTime::UNIX_EPOCH
        }
        async fn sleep_until(&self, _: Deadline) {}
    }

    fn limit(per_second: u32) -> (RateLimit<ManualClock>, ManualClock) {
        let clock = ManualClock(Arc::new(Mutex::new(Instant::now())));
        let rate = NonZeroU32::new(per_second).expect("positive rate");
        (RateLimit::new(clock.clone(), rate), clock)
    }

    fn tenant(id: u128) -> TenantId {
        TenantId(Uuid::from_u128(id))
    }

    #[test]
    fn a_tenant_waits_after_its_burst_and_others_do_not() {
        let (limit, clock) = limit(4);
        for _ in 0..4 {
            assert_eq!(limit.admit(tenant(1)), Ok(()));
        }
        let wait = Duration::from_millis(250);
        assert_eq!(limit.admit(tenant(1)), Err(wait));
        assert_eq!(limit.admit(tenant(1)), Err(wait));
        assert_eq!(limit.admit(tenant(2)), Ok(()));

        clock.advance(wait);
        assert_eq!(limit.admit(tenant(1)), Ok(()));
        assert_eq!(limit.admit(tenant(1)), Err(wait));
    }

    #[test]
    fn idle_tenants_are_forgotten() {
        let (limit, clock) = limit(1);
        for id in 0..PRUNE_FLOOR as u128 {
            assert_eq!(limit.admit(tenant(id)), Ok(()));
        }
        clock.advance(Duration::from_secs(1));
        assert_eq!(limit.admit(tenant(u128::MAX)), Ok(()));
        assert_eq!(limit.tenants.lock().expect("tenants").settled.len(), 1);
    }
}
