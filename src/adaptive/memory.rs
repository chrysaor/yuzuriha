//! Host budget experiment for reviewed workers. No sampling on the hot path.
use super::*;
use std::{future::ready, time::Duration};

const SLOT_BYTES: usize = 96 * 1024 * 1024;

struct Budget {
    pool: AdaptivePool,
    ceiling: usize,
    recovering: bool,
}

impl Budget {
    fn new(pool: AdaptivePool) -> Self {
        let ceiling = pool.0.lock().unwrap().limit;
        Self {
            pool,
            ceiling,
            recovering: false,
        }
    }

    // Total bytes for all slots, including existing reservations. The host
    // has already subtracted the non-worker baseline and safety margin.
    fn sample(&mut self, worker_bytes: usize) {
        let target = (worker_bytes / SLOT_BYTES).min(self.ceiling);
        let mut state = self.pool.0.lock().unwrap();
        if target <= state.limit {
            state.limit = target;
            self.recovering = false;
            return;
        }
        if !self.recovering {
            self.recovering = true;
            return;
        }
        self.recovering = false;
        state.limit += 1;
        let notifications = state.dispatch();
        drop(state);
        for (wake, wait) in notifications {
            let _ = wake.send(wait);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn pressure_stops_new_grants_and_recovery_promotes_waiters() {
    let cfg = Tenant {
        base: 1,
        max: 2,
        weight: 1,
        queue: 2,
        routes: vec![2],
    };
    let pool = AdaptivePool::new(2, vec![2], vec![cfg; 2]).unwrap();
    let empty = pool.snapshot();
    let mut budget = Budget::new(pool.clone());
    let at = Instant::now() + Duration::from_secs(10);
    let submit = |tenant| {
        pool.try_start(tenant, 0, at, || ready(Ok::<_, ()>(42)))
            .unwrap()
    };
    let a = submit(0);
    let b = submit(1);
    let waiting = submit(0);
    budget.sample(0);
    assert_eq!(a.await, Ok(42));
    assert_eq!(pool.snapshot().active, 1);
    assert_eq!(b.await, Ok(42));
    let peer = tokio::spawn(submit(1));
    tokio::task::yield_now().await;
    assert_eq!(pool.snapshot().active, 0);
    assert_eq!(pool.snapshot().queued, [1, 1]);
    budget.sample(usize::MAX);
    budget.sample(0);
    budget.sample(usize::MAX);
    assert_eq!(pool.snapshot().active, 0);
    budget.sample(usize::MAX);
    assert_eq!(pool.snapshot().active, 1);
    drop(waiting);
    assert_eq!(peer.await.unwrap(), Ok(42));
    budget.sample(2 * SLOT_BYTES - 1);
    budget.sample(2 * SLOT_BYTES);
    assert_eq!(pool.0.lock().unwrap().limit, 1);
    budget.sample(2 * SLOT_BYTES);
    budget.sample(usize::MAX);
    budget.sample(usize::MAX);
    assert_eq!(pool.0.lock().unwrap().limit, 2);
    budget.sample(SLOT_BYTES - 1);
    let sleeping = tokio::spawn(submit(0));
    tokio::task::yield_now().await;
    budget.sample(SLOT_BYTES);
    budget.sample(SLOT_BYTES);
    // With no active ticket to release, recovery itself must wake the task.
    assert_eq!(sleeping.await.unwrap(), Ok(42));
    budget.sample(0);
    let expired = submit(0);
    let cancelled = submit(1);
    drop(cancelled);
    tokio::time::advance(Duration::from_secs(11)).await;
    budget.sample(SLOT_BYTES);
    budget.sample(SLOT_BYTES);
    assert_eq!(pool.snapshot().active, 0);
    assert_eq!(expired.await, Err(Failure::Deadline));
    assert_eq!(pool.snapshot(), empty);
}
