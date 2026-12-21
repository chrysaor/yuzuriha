//! Admission-only benchmark. See bench/README.md for measurement boundaries.
use std::{
    future::pending,
    hint::black_box,
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant},
};
use tokio::{sync::Semaphore, time::Instant as Deadline};
use yuzuriha::{AdaptivePool, AdmissionError, Pool, Rejected, Tenant};
#[cfg(feature = "stats_alloc")]
#[global_allocator]
static ALLOC: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

fn policy(n: usize, r: usize, limit: usize, depth: usize) -> AdaptivePool {
    let t = Tenant {
        base: 0,
        max: limit,
        queue: depth,
        weight: 1,
        routes: vec![limit; r],
    };
    AdaptivePool::new(limit, vec![limit; r], vec![t; n]).unwrap()
}
fn allocs() -> usize {
    #[cfg(feature = "stats_alloc")]
    {
        ALLOC.stats().allocations
    }
    #[cfg(not(feature = "stats_alloc"))]
    {
        0
    }
}

struct Sample {
    name: &'static str,
    workers: usize,
    tenants: usize,
    routes: usize,
    depth: usize,
    blocked: usize,
    repeat: usize,
}
impl Sample {
    fn report(&self, mut times: Vec<u128>, elapsed: Duration, allocations: usize) {
        times.sort_unstable();
        let n = times.len();
        let q = |p: usize| times[(p * n).div_ceil(100) - 1];
        let alloc = if cfg!(feature = "stats_alloc") {
            format!("{:.4}", allocations as f64 / n as f64)
        } else {
            "null".into()
        };
        println!(
            r#"{{"case":"{}","workers":{},"tenants":{},"routes":{},"depth":{},"blocked":{},"repeat":{},"operations":{},"ops_s":{:.1},"p50_ns":{},"p95_ns":{},"p99_ns":{},"allocations_op":{}}}"#,
            self.name,
            self.workers,
            self.tenants,
            self.routes,
            self.depth,
            self.blocked,
            self.repeat,
            n,
            n as f64 / elapsed.as_secs_f64(),
            q(50),
            q(95),
            q(99),
            alloc
        );
    }
}

fn direct(s: Sample, count: usize) {
    let w = s.workers;
    let sem = Arc::new(Semaphore::new(w));
    let pool = Pool::new(w);
    let lane = pool.lane(w);
    let adaptive = policy(s.tenants, s.routes, w, 0);
    let empty = adaptive.snapshot();
    let at = Deadline::now() + Duration::from_secs(3600);
    let op = pending::<Result<(), ()>>;
    let held: Vec<_> = if s.name == "adaptive_reject" {
        (0..w)
            .map(|_| adaptive.try_start(0, 0, at, op).unwrap())
            .collect()
    } else {
        vec![]
    };
    let fixed: Vec<_> = if s.name == "fixed_reject" {
        (0..w).map(|_| lane.try_start(at, op).unwrap()).collect()
    } else {
        vec![]
    };
    let barrier = Barrier::new(w);
    let samples = thread::scope(|scope| {
        let mut jobs = vec![];
        for id in 0..w {
            let run = |id: usize| {
                let t = id % s.tenants;
                let u = id % s.routes;
                match s.name {
                    "semaphore" => drop(black_box(sem.clone().try_acquire_owned().unwrap())),
                    "fixed" => drop(black_box(lane.try_start(at, op).unwrap())),
                    "adaptive" | "periodic_snapshot" => {
                        drop(black_box(adaptive.try_start(t, u, at, op).unwrap()))
                    }
                    "adaptive_reject" => assert_eq!(
                        adaptive.try_start(t, u, at, op).err(),
                        Some(AdmissionError::QueueFull)
                    ),
                    "fixed_reject" => {
                        assert_eq!(lane.try_start(at, op).err(), Some(Rejected::LaneFull))
                    }
                    "snapshot" => drop(black_box(adaptive.snapshot())),
                    _ => unreachable!(),
                }
            };
            let barrier = &barrier;
            let observer = &adaptive;
            let periodic = s.name == "periodic_snapshot";
            jobs.push(scope.spawn(move || {
                let mut times = Vec::with_capacity(count);
                for _ in 0..count / 10 {
                    run(id);
                }
                barrier.wait();
                let before = allocs();
                barrier.wait();
                let start = Instant::now();
                for index in 0..count {
                    let now = Instant::now();
                    run(id);
                    if periodic && index % 64 == 0 {
                        drop(black_box(observer.snapshot()));
                    }
                    times.push(now.elapsed().as_nanos());
                }
                let end = Instant::now();
                barrier.wait();
                let after = allocs();
                barrier.wait();
                (times, start, end, after - before)
            }));
        }
        jobs.into_iter()
            .map(|j| j.join().unwrap())
            .collect::<Vec<_>>()
    });
    let start = samples.iter().map(|x| x.1).min().unwrap();
    let end = samples.iter().map(|x| x.2).max().unwrap();
    let allocations = samples[0].3;
    s.report(
        samples.into_iter().flat_map(|x| x.0).collect(),
        end - start,
        allocations,
    );
    drop((held, fixed));
    assert_eq!(adaptive.snapshot(), empty);
    assert_eq!(
        (sem.available_permits(), pool.available(), lane.available()),
        (w, w, w)
    );
}

fn queue(s: Sample, count: usize) {
    let mut caps = vec![2; s.routes];
    caps[0] = 1;
    let cfg = Tenant {
        base: 0,
        max: 2,
        queue: s.depth,
        weight: 1,
        routes: vec![2; s.routes],
    };
    let p = AdaptivePool::new(2, caps, vec![cfg; s.tenants]).unwrap();
    let empty = p.snapshot();
    let mut times = Vec::with_capacity(count);
    let mut allocations = 0;
    let mut elapsed = Duration::ZERO;
    let at = Deadline::now() + Duration::from_secs(3600);
    let op = pending::<Result<(), ()>>;
    for i in 0..count + count / 10 {
        let a = p.try_start(0, 0, at, op).unwrap();
        let b = p.try_start(0, 1, at, op).unwrap();
        let mut q: Vec<_> = (0..s.depth)
            .map(|j| Some(p.try_start(0, usize::from(j >= s.blocked), at, op).unwrap()))
            .collect();
        // Move the selected handle out before starting the clock.
        let target = match s.name {
            "promote" => Some(b),
            "cancel_front" => q[0].take(),
            "cancel_mid" => q[s.depth / 2].take(),
            "cancel_back" => q[s.depth - 1].take(),
            _ => unreachable!(),
        };
        let before = allocs();
        let now = Instant::now();
        drop(target);
        let dt = now.elapsed();
        let delta = allocs() - before;
        if i >= count / 10 {
            times.push(dt.as_nanos());
            elapsed += dt;
            allocations += delta;
        }
        let snap = p.snapshot();
        assert_eq!(snap.queued[0], s.depth - 1);
        assert_eq!(snap.active, 2);
        drop((q, a));
    }
    assert_eq!(p.snapshot(), empty);
    s.report(times, elapsed, allocations);
}

fn main() {
    let smoke = std::env::args().any(|x| x == "--smoke");
    let workers = std::env::var("WORKERS").map_or(4, |x| x.parse::<usize>().unwrap());
    assert!((1..=64).contains(&workers));
    for repeat in 1..=if smoke { 1 } else { 3 } {
        for (tenants, routes) in [(1, 2), (32, 2), (32, 16)] {
            for name in [
                "semaphore",
                "fixed",
                "adaptive",
                "fixed_reject",
                "adaptive_reject",
                "snapshot",
                "periodic_snapshot",
            ] {
                direct(
                    Sample {
                        name,
                        workers,
                        tenants,
                        routes,
                        depth: 0,
                        blocked: 0,
                        repeat,
                    },
                    if smoke { 20 } else { 10000 },
                );
            }
            for depth in [4, 64] {
                for blocked in [0, depth / 2, depth - 1] {
                    for name in ["promote", "cancel_front", "cancel_mid", "cancel_back"] {
                        queue(
                            Sample {
                                name,
                                workers: 1,
                                tenants,
                                routes,
                                depth,
                                blocked,
                                repeat,
                            },
                            if smoke { 10 } else { 500 },
                        );
                    }
                }
            }
        }
    }
}
