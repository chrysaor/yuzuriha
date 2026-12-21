//! Reconstruct occupancy from live requests, without the scheduler's counters.
use std::{
    future::pending,
    pin::Pin,
    task::{Context, Waker},
};
use tokio::time::{Duration, Instant, advance};
use yuzuriha::{AdaptivePool, AdmissionError, Failure, Snapshot, Tenant};

type Job = Pin<Box<dyn Future<Output = Result<(), Failure<()>>>>>;
struct Call {
    tenant: usize,
    route: usize,
    until: Instant,
    active: bool,
    started: std::rc::Rc<std::cell::Cell<bool>>,
    job: Job,
}
struct Model {
    cfg: Vec<Tenant>,
    calls: Vec<Call>,
    cursor: usize,
}
const LIMIT: usize = 5;
const UP: [usize; 2] = [2, 5];
impl Model {
    fn snapshot(&self) -> Snapshot {
        let n = self.cfg.len();
        let mut s = Snapshot {
            active: 0,
            by_tenant: vec![0; n],
            by_upstream: vec![0; 2],
            by_route: vec![vec![0; 2]; n],
            above_base: vec![0; n],
            queued: vec![0; n],
        };
        for c in &self.calls {
            if c.active {
                s.active += 1;
                s.by_tenant[c.tenant] += 1;
                s.by_upstream[c.route] += 1;
                s.by_route[c.tenant][c.route] += 1;
            } else {
                s.queued[c.tenant] += 1;
            }
        }
        for (i, t) in self.cfg.iter().enumerate() {
            s.above_base[i] = s.by_tenant[i].saturating_sub(t.base);
        }
        s
    }
    fn fits(&self, s: &Snapshot, t: usize, u: usize) -> bool {
        s.active < LIMIT
            && s.by_tenant[t] < self.cfg[t].max
            && s.by_upstream[u] < UP[u]
            && s.by_route[t][u] < self.cfg[t].routes[u]
    }
    fn winner(&self) -> Option<usize> {
        let s = self.snapshot();
        // Rank every feasible call, breaking ties by rotation and arrival.
        // Small counts and weights from {1,2,3,u32::MAX} keep distinct
        // ratios well separated in f64 for this bounded oracle.
        let rank = |c: &Call| {
            let i = c.tenant;
            let t = &self.cfg[i];
            let used = s.by_tenant[i];
            let share = if used < t.base {
                (used + 1) as f64 / t.base as f64
            } else {
                (used - t.base + 1) as f64 / f64::from(t.weight)
            };
            (
                used >= t.base,
                share,
                (i + self.cfg.len() - self.cursor) % self.cfg.len(),
            )
        };
        self.calls
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                !c.active && c.until > Instant::now() && self.fits(&s, c.tenant, c.route)
            })
            .min_by(|(_, a), (_, b)| rank(a).partial_cmp(&rank(b)).unwrap())
            .map(|(i, _)| i)
    }
    fn remove(&mut self, i: usize) {
        drop(self.calls.remove(i));
        while let Some(j) = self.winner() {
            self.calls[j].active = true;
            self.cursor = (self.calls[j].tenant + 1) % self.cfg.len();
        }
    }
    fn submit(&mut self, p: &AdaptivePool, t: usize, u: usize, until: Instant, step: usize) {
        let s = self.snapshot();
        let active = self.fits(&s, t, u);
        let expected = if until <= Instant::now() {
            Some(AdmissionError::Expired)
        } else if self.cfg[t].routes[u] == 0 {
            Some(AdmissionError::Disabled)
        } else if !active && s.queued[t] == self.cfg[t].queue {
            Some(AdmissionError::QueueFull)
        } else {
            None
        };
        let started = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = started.clone();
        let job = p.try_start(t, u, until, move || {
            flag.set(true);
            pending::<Result<(), ()>>()
        });
        assert_eq!(job.as_ref().err().copied(), expected, "admission at {step}");
        if let Ok(job) = job {
            self.calls.push(Call {
                tenant: t,
                route: u,
                until,
                active,
                started,
                job: Box::pin(job),
            });
        }
    }
    fn check(&mut self, p: &AdaptivePool, seed: u64, step: usize) {
        let s = self.snapshot();
        assert_eq!(p.snapshot(), s, "seed {seed}, step {step}");
        assert!(s.active <= LIMIT && self.winner().is_none());
        for (t, cfg) in self.cfg.iter().enumerate() {
            assert!(s.queued[t] <= cfg.queue && s.by_tenant[t] <= cfg.max);
            assert_eq!(s.by_route[t].iter().sum::<usize>(), s.by_tenant[t]);
            for (u, &cap) in cfg.routes.iter().enumerate() {
                assert!(s.by_route[t][u] <= cap);
            }
        }
        for (u, cap) in UP.into_iter().enumerate() {
            assert!(s.by_upstream[u] <= cap);
            assert_eq!(
                s.by_route.iter().map(|row| row[u]).sum::<usize>(),
                s.by_upstream[u]
            );
        }
        // Distinguish jobs on the same route even when their counts match.
        for c in &mut self.calls {
            if c.until > Instant::now() && (step < 15 || step % 4 != 1) {
                assert!(
                    c.job
                        .as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                assert_eq!(
                    c.started.get(),
                    c.active,
                    "grant at seed {seed}, step {step}"
                );
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn replay_small_policies() {
    for seed in 1..=12u64 {
        let tenant = |base, weight, queue, routes| Tenant {
            base,
            max: LIMIT,
            weight,
            queue,
            routes,
        };
        let cfg = vec![
            tenant(2, 1, 6, vec![2, 5]),
            tenant(1, if seed % 2 == 0 { 1 } else { 3 }, 6, vec![1, 5]),
            tenant(0, if seed % 3 == 0 { u32::MAX } else { 2 }, 5, vec![0, 3]),
            tenant(2, 1, 0, vec![1, 0]),
        ];
        let p = AdaptivePool::new(LIMIT, UP.to_vec(), cfg.clone()).unwrap();
        let mut m = Model {
            cfg,
            calls: vec![],
            cursor: 0,
        };
        let mut state = seed;
        let mut draw = |n: u64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((state >> 32) % n) as usize
        };
        for step in 0..500 {
            match step {
                0..=7 => m.submit(&p, 0, 1, Instant::now() + Duration::from_secs(1), step),
                8..=10 => m.submit(&p, 1, 1, Instant::now() + Duration::from_secs(1), step),
                11..=14 => m.remove(0),
                _ => match draw(10) {
                    0 => advance(Duration::from_millis(1)).await,
                    1..=4 if !m.calls.is_empty() => m.remove(draw(m.calls.len() as u64)),
                    _ => m.submit(
                        &p,
                        draw(4),
                        draw(2),
                        Instant::now() + Duration::from_millis(draw(10) as u64),
                        step,
                    ),
                },
            }
            m.check(&p, seed, step);
        }
        while !m.calls.is_empty() {
            m.remove(0);
            m.check(&p, seed, 500);
        }
        assert_eq!(p.snapshot().active, 0);
    }
}
