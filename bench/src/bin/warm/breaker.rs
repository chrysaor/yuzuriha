//! Per-upstream admission in the single-process benchmark host.
use std::sync::{Arc, Mutex};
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
}

impl Default for Circuit {
    fn default() -> Self {
        Self {
            generation: 0,
            phase: Phase::Closed(0),
        }
    }
}

#[derive(Clone, Default)]
pub struct Breaker(Arc<Mutex<Circuit>>);

pub struct Permit {
    breaker: Breaker,
    generation: u64,
    pub probe: bool,
}

impl Breaker {
    pub fn admit(&self) -> Option<Permit> {
        let mut state = self.0.lock().unwrap();
        let probe = match state.phase {
            Phase::Closed(_) => false,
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
    // Only completed upstream calls and dispatched timeouts count.
    pub fn complete(self, success: bool) {
        let mut state = self.breaker.0.lock().unwrap();
        if state.generation != self.generation {
            return;
        }
        match state.phase {
            Phase::Closed(_) if success => state.phase = Phase::Closed(0),
            Phase::Closed(ref mut count) if *count < 2 => *count += 1,
            Phase::Probing if success => {
                state.generation += 1;
                state.phase = Phase::Closed(0);
            }
            _ => {
                state.generation += 1;
                state.phase = Phase::Open(Instant::now() + COOLDOWN);
            }
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if self.probe {
            let mut state = self.breaker.0.lock().unwrap();
            if state.generation == self.generation {
                // Admission failed, work was dropped or the caller cancelled.
                // Release the probe reservation without counting a timeout.
                state.phase = Phase::Open(Instant::now());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::advance;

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
