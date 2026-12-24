//! Non-preemptive, work-conserving admission for outbound I/O.
//! Tenant and upstream IDs are stable indices assigned by the trusted host.
mod upstream;
use crate::Failure;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    time::{Instant, timeout_at},
};
use upstream::{Controller, Feedback};
pub use upstream::{UpstreamConfigError, UpstreamPolicy};

/// Concurrency and queue policy for one tenant.
#[derive(Clone, Debug)]
pub struct Tenant {
    /// Soft entitlement when contended. Idle slots may be borrowed.
    pub base: usize,
    /// Hard tenant cap, including borrowed slots.
    pub max: usize,
    /// Relative share of surplus. Must be positive.
    pub weight: u32,
    /// Waiting jobs only. Zero means no waiting.
    pub queue: usize,
    /// Hard per-tenant limits in upstream index order. Zero disables the route.
    pub routes: Vec<usize>,
}

/// Tenant-wide borrowing policy for [`AdaptivePool::with_policies`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TenantPolicy {
    /// Keep the configured [`Tenant::max`] regardless of grant age.
    #[default]
    Fixed,
    /// Allow borrowing up to [`Tenant::max`] while all grants are young.
    /// When any grant reaches the threshold, limit new admissions to
    /// [`Tenant::base`] until all slow grants leave. Existing work continues.
    Dynamic {
        /// Positive age measured from reservation, including time unpolled.
        slow_after: Duration,
    },
}

/// A policy rejected at pool construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// Missing tenants or upstreams, or a zero pool or upstream limit.
    EmptyOrZero,
    /// Index of a tenant with invalid limits, weight or route count.
    InvalidTenant(usize),
    /// The sum of tenant bases exceeds the pool limit.
    OvercommittedBases,
}

/// Synchronous rejection before the operation starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionError {
    /// The tenant or upstream index is out of range.
    UnknownRoute,
    /// The route has a zero limit.
    Disabled,
    /// The deadline had already passed.
    Expired,
    /// No slot or waiting space is available.
    QueueFull,
    /// The pool has exhausted its queue ticket identifiers.
    TicketExhausted,
}

/// Occupancy at one instant, including grants awaiting their first poll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Total reserved slots.
    pub active: usize,
    /// Reserved slots per tenant.
    pub by_tenant: Vec<usize>,
    /// Reserved slots per upstream.
    pub by_upstream: Vec<usize>,
    /// Waiting calls per tenant.
    pub queued: Vec<usize>,
    /// Borrowed slots per tenant.
    pub above_base: Vec<usize>,
    /// Reserved slots indexed by tenant, then upstream.
    pub by_route: Vec<Vec<usize>>,
}

/// Shared, non-preemptive scheduler with bounded per-tenant queues.
///
/// Authenticate callers before resolving tenant indices. A valid index carries
/// no proof of identity. Bound payload bytes separately. A zero base can starve.
/// See [security boundaries and tests](https://github.com/chrysaor/yuzuriha/blob/main/docs/security.md).
#[derive(Clone)]
pub struct AdaptivePool(Arc<Mutex<State>>);

struct Waiting {
    id: u64,
    upstream: usize,
    deadline: Instant,
    enqueued: Instant,
    wake: oneshot::Sender<Duration>,
}

struct Account {
    cfg: Tenant,
    used: usize,
    by_route: Vec<usize>,
    queue: VecDeque<Waiting>,
    ages: Option<Box<GrantAges>>,
}

struct GrantAges {
    slow_after: Duration,
    // Multiple grants can share an instant, particularly under paused time.
    starts: BTreeMap<Instant, usize>,
}

impl Account {
    fn limit(&self, now: Instant) -> usize {
        if let Some(ages) = &self.ages {
            if let Some((&oldest, _)) = ages.starts.first_key_value() {
                if now.saturating_duration_since(oldest) >= ages.slow_after {
                    return self.cfg.base;
                }
            }
        }
        self.cfg.max
    }
}

struct State {
    limit: usize,
    active: usize,
    upstream_limits: Vec<usize>,
    upstream_used: Vec<usize>,
    controls: Vec<Option<Controller>>,
    tenants: Vec<Account>,
    cursor: usize,
    next_id: u64,
    // Tracks a promoted ticket even if its receiver is concurrently dropped.
    promoted: HashMap<u64, Reservation>,
    waiting: usize,
}

struct Ticket {
    pool: AdaptivePool,
    tenant: usize,
    upstream: usize,
    grant: Grant,
    feedback: Feedback,
}

#[derive(Clone, Copy)]
struct Reservation {
    start: Instant,
    epoch: u64,
}

enum Grant {
    Direct(Reservation),
    Queued(u64),
}

impl AdaptivePool {
    /// Create once, then clone across workers. All limits count calls, not RPS.
    pub fn new(
        limit: usize,
        upstream_limits: Vec<usize>,
        configs: Vec<Tenant>,
    ) -> Result<Self, ConfigError> {
        Self::build(
            limit,
            upstream_limits,
            configs.into_iter().map(|cfg| (cfg, TenantPolicy::Fixed)),
        )
    }

    /// Select a fixed or dynamic cap per tenant. Dynamic tenants require
    /// positive base and slow_after values, else [`ConfigError::InvalidTenant`].
    /// The policy applies across all routes. Queue wait does not age a grant.
    /// Admission and promotion check age without a background task.
    ///
    /// Dynamic tenants track one timestamp per distinct active grant time.
    /// A slow grant limits new work without interrupting any outstanding call.
    pub fn with_policies(
        limit: usize,
        upstream_limits: Vec<usize>,
        configs: Vec<(Tenant, TenantPolicy)>,
    ) -> Result<Self, ConfigError> {
        Self::build(limit, upstream_limits, configs.into_iter())
    }

    fn build(
        limit: usize,
        upstream_limits: Vec<usize>,
        configs: impl ExactSizeIterator<Item = (Tenant, TenantPolicy)>,
    ) -> Result<Self, ConfigError> {
        let n = upstream_limits.len();
        if limit == 0 || n == 0 || upstream_limits.contains(&0) || configs.len() == 0 {
            return Err(ConfigError::EmptyOrZero);
        }
        let mut remaining = limit;
        let mut tenants = Vec::with_capacity(configs.len());
        for (i, (cfg, policy)) in configs.enumerate() {
            if cfg.max == 0
                || cfg.max > limit
                || cfg.base > cfg.max
                || cfg.weight == 0
                || cfg.routes.len() != n
            {
                return Err(ConfigError::InvalidTenant(i));
            }
            let ages = match policy {
                TenantPolicy::Fixed => None,
                TenantPolicy::Dynamic { slow_after } => {
                    if slow_after.is_zero() || cfg.base == 0 {
                        return Err(ConfigError::InvalidTenant(i));
                    }
                    Some(Box::new(GrantAges {
                        slow_after,
                        starts: BTreeMap::new(),
                    }))
                }
            };
            remaining = remaining
                .checked_sub(cfg.base)
                .ok_or(ConfigError::OvercommittedBases)?;
            tenants.push(Account {
                cfg,
                ages,
                used: 0,
                by_route: vec![0; n],
                queue: VecDeque::new(),
            });
        }
        Ok(Self(Arc::new(Mutex::new(State {
            limit,
            active: 0,
            upstream_limits,
            upstream_used: vec![0; n],
            controls: Vec::new(),
            tenants,
            cursor: 0,
            next_id: 0,
            promoted: HashMap::new(),
            waiting: 0,
        }))))
    }

    /// A consistent snapshot. Call periodically rather than per request.
    pub fn snapshot(&self) -> Snapshot {
        let s = self.0.lock().unwrap();
        Snapshot {
            active: s.active,
            by_tenant: s.tenants.iter().map(|a| a.used).collect(),
            by_upstream: s.upstream_used.clone(),
            queued: s.tenants.iter().map(|a| a.queue.len()).collect(),
            above_base: s
                .tenants
                .iter()
                .map(|a| a.used.saturating_sub(a.cfg.base))
                .collect(),
            by_route: s.tenants.iter().map(|a| a.by_route.clone()).collect(),
        }
    }

    /// Enqueue synchronously. Drive the returned future right away, or drop it.
    /// Waiting consumes bounded queue capacity, never an execution slot. The
    /// returned future owns its ticket until the operation and body are done.
    ///
    /// Check expiry, route existence and route enablement in that order.
    /// If no grant fits, check queue space before allocating a ticket ID.
    /// Direct grants and promoted waiters own slots even before the next poll.
    /// Expired waiters are skipped but still count toward the queue limit until
    /// polled to completion or dropped. Use a time-enabled Tokio runtime.
    /// Admission at or after the deadline fails synchronously. Once admitted,
    /// the operation is skipped if the deadline has elapsed before dispatch.
    /// A result observed at or after the deadline becomes [`Failure::Deadline`].
    pub fn try_start<F, Fut, T, E>(
        &self,
        tenant: usize,
        upstream: usize,
        deadline: Instant,
        operation: F,
    ) -> Result<impl Future<Output = Result<T, Failure<E>>> + use<F, Fut, T, E>, AdmissionError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        self.try_start_with_wait(tenant, upstream, deadline, move |_| operation())
    }

    /// Like [`Self::try_start`], passing queue residence to the operation.
    ///
    /// A direct grant receives `None`. A queued grant receives `Some(elapsed)`
    /// from enqueue to reservation, even if the clock did not advance.
    /// This excludes lock acquisition before admission and executor delay
    /// after promotion. Calls that never start do not invoke the operation.
    pub fn try_start_with_wait<F, Fut, T, E>(
        &self,
        tenant: usize,
        upstream: usize,
        deadline: Instant,
        operation: F,
    ) -> Result<impl Future<Output = Result<T, Failure<E>>> + use<F, Fut, T, E>, AdmissionError>
    where
        F: FnOnce(Option<Duration>) -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        let (ticket, receiver) = self.admit(tenant, upstream, deadline)?;
        Ok(async move {
            let mut ticket = ticket;
            let mut started = None;
            let dynamic = !matches!(ticket.feedback, Feedback::Fixed);
            let work = async {
                let wait = match receiver {
                    Some(ready) => Some(ready.await.map_err(|_| Failure::Deadline)?),
                    None => None,
                };
                // timeout_at can poll an immediately ready future after the deadline.
                let now = Instant::now();
                if now >= deadline {
                    return Err(Failure::Deadline);
                }
                if dynamic {
                    started = Some(now);
                }
                operation(wait).await.map_err(Failure::Upstream)
            };
            let outcome = timeout_at(deadline, work).await;
            let now = Instant::now();
            let result = match outcome {
                Ok(value) if now < deadline => value,
                _ => Err(Failure::Deadline),
            };
            if let Some(start) = started {
                ticket.feedback = match &result {
                    Ok(_) => Feedback::Success(now - start),
                    Err(Failure::Deadline) => Feedback::Timeout(deadline - start),
                    Err(Failure::Upstream(_)) => Feedback::Neutral,
                };
            }
            result
        })
    }

    fn admit(
        &self,
        tenant: usize,
        upstream: usize,
        deadline: Instant,
    ) -> Result<(Ticket, Option<oneshot::Receiver<Duration>>), AdmissionError> {
        let mut s = self.0.lock().unwrap();
        let now = Instant::now();
        if deadline <= now {
            return Err(AdmissionError::Expired);
        }
        let cap = s
            .tenants
            .get(tenant)
            .and_then(|a| a.cfg.routes.get(upstream))
            .ok_or(AdmissionError::UnknownRoute)?;
        if *cap == 0 {
            return Err(AdmissionError::Disabled);
        }
        let dynamic = s.controls.get(upstream).is_some_and(Option::is_some);
        let ticket = |grant| Ticket {
            feedback: if dynamic {
                Feedback::Neutral
            } else {
                Feedback::Fixed
            },
            pool: self.clone(),
            tenant,
            upstream,
            grant,
        };
        // Every release fills eligible queued work while holding this same lock.
        // A new feasible job can therefore bypass only currently blocked routes.
        if s.can_run(tenant, upstream, now) {
            let reservation = s.reserve(tenant, upstream, now);
            return Ok((ticket(Grant::Direct(reservation)), None));
        }

        let a = &s.tenants[tenant];
        if a.queue.len() >= a.cfg.queue {
            return Err(AdmissionError::QueueFull);
        }
        let id = s.next_id;
        s.next_id = id.checked_add(1).ok_or(AdmissionError::TicketExhausted)?;
        let (wake, receiver) = oneshot::channel();
        s.tenants[tenant].queue.push_back(Waiting {
            id,
            upstream,
            deadline,
            enqueued: now,
            wake,
        });
        s.waiting += 1;
        Ok((ticket(Grant::Queued(id)), Some(receiver)))
    }
}

impl State {
    fn can_run(&self, t: usize, u: usize, now: Instant) -> bool {
        let a = &self.tenants[t];
        self.active < self.limit
            && a.used < a.limit(now)
            && self.upstream_used[u] < self.upstream_limits[u]
            && a.by_route[u] < a.cfg.routes[u]
    }

    fn reserve(&mut self, t: usize, u: usize, now: Instant) -> Reservation {
        debug_assert!(self.can_run(t, u, now));
        if let Some(ages) = &mut self.tenants[t].ages {
            *ages.starts.entry(now).or_default() += 1;
        }
        self.active += 1;
        self.upstream_used[u] += 1;
        self.tenants[t].used += 1;
        self.tenants[t].by_route[u] += 1;
        Reservation {
            start: now,
            epoch: self
                .controls
                .get(u)
                .and_then(Option::as_ref)
                .map_or(0, |c| c.epoch),
        }
    }

    // Compare the normalized occupancy AFTER granting the next slot. Use
    // integer cross products so large weights and ties remain deterministic.
    fn prefers(&self, left: usize, right: usize) -> bool {
        fn score(a: &Account) -> (bool, u128, u128) {
            if a.used < a.cfg.base {
                (true, a.used as u128 + 1, a.cfg.base as u128)
            } else {
                (
                    false,
                    (a.used - a.cfg.base) as u128 + 1,
                    a.cfg.weight as u128,
                )
            }
        }
        let (lp, ln, ld) = score(&self.tenants[left]);
        let (rp, rn, rd) = score(&self.tenants[right]);
        if lp != rp {
            return lp;
        }
        ln * rd < rn * ld
    }

    fn choose(&self, now: Instant) -> Option<(usize, usize)> {
        let mut best: Option<(usize, usize)> = None;
        let n = self.tenants.len();
        for offset in 0..n {
            let t = (self.cursor + offset) % n;
            let a = &self.tenants[t];
            if a.queue.is_empty() || a.used >= a.limit(now) {
                continue;
            }
            // FIFO among eligible jobs. A stalled API cannot block another
            // API at the back of the same tenant's queue.
            let pos = a
                .queue
                .iter()
                .position(|w| w.deadline > now && self.can_run(t, w.upstream, now));
            if let Some(i) = pos {
                if best
                    .map(|(other, _)| self.prefers(t, other))
                    .unwrap_or(true)
                {
                    best = Some((t, i));
                }
            }
        }
        best
    }

    fn dispatch(&mut self) -> Vec<(oneshot::Sender<Duration>, Duration)> {
        let mut notifications = Vec::new();
        while self.waiting > 0 && self.active < self.limit {
            let now = Instant::now();
            let Some((t, i)) = self.choose(now) else {
                break;
            };
            let job = self.tenants[t].queue.remove(i).unwrap();
            self.waiting -= 1;
            let reservation = self.reserve(t, job.upstream, now);
            self.cursor = (t + 1) % self.tenants.len();
            self.promoted.insert(job.id, reservation);
            notifications.push((job.wake, now - job.enqueued));
        }
        notifications
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut s = self.pool.0.lock().unwrap();
        let t = self.tenant;
        let u = self.upstream;
        let Reservation { start, epoch } = match self.grant {
            Grant::Direct(start) => start,
            Grant::Queued(id) => match s.promoted.remove(&id) {
                Some(start) => start,
                None => {
                    // A cancelled queued ticket never owned a running slot.
                    let pos = s.tenants[t].queue.iter().position(|w| w.id == id).unwrap();
                    let stale = s.tenants[t].queue.remove(pos);
                    s.waiting -= 1;
                    drop(s);
                    drop(stale); // dropping a sender can invoke a waker
                    return;
                }
            },
        };
        if let Some(ages) = &mut s.tenants[t].ages {
            let count = ages.starts.get_mut(&start).unwrap();
            *count -= 1;
            if *count == 0 {
                ages.starts.remove(&start);
            }
        }
        // Adjust before promotion so a cut cannot leak a replacement slot.
        if !matches!(self.feedback, Feedback::Fixed) {
            let saturated = s.upstream_used[u] == s.upstream_limits[u] && s.active < s.limit;
            let State {
                controls,
                upstream_limits,
                ..
            } = &mut *s;
            if let Some(controller) = &mut controls[u] {
                controller.observe(&mut upstream_limits[u], epoch, saturated, &self.feedback);
            }
        }
        s.active -= 1;
        s.upstream_used[u] -= 1;
        s.tenants[t].used -= 1;
        s.tenants[t].by_route[u] -= 1;
        let notifications = s.dispatch();
        drop(s);
        for (wake, wait) in notifications {
            // The receiver may have gone away after promotion. Its own ticket
            // then releases the reserved slot, even when never polled again.
            let _ = wake.send(wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::{pending, ready};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Wake, Waker};
    use std::time::Duration;

    fn pool() -> AdaptivePool {
        AdaptivePool::new(
            1,
            vec![1],
            vec![Tenant {
                base: 1,
                max: 1,
                queue: 2,
                weight: 1,
                routes: vec![1],
            }],
        )
        .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn queue_wait_ends_at_promotion_even_before_first_poll() {
        let p = pool();
        let deadline = Instant::now() + Duration::from_secs(1);
        let first = p
            .try_start_with_wait(0, 0, deadline, |wait| ready(Ok::<_, ()>(wait)))
            .unwrap();
        let next = p
            .try_start_with_wait(0, 0, deadline, |wait| {
                assert_eq!(p.snapshot().active, 1);
                ready(Ok::<_, ()>(wait))
            })
            .unwrap();
        tokio::time::advance(Duration::from_millis(7)).await;
        assert_eq!(first.await, Ok(None));
        tokio::time::advance(Duration::from_millis(11)).await;
        assert_eq!(next.await, Ok(Some(Duration::from_millis(7))));
        drained(&p);
    }

    #[tokio::test(start_paused = true)]
    async fn completion_releases_the_slot_before_collection() {
        let p = pool();
        let deadline = Instant::now() + Duration::from_secs(1);
        let call = p
            .try_start(0, 0, deadline, || ready(Ok::<_, ()>(())))
            .unwrap();
        let mut jobs = tokio::task::JoinSet::new();
        let (tx, rx) = oneshot::channel();
        jobs.spawn(async move {
            call.await.unwrap();
            tx.send(()).unwrap();
        });
        rx.await.unwrap();
        assert_eq!(jobs.len(), 1);
        drained(&p);
        let next = p
            .try_start_with_wait(0, 0, deadline, |wait| ready(Ok::<_, ()>(wait)))
            .unwrap();
        assert_eq!(next.await, Ok(None));
        jobs.join_next().await.unwrap().unwrap();
        drained(&p);
    }

    fn drained(p: &AdaptivePool) {
        assert_eq!(p.snapshot(), pool().snapshot());
        let state = p.0.lock().unwrap();
        assert_eq!(state.waiting, 0);
        assert!(state.promoted.is_empty());
    }

    struct Probe(AdaptivePool, AtomicUsize);
    impl Wake for Probe {
        fn wake(self: Arc<Self>) {
            assert!(
                self.0.0.try_lock().is_ok(),
                "scheduler lock held during wake"
            );
            self.1.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[derive(Clone, Copy)]
    enum Cancel {
        Queued,
        Reserved,
        Notified,
        Running,
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_hands_off_exactly_once() {
        use Cancel::*;
        for phase in [Queued, Reserved, Notified, Running] {
            let p = pool();
            let at = Instant::now() + Duration::from_secs(1);
            let first = p.try_start(0, 0, at, pending::<Result<(), ()>>).unwrap();
            let started = std::cell::Cell::new(false);
            let mut target = Box::pin(
                p.try_start(0, 0, at, || {
                    assert_eq!(p.snapshot().active, 1);
                    started.set(true);
                    pending::<Result<(), ()>>()
                })
                .unwrap(),
            );
            let successor = p.try_start(0, 0, at, || ready(Ok::<_, ()>(42))).unwrap();
            let probe = Arc::new(Probe(p.clone(), AtomicUsize::new(0)));
            let waker = Waker::from(probe.clone());
            let mut cx = Context::from_waker(&waker);
            assert!(target.as_mut().poll(&mut cx).is_pending());
            match phase {
                Queued => {
                    drop(target);
                    assert_eq!(p.snapshot().queued, [1]);
                    drop(first);
                }
                Reserved => {
                    // Intercept only the delivery. The real release path still
                    // reserves the target and publishes its ticket ID.
                    let (tx, rx) = oneshot::channel();
                    let delayed = {
                        let mut s = p.0.lock().unwrap();
                        std::mem::replace(&mut s.tenants[0].queue[0].wake, tx)
                    };
                    drop(first);
                    rx.await.unwrap();
                    assert_eq!(p.snapshot().queued, [1]);
                    drop(target);
                    assert!(delayed.send(Duration::ZERO).is_err());
                }
                Notified | Running => {
                    drop(first);
                    assert_eq!(probe.1.load(Ordering::Relaxed), 1);
                    if matches!(phase, Running) {
                        assert!(target.as_mut().poll(&mut cx).is_pending());
                    }
                    drop(target);
                }
            }
            assert_eq!(started.get(), matches!(phase, Running));
            assert_eq!(p.snapshot().active, 1);
            assert_eq!(p.snapshot().queued, [0]);
            assert_eq!(p.0.lock().unwrap().promoted.len(), 1);
            assert_eq!(successor.await, Ok(42));
            drained(&p);
        }
    }

    #[cfg(panic = "unwind")]
    #[tokio::test(start_paused = true)]
    async fn unwinding_operation_releases_its_grant() {
        let p = pool();
        let at = Instant::now() + Duration::from_secs(1);
        let job = p
            .try_start(0, 0, at, || -> std::future::Ready<Result<(), ()>> {
                panic!("operation failed")
            })
            .unwrap();
        let next = p.try_start(0, 0, at, || ready(Ok::<_, ()>(()))).unwrap();
        assert!(tokio::spawn(job).await.unwrap_err().is_panic());
        next.await.unwrap();
        drained(&p);
    }
}

#[cfg(test)]
mod memory;
