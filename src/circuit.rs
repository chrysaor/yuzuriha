//! Optional admission before a pool. Share one [Breaker] per upstream.
//! A breaker does not execute, time out or retry operations.

use std::{
    collections::VecDeque,
    fmt,
    num::NonZeroU32,
    sync::{Arc, Mutex},
};
use tokio::{
    sync::Notify,
    time::{Duration, Instant, timeout_at},
};

/// Behavior when the circuit cannot grant a normal call.
/// Limits apply to waiting callers only. A zero limit disables waiting.
#[derive(Clone, Copy, Debug)]
pub enum Policy {
    /// Refuse immediately, including while the single probe runs.
    Reject,
    /// Wait only behind an active probe. Detach waiters on probe loss.
    DuringProbe {
        /// Maximum waiters across this breaker.
        total: usize,
        /// Maximum waiters with the same tenant identifier.
        per_tenant: usize,
    },
    /// Also wait during cooldown and across failed probes. Only a fresh
    /// arrival can probe, so a quiet upstream can leave callers waiting
    /// until their admission deadlines.
    WhileOpen {
        /// Maximum waiters across this breaker.
        total: usize,
        /// Maximum waiters with the same tenant identifier.
        per_tenant: usize,
    },
}

/// Why circuit admission failed before dispatch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rejected {
    /// The admission deadline elapsed.
    Expired,
    /// The policy disallows waiting in this phase.
    Blocked,
    /// A tenant or global waiting limit was reached.
    Full,
    /// The probe failed, was dropped, or the circuit reopened before dispatch.
    Reopened,
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Expired => "circuit admission deadline elapsed",
            Self::Blocked => "circuit blocked admission",
            Self::Full => "circuit waiting limit reached",
            Self::Reopened => "circuit reopened before dispatch",
        })
    }
}
impl std::error::Error for Rejected {}

#[derive(Clone, Copy)]
enum Phase {
    Closed(u32),
    Open(Option<Instant>),
    Probing,
}

struct State {
    generation: u64,
    phase: Phase,
    queue: VecDeque<(usize, Arc<Notify>)>,
}

impl State {
    fn next(&self) -> Option<Arc<Notify>> {
        if !matches!(self.phase, Phase::Closed(_)) {
            return None;
        }
        self.queue.front().map(|(_, n)| n.clone())
    }
}

/// Cloneable, process-local circuit. Clones share the queue and failure history.
#[derive(Clone)]
pub struct Breaker {
    state: Arc<Mutex<State>>,
    threshold: NonZeroU32,
    cooldown: Duration,
    policy: Policy,
}

/// A synchronous reservation. Dropping it releases any queue or probe slot.
#[must_use]
pub enum Admission {
    /// Submit to the pool immediately.
    Ready(Permit),
    /// A FIFO place has been reserved before returning.
    Waiting(Waiting),
}

impl Breaker {
    /// Open after `threshold` consecutive reported failures. The first new
    /// arrival after `cooldown` is the only probe until it finishes or drops.
    pub fn new(threshold: NonZeroU32, cooldown: Duration, policy: Policy) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                generation: 0,
                phase: Phase::Closed(0),
                queue: VecDeque::new(),
            })),
            threshold,
            cooldown,
            policy,
        }
    }

    /// Snapshot of occupied waiting places.
    pub fn waiting(&self) -> usize {
        self.state.lock().unwrap().queue.len()
    }

    /// Reserve admission synchronously. Use a trusted tenant ID and set
    /// `until` to the earlier of the request deadline and the waiting cutoff.
    /// Pass the original request deadline to the pool separately.
    /// Queue work is linear in the configured waiting bound. No tenant
    /// history is retained once its last waiter leaves.
    pub fn try_acquire(&self, tenant: usize, until: Instant) -> Result<Admission, Rejected> {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        if now >= until {
            return Err(Rejected::Expired);
        }
        let probe = match state.phase {
            Phase::Closed(_) if state.queue.is_empty() => false,
            Phase::Open(since)
                if since.is_none_or(|start| now.duration_since(start) >= self.cooldown) =>
            {
                state.phase = Phase::Probing;
                true
            }
            _ => {
                let (total, per_tenant) = match self.policy {
                    Policy::DuringProbe { total, per_tenant }
                        if matches!(state.phase, Phase::Probing) =>
                    {
                        (total, per_tenant)
                    }
                    Policy::WhileOpen { total, per_tenant } => (total, per_tenant),
                    _ => return Err(Rejected::Blocked),
                };
                if state.queue.len() >= total
                    || state.queue.iter().filter(|(t, _)| *t == tenant).count() >= per_tenant
                {
                    return Err(Rejected::Full);
                }
                let turn = Arc::new(Notify::new());
                state.queue.push_back((tenant, turn.clone()));
                return Ok(Admission::Waiting(Waiting {
                    breaker: self.clone(),
                    turn,
                    until,
                }));
            }
        };
        Ok(Admission::Ready(Permit {
            breaker: self.clone(),
            generation: state.generation,
            probe,
        }))
    }
}

/// A FIFO reservation. Drive [Waiting::dispatch] promptly on a Tokio runtime
/// with time enabled or drop the ticket. An unpolled ticket has no background
/// timer and can hold up the queue even after its deadline.
#[must_use]
pub struct Waiting {
    breaker: Breaker,
    turn: Arc<Notify>,
    until: Instant,
}

impl Waiting {
    /// Wait for recovery, then call `submit` once outside the lock. Submit
    /// synchronously (e.g. pool.try_start) and await the returned job separately.
    /// Dropping the future releases the place even before its first poll.
    pub async fn dispatch<R>(self, submit: impl FnOnce(Permit) -> R) -> Result<R, Rejected> {
        let permit = loop {
            {
                let state = self.breaker.state.lock().unwrap();
                if Instant::now() >= self.until {
                    return Err(Rejected::Expired);
                }
                if !state.queue.iter().any(|(_, n)| Arc::ptr_eq(n, &self.turn)) {
                    return Err(Rejected::Reopened);
                }
                if state.next().is_some_and(|n| Arc::ptr_eq(&n, &self.turn)) {
                    break Permit {
                        breaker: self.breaker.clone(),
                        generation: state.generation,
                        probe: false,
                    };
                }
            }
            timeout_at(self.until, self.turn.notified())
                .await
                .map_err(|_| Rejected::Expired)?;
        };
        Ok(submit(permit))
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let wake = {
            let mut state = self.breaker.state.lock().unwrap();
            state.queue.retain(|(_, n)| !Arc::ptr_eq(n, &self.turn));
            state.next()
        };
        if let Some(turn) = wake {
            turn.notify_one();
        }
    }
}

/// Single-use admission. Drop without reporting on local rejection or
/// cancellation. A dropped probe permits immediate replacement.
#[must_use]
pub struct Permit {
    breaker: Breaker,
    generation: u64,
    probe: bool,
}

impl Permit {
    /// Whether this call tests recovery.
    pub fn is_probe(&self) -> bool {
        self.probe
    }

    /// Record an upstream success. A successful probe resumes FIFO dispatch.
    pub fn success(self) {
        self.finish(Some(true));
    }

    /// Record an upstream failure. A failed probe restarts cooldown.
    pub fn failure(self) {
        self.finish(Some(false));
    }

    fn finish(&self, result: Option<bool>) {
        let mut state = self.breaker.state.lock().unwrap();
        if state.generation != self.generation {
            return;
        }
        match (&mut state.phase, result) {
            (Phase::Closed(count), Some(true)) => *count = 0,
            (Phase::Closed(count), Some(false)) if *count < self.breaker.threshold.get() - 1 => {
                *count += 1
            }
            (Phase::Probing, Some(true)) => {
                state.generation = state.generation.wrapping_add(1);
                state.phase = Phase::Closed(0);
                let wake = state.next();
                drop(state);
                if let Some(turn) = wake {
                    turn.notify_one();
                }
            }
            _ => {
                state.generation = state.generation.wrapping_add(1);
                // Dropped probes may be replaced without a cooldown.
                state.phase = Phase::Open(result.map(|_| Instant::now()));
                if matches!(self.breaker.policy, Policy::DuringProbe { .. }) {
                    let detached = std::mem::take(&mut state.queue);
                    drop(state);
                    for (_, turn) in detached {
                        turn.notify_one();
                    }
                }
            }
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if self.probe {
            self.finish(None);
        }
    }
}
