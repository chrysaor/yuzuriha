//! Single-producer admission experiment. No shared scheduler mutations.
use super::{SLOTS, TOTAL};
use std::time::Duration;
use yuzuriha::{AdaptivePool, Tenant, TenantPolicy};

const STEP: usize = 128;
const EXTRA: usize = 512;
const FLOOR: usize = SLOTS[0] - EXTRA;
const SLOW: Duration = Duration::from_millis(700);
const QUEUE: usize = 256;

pub(super) struct Governor {
    pub pool: AdaptivePool,
    fixed: bool,
    high: usize,
    memory: usize,
    loan: usize,
    fast: bool,
    slow: bool,
    peak_loan: usize,
    high_samples: usize,
    min_extra: usize,
    cuts: usize,
    rises: usize,
    missing: usize,
}

impl Governor {
    pub fn new(mode: &str) -> Self {
        let fixed = mode == "short";
        let policy = if fixed {
            TenantPolicy::Fixed
        } else {
            TenantPolicy::Dynamic { slow_after: SLOW }
        };
        let tenant = |base, max, queue| Tenant {
            base,
            max,
            queue,
            weight: 1,
            routes: vec![max],
        };
        let healthy = tenant(if fixed { SLOTS[0] } else { FLOOR }, SLOTS[0], QUEUE);
        let peer = tenant(SLOTS[1], SLOTS[1] + if fixed { 0 } else { EXTRA }, 0);
        Self {
            pool: AdaptivePool::with_policies(
                TOTAL,
                vec![TOTAL],
                vec![(healthy, TenantPolicy::Fixed), (peer, policy)],
            )
            .unwrap(),
            fixed,
            high: if mode == "pressure" { 256 } else { 384 },
            memory: EXTRA,
            loan: EXTRA,
            fast: false,
            slow: false,
            peak_loan: 0,
            high_samples: 0,
            min_extra: EXTRA,
            cuts: 0,
            rises: 0,
            missing: 0,
        }
    }

    pub fn feedback(&mut self, elapsed: Duration, ok: bool) {
        self.slow |= elapsed >= SLOW;
        self.fast |= ok && elapsed < SLOW;
    }

    pub fn sample(&mut self, rss_kib: Option<usize>) {
        let snapshot = self.pool.snapshot();
        self.peak_loan = self.peak_loan.max(snapshot.above_base[1]);
        if self.fixed {
            return;
        }
        match rss_kib {
            None => {
                self.missing += 1;
                self.memory = 0;
            }
            Some(k) if k >= self.high * 1024 => {
                self.high_samples += 1;
                self.memory = 0;
            }
            Some(k) if k <= (self.high - 32) * 1024 => {
                self.memory = (self.memory + STEP).min(EXTRA)
            }
            _ => {}
        }
        self.min_extra = self.min_extra.min(self.memory);
        if self.slow {
            self.cuts += usize::from(self.loan > 0);
            self.loan = 0;
        } else if self.fast && self.loan < EXTRA {
            self.rises += 1;
            self.loan += STEP;
        }
        self.fast = false;
        self.slow = false;
    }

    // Caller counts include unpolled grants, waiters and completed tasks
    // until reaped. A decrease is non-preemptive. Keep the protected floor
    // available during withdrawal even if old peer loans are still running.
    pub fn accepts(&self, tenant: usize, live: [usize; 2]) -> bool {
        if self.fixed {
            return live[tenant] < [SLOTS[0] + QUEUE, SLOTS[1]][tenant];
        }
        if tenant == 0 && live[0] < FLOOR {
            return true;
        }
        let caps = [FLOOR + self.memory, SLOTS[1] + self.loan.min(self.memory)];
        if self.memory == EXTRA && tenant == 0 {
            return live[0] < SLOTS[0] + QUEUE;
        }
        live[tenant] < caps[tenant] && live.iter().sum::<usize>() < FLOOR + SLOTS[1] + self.memory
    }

    pub fn finish(&self, mode: &str) {
        let s = self.pool.snapshot();
        assert_eq!(s.active, 0);
        assert_eq!(s.queued, [0, 0]);
        eprintln!(
            "policy,{mode},{},{},{},{},{},{},{},{}",
            self.peak_loan,
            self.cuts,
            self.rises,
            self.loan,
            self.high_samples,
            self.min_extra,
            self.memory,
            self.missing
        );
    }
}

pub(super) fn rss() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn withdrawal_leaves_active_grants_and_protected_floor_intact() {
        use tokio::time::{Instant, advance};
        let mut g = Governor::new("dynamic");
        let deadline = Instant::now() + Duration::from_secs(3);
        let reserve = |pool: &AdaptivePool, tenant| {
            pool.try_start(tenant, 0, deadline, || async { Ok::<_, ()>(()) })
        };
        let mut loans = (0..SLOTS[1] + EXTRA)
            .map(|_| reserve(&g.pool, 1).unwrap())
            .collect::<Vec<_>>();
        let protected = (0..FLOOR)
            .map(|_| reserve(&g.pool, 0).unwrap())
            .collect::<Vec<_>>();
        g.sample(Some(400 * 1024));
        assert_eq!(g.pool.snapshot().active, TOTAL);
        assert_eq!(g.peak_loan, EXTRA);
        assert!(!g.accepts(1, [FLOOR, loans.len()]));
        advance(SLOW).await;
        loans.pop();
        assert!(matches!(
            reserve(&g.pool, 1),
            Err(yuzuriha::AdmissionError::QueueFull)
        ));
        drop(loans);
        assert_eq!(g.pool.snapshot().active, FLOOR);
        drop(protected);
        g.finish("test");
    }
    #[test]
    fn pressure_and_recovery_are_bounded() {
        let mut g = Governor::new("dynamic");
        assert!(g.accepts(1, [FLOOR, 2559]));
        assert!(!g.accepts(1, [FLOOR, 2560]));
        g.sample(None);
        assert!(!g.accepts(1, [0, 2048]));
        assert!(g.accepts(0, [FLOOR - 1, 2560]));
        assert!(!g.accepts(0, [FLOOR, 2048]));
        g.sample(Some(370 * 1024));
        assert_eq!(g.memory, 0);
        for step in 1..=4 {
            g.sample(Some(352 * 1024));
            assert_eq!(g.memory, step * STEP);
            assert!(!g.accepts(1, [FLOOR + 1, 2048 + step * STEP - 1]));
        }
        g.sample(Some(384 * 1024));
        assert_eq!(g.memory, 0);
    }
    #[test]
    fn slow_wins_and_only_fast_success_reopens_loans() {
        let mut g = Governor::new("dynamic");
        g.feedback(SLOW, true);
        g.feedback(Duration::ZERO, true);
        g.sample(Some(1));
        assert!(!g.accepts(1, [0, 2048]));
        g.feedback(Duration::ZERO, false);
        g.sample(Some(1));
        assert_eq!(g.loan, 0);
        for i in 1..=5 {
            g.feedback(Duration::ZERO, true);
            g.sample(Some(1));
            assert_eq!(g.loan, (i * STEP).min(EXTRA));
        }
    }
}
