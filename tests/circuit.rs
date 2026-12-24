use tokio::time::{Duration, Instant, advance};
use yuzuriha::circuit::{Admission, Breaker, Permit, Policy, Rejected, Waiting};

const COOL: Duration = Duration::from_millis(25);
const QUEUE: Policy = Policy::DuringProbe {
    total: 2,
    per_tenant: 1,
};

fn deadline() -> Instant {
    Instant::now() + Duration::from_millis(100)
}
fn ready(b: &Breaker) -> Permit {
    let Admission::Ready(p) = b.try_acquire(0, deadline()).unwrap() else {
        panic!()
    };
    p
}
fn wait(b: &Breaker, tenant: usize) -> Waiting {
    let Admission::Waiting(w) = b.try_acquire(tenant, deadline()).unwrap() else {
        panic!()
    };
    w
}
fn tripped(policy: Policy) -> Breaker {
    let b = Breaker::new(3.try_into().unwrap(), COOL, policy);
    for _ in 0..3 {
        ready(&b).failure();
    }
    b
}

#[tokio::test(start_paused = true)]
async fn isolation_cooldown_and_stale_completions() {
    let b = Breaker::new(3.try_into().unwrap(), COOL, Policy::Reject);
    let peer = Breaker::new(1.try_into().unwrap(), COOL, Policy::Reject);
    let stale_ok = ready(&b);
    let stale_err = ready(&b);
    ready(&b).failure();
    ready(&b).failure();
    ready(&b).success();
    for _ in 0..3 {
        ready(&b).failure();
    }
    stale_ok.success();
    assert!(!ready(&peer).is_probe());
    advance(COOL - Duration::from_micros(1)).await;
    assert_eq!(b.try_acquire(0, deadline()).err(), Some(Rejected::Blocked));
    advance(Duration::from_micros(1)).await;
    let p = ready(&b);
    assert!(p.is_probe());
    assert_eq!(
        b.clone().try_acquire(0, deadline()).err(),
        Some(Rejected::Blocked)
    );
    p.failure();
    assert_eq!(b.try_acquire(0, deadline()).err(), Some(Rejected::Blocked));
    advance(COOL).await;
    ready(&b).success();
    stale_err.failure();
    ready(&b).failure();
    ready(&b).failure();
    assert!(!ready(&b).is_probe());
}

#[tokio::test(start_paused = true)]
async fn probe_loss_detaches_waiters_before_replacement() {
    let b = tripped(QUEUE);
    assert_eq!(b.try_acquire(0, deadline()).err(), Some(Rejected::Blocked));
    advance(COOL).await;
    let p = ready(&b);
    let old = wait(&b, 0);
    let pending = tokio::spawn(wait(&b, 1).dispatch(drop));
    tokio::task::yield_now().await;
    let now = Instant::now();
    p.failure();
    assert_eq!(pending.await.unwrap(), Err(Rejected::Reopened));
    assert_eq!(Instant::now(), now);
    assert_eq!(b.waiting(), 0);
    advance(COOL).await;
    let p = ready(&b);
    let abandoned = wait(&b, 1);
    drop(async move { p.success() });
    let replacement = ready(&b);
    assert!(replacement.is_probe());
    let current = wait(&b, 1);
    replacement.success();
    for ticket in [old, abandoned] {
        assert_eq!(ticket.dispatch(drop).await, Err(Rejected::Reopened));
    }
    current.dispatch(drop).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn bounds_and_fifo_span_failed_probes_without_holding_lock_during_dispatch() {
    let b = tripped(Policy::WhileOpen {
        total: 2,
        per_tenant: 1,
    });
    let head = wait(&b, 0);
    assert_eq!(b.try_acquire(0, deadline()).err(), Some(Rejected::Full));
    let tail = wait(&b, 1);
    assert_eq!(b.try_acquire(2, deadline()).err(), Some(Rejected::Full));
    advance(COOL).await;
    ready(&b).failure();
    advance(COOL).await;
    ready(&b).success();
    let mut pending = Box::pin(tail.dispatch(|p| {
        assert!(!p.is_probe());
        p.success()
    }));
    tokio::select! { biased;
        _ = &mut pending => panic!("skipped head"),
        _ = std::future::ready(()) => {}
    }
    head.dispatch(|p| {
        assert_eq!(b.waiting(), 2);
        p.success()
    })
    .await
    .unwrap();
    pending.await.unwrap();
    assert_eq!(b.waiting(), 0);
}

#[tokio::test(start_paused = true)]
async fn unpolled_drop_cancelled_head_and_deadline_release_capacity() {
    let b = tripped(QUEUE);
    advance(COOL).await;
    assert_eq!(
        b.try_acquire(0, Instant::now()).err(),
        Some(Rejected::Expired)
    );
    let probe = ready(&b);
    drop(wait(&b, 0).dispatch(drop));
    let head = wait(&b, 0);
    let tail = wait(&b, 1);
    probe.success();
    drop(head);
    tail.dispatch(drop).await.unwrap();
    for _ in 0..3 {
        ready(&b).failure();
    }
    advance(COOL).await;
    let probe = ready(&b);
    let expired = wait(&b, 0);
    let active = wait(&b, 1);
    assert_eq!(active.dispatch(drop).await, Err(Rejected::Expired));
    probe.success();
    assert_eq!(expired.dispatch(drop).await, Err(Rejected::Expired));
    assert_eq!(b.waiting(), 0);
}

#[test]
fn concurrent_arrivals_share_one_probe() {
    let b = Breaker::new(1.try_into().unwrap(), Duration::ZERO, QUEUE);
    ready(&b).failure();
    let barrier = std::sync::Barrier::new(8);
    let results = std::thread::scope(|s| {
        let joins: Vec<_> = (0..8)
            .map(|i| {
                let b = b.clone();
                let gate = &barrier;
                s.spawn(move || {
                    gate.wait();
                    b.try_acquire(i, Instant::now() + Duration::from_secs(10))
                })
            })
            .collect();
        joins
            .into_iter()
            .map(|j| j.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r,Ok(Admission::Ready(p)) if p.is_probe()))
            .count(),
        1
    );
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Err(Rejected::Full)))
            .count(),
        5
    );
    assert_eq!(b.waiting(), 2);
    drop(results);
    assert_eq!(b.waiting(), 0);
    assert!(ready(&b).is_probe());
}
