//! Host identity and occupancy checks with no external services.
use std::future::{pending, ready};
use tokio::time::{Duration, Instant, advance};
use yuzuriha::{AdaptivePool, AdmissionError, Tenant};

fn policy() -> AdaptivePool {
    let hot = Tenant {
        base: 1,
        max: 3,
        weight: 1,
        queue: 4,
        routes: vec![2, 1],
    };
    let peer = Tenant {
        base: 1,
        max: 2,
        weight: 1,
        queue: 2,
        routes: vec![0, 2],
    };
    AdaptivePool::new(3, vec![2, 2], vec![hot, peer]).unwrap()
}

#[tokio::test(start_paused = true)]
async fn unknown_or_disabled_identity_never_invokes_the_operation() {
    let p = policy();
    let empty = p.snapshot();
    let at = Instant::now() + Duration::from_secs(5);
    for (t, u, error) in [
        (usize::MAX, 0, AdmissionError::UnknownRoute),
        (1, usize::MAX, AdmissionError::UnknownRoute),
        (1, 0, AdmissionError::Disabled),
    ] {
        let job = p.try_start(t, u, at, || -> std::future::Ready<Result<(), ()>> {
            panic!("denied operation called")
        });
        assert_eq!(job.err(), Some(error));
        assert_eq!(p.snapshot(), empty);
    }
}

#[tokio::test(start_paused = true)]
async fn bounded_churn_leaves_a_feasible_slot_for_the_returning_peer() {
    let p = policy();
    let empty = p.snapshot();
    let at = Instant::now() + Duration::from_secs(60);
    let stall = pending::<Result<(), ()>>;
    let stuck = [
        p.try_start(0, 0, at, stall).unwrap(),
        p.try_start(0, 0, at, stall).unwrap(),
    ];
    let borrowed = p.try_start(0, 1, at, stall).unwrap();
    let expired = p
        .try_start(0, 1, Instant::now() + Duration::from_secs(1), stall)
        .unwrap();
    advance(Duration::from_secs(1)).await;
    let backlog = p.try_start(0, 1, at, stall).unwrap();
    let peer = p.try_start(1, 1, at, || ready(Ok::<_, ()>(42))).unwrap();
    for _ in 0..128 {
        let a = p.try_start(0, 0, at, stall).unwrap();
        let b = p.try_start(0, 1, at, stall).unwrap();
        assert_eq!(
            p.try_start(0, 0, at, stall).err(),
            Some(AdmissionError::QueueFull)
        );
        let s = p.snapshot();
        assert_eq!(s.active, 3);
        assert_eq!(s.queued, [4, 1]);
        assert_eq!(s.by_tenant, [3, 0]);
        assert_eq!(s.by_upstream, [2, 1]);
        assert_eq!(s.by_route, [vec![2, 1], vec![0, 0]]);
        drop((a, b));
        assert_eq!(p.snapshot().queued, [2, 1]);
    }
    drop(borrowed);
    assert_eq!(p.snapshot().by_route, [vec![2, 0], vec![0, 1]]);
    assert_eq!(peer.await, Ok(42));
    assert_eq!(p.snapshot().by_route, [vec![2, 1], vec![0, 0]]);
    drop((stuck, expired, backlog));
    assert_eq!(p.snapshot(), empty);
}
