//! Controlled virtual-time fixture. No host I/O or wall-clock SLO claims.
use std::{
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
};
use tokio::time::{Duration, Instant, advance, sleep};
use yuzuriha::{AdaptivePool, AdmissionError, Failure, Tenant};

const PHASES: [&str; 6] = ["borrow", "return", "headers", "body", "cancel", "recovery"];
const CAP: usize = 8;
const BASE: usize = 4;
const TICK: Duration = Duration::from_millis(1);

#[derive(Default)]
struct Stats {
    offers: usize,
    rejected: usize,
    cancelled: usize,
    expired: usize,
    ok: usize,
    dispatch: Vec<u64>,
    healthy: Vec<u64>,
    peak: usize,
    borrowed: usize,
    queue: usize,
}
fn ms(t: Instant) -> u64 {
    t.elapsed().as_millis() as u64
}
fn q(values: &mut [u64], pct: usize) -> Option<u64> {
    values.sort_unstable();
    values
        .get((values.len() * pct).div_ceil(100).checked_sub(1)?)
        .copied()
}
struct Job {
    phase: usize,
    tenant: usize,
    arrival: Instant,
    healthy: bool,
    future: Pin<Box<dyn Future<Output = Result<(), Failure<()>>>>>,
}
struct Trial {
    pool: AdaptivePool,
    initial: yuzuriha::Snapshot,
    jobs: Vec<Job>,
    stats: Vec<[Rc<std::cell::RefCell<Stats>>; 2]>,
    returning: Option<Instant>,
    releases: usize,
    eligible: usize,
    regain: Option<(u64, usize)>,
}
impl Trial {
    fn new(queue: usize) -> Self {
        let cfg = Tenant {
            base: BASE,
            max: CAP,
            weight: 1,
            queue,
            routes: vec![4, 8],
        };
        let pool = AdaptivePool::new(CAP, vec![4, 8], vec![cfg.clone(), cfg]).unwrap();
        Self {
            initial: pool.snapshot(),
            pool,
            jobs: vec![],
            stats: PHASES.map(|_| Default::default()).into(),
            returning: None,
            releases: 0,
            eligible: 0,
            regain: None,
        }
    }
    fn observe(&mut self, phase: usize, queue: usize) {
        let s = self.pool.snapshot();
        assert!(s.active <= CAP && s.by_upstream[0] <= 4 && s.by_upstream[1] <= 8);
        assert_eq!(s.active, s.by_tenant.iter().sum::<usize>());
        for t in 0..2 {
            assert!(s.by_tenant[t] <= CAP && s.queued[t] <= queue);
            assert!(s.by_route[t][0] <= 4 && s.by_route[t][1] <= 8);
            assert_eq!(s.by_route[t].iter().sum::<usize>(), s.by_tenant[t]);
            let mut c = self.stats[phase][t].borrow_mut();
            c.peak = c.peak.max(s.by_tenant[t]);
            c.borrowed = c.borrowed.max(s.above_base[t]);
            c.queue = c.queue.max(s.queued[t]);
        }
        if phase == 1 && self.regain.is_none() && s.by_tenant[1] >= BASE {
            self.regain = Some((ms(self.returning.unwrap()), self.releases));
        }
    }
    fn offer(&mut self, phase: usize, t: usize, u: usize) {
        let arrival = Instant::now();
        let stats = self.stats[phase][t].clone();
        stats.borrow_mut().offers += 1;
        let dispatch = stats.clone();
        let healthy = u == 1 || !matches!(phase, 2 | 3);
        let work = self
            .pool
            .try_start(t, u, arrival + TICK * 32, move || async move {
                dispatch.borrow_mut().dispatch.push(ms(arrival));
                if !healthy && phase == 2 {
                    std::future::pending::<()>().await;
                }
                sleep(TICK * 2).await; // headers
                if !healthy {
                    std::future::pending::<()>().await;
                }
                sleep(TICK * 6).await; // body
                Ok::<_, ()>(())
            });
        match work {
            Ok(job) => self.jobs.push(Job {
                phase,
                tenant: t,
                arrival,
                healthy,
                future: Box::pin(job),
            }),
            Err(AdmissionError::QueueFull) => stats.borrow_mut().rejected += 1,
            Err(e) => panic!("unexpected {e}"),
        }
    }
    fn poll(&mut self, phase: usize, queue: usize) {
        let mut i = 0;
        while i < self.jobs.len() {
            let before = self.pool.snapshot();
            let result = self.jobs[i]
                .future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()));
            if let Poll::Ready(result) = result {
                let j = self.jobs.remove(i);
                {
                    let mut c = self.stats[j.phase][j.tenant].borrow_mut();
                    match result {
                        Ok(()) => {
                            assert!(j.healthy);
                            c.ok += 1;
                            c.healthy.push(ms(j.arrival));
                        }
                        Err(Failure::Deadline) => c.expired += 1,
                        Err(Failure::Upstream(())) => unreachable!(),
                    }
                }
                if phase == 1 && self.regain.is_none() && before.active == CAP && result.is_ok() {
                    self.releases += 1;
                    if before.queued[1] > 0 {
                        self.eligible += 1;
                    }
                }
                self.observe(phase, queue);
            } else {
                i += 1;
            }
        }
    }
}

async fn trial(queue: usize, span: usize) {
    let mut trial = Trial::new(queue);
    println!("trace=v1 span_ms={span} base=4 max=8 weight=1 queue={queue} routes=[4,8] global=8");
    for (phase, _) in PHASES.iter().enumerate() {
        if phase == 1 {
            trial.returning = Some(Instant::now());
        }
        for tick in 0..span {
            if phase == 4 && tick == 0 {
                for j in trial.jobs.drain(..) {
                    trial.stats[j.phase][j.tenant].borrow_mut().cancelled += 1;
                }
                assert_eq!(trial.pool.snapshot(), trial.initial);
            }
            trial.poll(phase, queue);
            // Both modes receive the same ordered trace. B arrives first
            // during the switch, even when A has a queued backlog.
            for t in if phase == 0 { [0, 0] } else { [1, 0] } {
                if phase == 5 && tick % 4 != 0 {
                    continue;
                }
                let route = if matches!(phase, 2 | 3) {
                    (tick + t) % 2
                } else {
                    1
                };
                trial.offer(phase, t, route);
                trial.observe(phase, queue);
            }
            trial.poll(phase, queue);
            advance(TICK).await;
        }
    }
    let drain = Instant::now();
    while !trial.jobs.is_empty() {
        assert!(ms(drain) < 40);
        trial.poll(5, queue);
        if !trial.jobs.is_empty() {
            advance(TICK).await;
        }
    }
    assert_eq!(trial.pool.snapshot(), trial.initial);
    println!(
        "regain_ms_and_full_releases= {:?} eligible_queued_releases={:?} drain_ms={}",
        trial.regain,
        (queue > 0).then_some(trial.eligible),
        ms(drain)
    );
    for (i, rows) in trial.stats.iter().enumerate() {
        for (t, row) in rows.iter().enumerate() {
            let mut c = row.borrow_mut();
            assert_eq!(c.offers, c.cancelled + c.expired + c.ok + c.rejected);
            let delays = q(&mut c.dispatch, 99);
            let latency = [50, 95, 99].map(|p| q(&mut c.healthy, p));
            println!(
                "phase={} tenant={t} offered={} ok={} expired={} cancelled={} rejected={} peak_active={} peak_borrowed={} peak_queue={} dispatch_p99_ms={delays:?} healthy_p50_p95_p99_ms={latency:?}",
                PHASES[i],
                c.offers,
                c.ok,
                c.expired,
                c.cancelled,
                c.rejected,
                c.peak,
                c.borrowed,
                c.queue
            );
        }
    }
    assert!(trial.regain.is_some());
    if queue > 0 {
        assert_eq!(trial.eligible, BASE);
    }
    assert!(trial.stats[5].iter().all(|c| c.borrow().ok > 0));
    assert!(trial.stats[3].iter().any(|c| c.borrow().cancelled > 0));
}

#[tokio::main(flavor = "current_thread", start_paused = true)]
async fn main() {
    for queue in [0, 8] {
        trial(queue, 400).await;
    }
}
#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn short_handoff() {
    for queue in [0, 8] {
        trial(queue, 48).await;
    }
}
