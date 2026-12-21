//! Host-side gauges and terminal outcomes with a deterministic workload.
use std::{
    future::{pending, ready},
    time::Duration,
};
use tokio::time::{Instant, interval};
use yuzuriha::{AdaptivePool, AdmissionError, Failure, Tenant};

#[derive(Debug, Default)]
struct Outcomes {
    offers: usize,
    rejected: usize,
    completed: usize,
    deadlines: usize,
    cancelled: usize,
    upstream_errors: usize,
}
impl Outcomes {
    fn finish(&mut self, result: Result<(), Failure<()>>) {
        match result {
            Ok(()) => self.completed += 1,
            Err(Failure::Deadline) => self.deadlines += 1,
            Err(Failure::Upstream(())) => self.upstream_errors += 1,
        }
    }
}

fn sample(pool: &AdaptivePool) {
    let s = pool.snapshot();
    for (tenant, active) in s.by_tenant.iter().enumerate() {
        println!(
            "tenant={tenant} active={active} queue={} borrowed={}",
            s.queued[tenant], s.above_base[tenant]
        );
    }
    for (upstream, active) in s.by_upstream.iter().enumerate() {
        println!("upstream={upstream} active={active}");
    }
}

#[tokio::main(flavor = "current_thread", start_paused = true)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let policy = Tenant {
        base: 1,
        max: 1,
        weight: 1,
        queue: 1,
        routes: vec![1],
    };
    let pool = AdaptivePool::new(1, vec![1], vec![policy])?;
    let idle = pool.snapshot();
    let mut ticks = interval(Duration::from_secs(1));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut counts = Outcomes::default();
    let submitted = Instant::now();
    let at = submitted + Duration::from_secs(5);
    counts.offers += 1;
    let held = pool.try_start(0, 0, at, pending::<Result<(), ()>>)?;
    counts.offers += 1;
    let queued_at = Instant::now();
    let waiting = pool.try_start(0, 0, at, move || {
        println!("submit_to_operation_ms={}", queued_at.elapsed().as_millis());
        ready(Ok(()))
    })?;
    counts.offers += 1;
    match pool.try_start(0, 0, at, pending::<Result<(), ()>>) {
        Err(AdmissionError::QueueFull) => counts.rejected += 1,
        _ => panic!("expected saturation"),
    }
    ticks.tick().await;
    sample(&pool);
    drop(held);
    counts.cancelled += 1;
    counts.finish(waiting.await);
    counts.offers += 1;
    counts.finish(pool.try_start(0, 0, at, || ready(Err(())))?.await);
    counts.offers += 1;
    let stalled = pool.try_start(
        0,
        0,
        submitted + Duration::from_millis(1500),
        pending::<Result<(), ()>>,
    )?;
    tokio::pin!(stalled);
    let result = loop {
        tokio::select! {
            result=&mut stalled=>break result,
            _=ticks.tick()=>sample(&pool),
        }
    };
    counts.finish(result);
    ticks.tick().await;
    sample(&pool);
    assert_eq!(pool.snapshot(), idle);
    assert_eq!(
        counts.offers,
        counts.rejected
            + counts.completed
            + counts.deadlines
            + counts.cancelled
            + counts.upstream_errors
    );
    println!("{counts:?}");
    Ok(())
}
