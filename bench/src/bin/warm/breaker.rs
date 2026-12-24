//! Per-upstream admission in the single-process benchmark host.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::sync::Notify;
use tokio::time::{Duration, Instant};

const COOLDOWN: Duration = Duration::from_millis(25);

enum Phase {
    Closed(u8),
    Open(Instant),
    Probing,
}

struct Circuit {
    generation: u64,
    phase: Phase,
    waiting: VecDeque<(usize, Arc<Notify>)>,
}

impl Default for Circuit {
    fn default() -> Self {
        Self {
            generation: 0,
            phase: Phase::Closed(0),
            waiting: VecDeque::new(),
        }
    }
}

#[derive(Clone, Default)]
pub struct Breaker {
    circuit: Arc<Mutex<Circuit>>,
    probe_only: bool,
}

pub struct Permit {
    breaker: Breaker,
    generation: u64,
    pub probe: bool,
}

pub struct Waiting {
    breaker: Breaker,
    turn: Arc<Notify>,
}

impl Waiting {
    // The caller holds the FIFO turn until synchronous pool admission.
    pub async fn ready(&self, until: Instant) -> Result<Permit, &'static str> {
        loop {
            {
                let state = self.breaker.circuit.lock().unwrap();
                if Instant::now() >= until {
                    return Err("holdEnd");
                }
                if self.breaker.probe_only
                    && !state
                        .waiting
                        .iter()
                        .any(|(_, n)| Arc::ptr_eq(n, &self.turn))
                {
                    return Err("probeEnd");
                }
                if matches!(state.phase, Phase::Closed(_))
                    && state
                        .waiting
                        .front()
                        .is_some_and(|(_, n)| Arc::ptr_eq(n, &self.turn))
                {
                    return Ok(Permit {
                        breaker: self.breaker.clone(),
                        generation: state.generation,
                        probe: false,
                    });
                }
            }
            tokio::time::timeout_at(until, self.turn.notified())
                .await
                .map_err(|_| "holdEnd")?;
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut state = self.breaker.circuit.lock().unwrap();
        state.waiting.retain(|(_, n)| !Arc::ptr_eq(n, &self.turn));
        let wake = state.next_turn();
        drop(state);
        if let Some(turn) = wake {
            turn.notify_one();
        }
    }
}

impl Circuit {
    fn next_turn(&self) -> Option<Arc<Notify>> {
        if !matches!(self.phase, Phase::Closed(_)) {
            return None;
        }
        self.waiting.front().map(|(_, n)| n.clone())
    }
}

impl Breaker {
    pub fn new(probe_only: bool) -> Self {
        Self {
            probe_only,
            ..Default::default()
        }
    }

    pub fn hold(&self, tenant: usize, limit: usize) -> Result<Waiting, &'static str> {
        let mut state = self.circuit.lock().unwrap();
        if limit == 0 || (self.probe_only && !matches!(state.phase, Phase::Probing)) {
            return Err("blocked");
        }
        if state.waiting.iter().filter(|(t, _)| *t == tenant).count() >= limit {
            return Err("full");
        }
        let turn = Arc::new(Notify::new());
        state.waiting.push_back((tenant, turn.clone()));
        Ok(Waiting {
            breaker: self.clone(),
            turn,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.circuit.lock().unwrap().waiting.is_empty()
    }

    pub fn admit(&self) -> Option<Permit> {
        let mut state = self.circuit.lock().unwrap();
        let probe = match state.phase {
            Phase::Closed(_) if state.waiting.is_empty() => false,
            Phase::Open(until) if Instant::now() >= until => {
                state.phase = Phase::Probing;
                true
            }
            _ => return None,
        };
        Some(Permit {
            breaker: self.clone(),
            generation: state.generation,
            probe,
        })
    }
}

impl Permit {
    // Detach the entire cohort before another probe can be admitted.
    fn reopen(&self, mut state: std::sync::MutexGuard<'_, Circuit>, until: Instant) {
        state.generation += 1;
        state.phase = Phase::Open(until);
        if self.breaker.probe_only {
            let failed = std::mem::take(&mut state.waiting);
            drop(state);
            for (_, turn) in failed {
                turn.notify_one();
            }
        }
    }

    // Only completed upstream calls and dispatched timeouts count.
    pub fn complete(self, success: bool) {
        let mut state = self.breaker.circuit.lock().unwrap();
        if state.generation != self.generation {
            return;
        }
        match state.phase {
            Phase::Closed(_) if success => state.phase = Phase::Closed(0),
            Phase::Closed(ref mut count) if *count < 2 => *count += 1,
            Phase::Probing if success => {
                state.generation += 1;
                state.phase = Phase::Closed(0);
                let wake = state.next_turn();
                drop(state);
                if let Some(turn) = wake {
                    turn.notify_one();
                }
            }
            _ => {
                self.reopen(state, Instant::now() + COOLDOWN);
            }
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if self.probe {
            let state = self.breaker.circuit.lock().unwrap();
            if state.generation == self.generation {
                // Admission failed, work was dropped or the caller cancelled.
                // Release the probe reservation without counting a timeout.
                self.reopen(state, Instant::now());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::advance;

    #[tokio::test(start_paused = true)]
    async fn bounded_fifo_survives_failed_probe_and_cancelled_head() {
        let b = Breaker::default();
        trip(&b);
        let head = b.hold(0, 1).unwrap();
        assert!(b.hold(0, 1).is_err());
        let second = b.hold(1, 1).unwrap();
        let other = Breaker::default();
        assert!(other.admit().is_some());
        let until = Instant::now() + Duration::from_millis(90);
        advance(COOLDOWN).await;
        b.admit().unwrap().complete(false);
        let mut next = Box::pin(async move { second.ready(until).await });
        tokio::select! {
            biased;
            _ = &mut next => panic!("failed probe released a waiter"),
            _ = advance(COOLDOWN) => {}
        }
        b.admit().unwrap().complete(true);
        assert!(b.admit().is_none());
        tokio::select! {
            biased;
            _ = &mut next => panic!("skipped FIFO head"),
            _ = std::future::ready(()) => {}
        }
        drop(head);
        assert!(!next.await.unwrap().probe);
        assert!(b.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn unpolled_drop_and_expiry_do_not_consume_a_probe() {
        let b = Breaker::default();
        trip(&b);
        let until = Instant::now() + COOLDOWN;
        let ticket = b.hold(0, 1).unwrap();
        drop(async move { ticket.ready(until).await });
        let ticket = b.hold(0, 1).unwrap();
        let next = b.hold(1, 1).unwrap();
        assert!(ticket.ready(until).await.is_err());
        drop(ticket);
        let probe = b.admit().unwrap();
        assert!(probe.probe);
        probe.complete(true);
        assert!(next.ready(until).await.is_err());
        drop(next);
        assert!(b.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn probe_only_detaches_failed_and_dropped_cohorts() {
        let b = Breaker::new(true);
        trip(&b);
        assert_eq!(b.hold(0, 1).err(), Some("blocked"));
        advance(COOLDOWN).await;
        let first = b.admit().unwrap();
        let old = b.hold(0, 1).unwrap();
        let peer = b.hold(1, 1).unwrap();
        assert_eq!(b.hold(0, 1).err(), Some("full"));
        let until = Instant::now() + Duration::from_millis(50);
        let mut pending = Box::pin(peer.ready(until));
        tokio::select! {
            biased;
            _ = &mut pending => panic!("early admission"),
            _ = std::future::ready(()) => {}
        }
        first.complete(false);
        assert!(b.is_empty());
        assert_eq!(pending.await.err(), Some("probeEnd"));
        advance(COOLDOWN).await;
        let second = b.admit().unwrap();
        let abandoned = b.hold(0, 1).unwrap();
        drop(second);
        let third = b.admit().unwrap();
        let head = b.hold(0, 1).unwrap();
        let tail = b.hold(1, 1).unwrap();
        third.complete(true);
        assert_eq!(old.ready(until).await.err(), Some("probeEnd"));
        assert_eq!(abandoned.ready(until).await.err(), Some("probeEnd"));
        assert_eq!(b.hold(0, 1).err(), Some("blocked"));
        drop(head);
        assert!(!tail.ready(until).await.unwrap().probe);
        drop(tail);
        assert!(b.is_empty());
    }

    fn trip(b: &Breaker) {
        for _ in 0..3 {
            b.admit().unwrap().complete(false);
        }
        assert!(b.admit().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn isolates_routes_and_ignores_old_completions() {
        let b = Breaker::default();
        let peer = Breaker::default();
        let late_success = b.admit().unwrap();
        let late_failure = b.admit().unwrap();
        b.admit().unwrap().complete(false);
        b.admit().unwrap().complete(false);
        b.admit().unwrap().complete(true);
        trip(&b);
        late_success.complete(true);
        assert!(!peer.admit().unwrap().probe);
        advance(COOLDOWN - Duration::from_micros(1)).await;
        assert!(b.admit().is_none());
        advance(Duration::from_micros(1)).await;
        let probe = b.admit().unwrap();
        assert!(probe.probe && b.clone().admit().is_none());
        probe.complete(false);
        assert!(b.admit().is_none());
        advance(COOLDOWN).await;
        b.admit().unwrap().complete(true);
        late_failure.complete(false);
        trip(&b);
    }

    #[tokio::test(start_paused = true)]
    async fn dropped_probe_can_be_replaced_without_replaying_work() {
        let b = Breaker::default();
        trip(&b);
        advance(COOLDOWN).await;
        let permit = b.admit().unwrap();
        let unpolled = async move { permit.complete(true) };
        assert!(b.admit().is_none());
        drop(unpolled);
        let replacement = b.admit().unwrap();
        assert!(replacement.probe);
        drop(replacement);
        b.admit().unwrap().complete(true);
        assert!(!b.admit().unwrap().probe);
    }
}
