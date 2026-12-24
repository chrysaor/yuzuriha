use std::{future::pending, time::Duration};
use tokio::time::{Instant, advance};
use yuzuriha::{AdaptivePool, AdmissionError, ConfigError, Tenant, TenantPolicy};

const SLOW: Duration = Duration::from_millis(20);

fn tenant(queue: usize) -> Tenant {
    Tenant {
        base: 1,
        max: 3,
        weight: 1,
        queue,
        routes: vec![3],
    }
}

fn pool(queue: usize) -> AdaptivePool {
    AdaptivePool::with_policies(
        3,
        vec![3],
        vec![
            (tenant(queue), TenantPolicy::Dynamic { slow_after: SLOW }),
            (tenant(0), TenantPolicy::Fixed),
        ],
    )
    .unwrap()
}

fn offer(
    pool: &AdaptivePool,
    t: usize,
) -> Result<impl Future<Output = Result<(), yuzuriha::Failure<()>>> + use<>, AdmissionError> {
    pool.try_start(t, 0, Instant::now() + Duration::from_secs(1), pending)
}

#[tokio::test(start_paused = true)]
async fn slow_grants_stop_borrowing_without_revoking_existing_work() {
    let p = pool(0);
    let empty = p.snapshot();
    let first = offer(&p, 0).unwrap();
    let second = offer(&p, 0).unwrap();
    advance(SLOW - Duration::from_millis(1)).await;
    assert!(offer(&p, 0).is_ok());
    advance(Duration::from_millis(1)).await;
    assert_eq!(offer(&p, 0).err(), Some(AdmissionError::QueueFull));
    assert_eq!(p.snapshot().by_tenant, [2, 0]);
    let peer = offer(&p, 1).unwrap();
    drop(first);
    assert_eq!(offer(&p, 0).err(), Some(AdmissionError::QueueFull));
    drop(second);
    advance(SLOW).await;
    assert!(offer(&p, 1).is_ok());
    let fresh = offer(&p, 0).unwrap();
    assert!(offer(&p, 0).is_ok());
    drop((fresh, peer));
    assert_eq!(p.snapshot(), empty);
}

#[test]
fn invalid_dynamic_policy_is_rejected_at_construction() {
    for (base, slow_after) in [(0, SLOW), (1, Duration::ZERO)] {
        let mut cfg = tenant(1);
        cfg.base = base;
        let result = AdaptivePool::with_policies(
            3,
            vec![3],
            vec![
                (tenant(0), TenantPolicy::Fixed),
                (cfg, TenantPolicy::Dynamic { slow_after }),
            ],
        );
        assert!(matches!(result, Err(ConfigError::InvalidTenant(1))));
    }
}

#[tokio::test(start_paused = true)]
async fn promotion_starts_a_new_clock_and_cancellation_restores_borrowing() {
    let p = pool(4);
    let empty = p.snapshot();
    let first = offer(&p, 0).unwrap();
    advance(SLOW).await;
    let cancelled = offer(&p, 0).unwrap();
    let promoted = offer(&p, 0).unwrap();
    let other = offer(&p, 0).unwrap();
    drop(cancelled);
    assert_eq!(p.snapshot().queued, [2, 0]);
    advance(SLOW).await;
    drop(first);
    assert_eq!(p.snapshot().active, 2);
    assert_eq!(p.snapshot().queued, [0, 0]);
    advance(SLOW).await;
    let next = offer(&p, 0).unwrap();
    drop(promoted);
    assert_eq!(p.snapshot().queued, [1, 0]);
    drop(other);
    assert_eq!(p.snapshot().active, 1);
    assert_eq!(p.snapshot().queued, [0, 0]);
    drop(next);
    assert_eq!(p.snapshot(), empty);
}

#[tokio::test(start_paused = true)]
async fn timeout_releases_the_slow_grant_and_dispatches_the_queue() {
    let p = pool(2);
    let empty = p.snapshot();
    let stall = tokio::spawn(offer(&p, 0).unwrap());
    advance(SLOW).await;
    let waiting = offer(&p, 0).unwrap();
    let peer = offer(&p, 0).unwrap();
    assert_eq!(p.snapshot().queued, [2, 0]);
    assert_eq!(stall.await.unwrap(), Err(yuzuriha::Failure::Deadline));
    assert_eq!(p.snapshot().active, 2);
    drop((waiting, peer));
    assert_eq!(p.snapshot(), empty);
}

#[tokio::test(start_paused = true)]
async fn one_slow_route_limits_only_its_tenant_and_out_of_order_drop_is_safe() {
    let mut cfg = tenant(0);
    cfg.routes = vec![2, 2];
    let p = AdaptivePool::with_policies(
        3,
        vec![2, 2],
        vec![
            (cfg.clone(), TenantPolicy::Dynamic { slow_after: SLOW }),
            (cfg, TenantPolicy::Fixed),
        ],
    )
    .unwrap();
    let empty = p.snapshot();
    let old = offer(&p, 0).unwrap();
    advance(SLOW / 2).await;
    let other_route = |t| {
        p.try_start(
            t,
            1,
            Instant::now() + Duration::from_secs(1),
            pending::<Result<(), ()>>,
        )
    };
    let young = other_route(0).unwrap();
    advance(SLOW / 2).await;
    drop(young);
    assert_eq!(other_route(0).err(), Some(AdmissionError::QueueFull));
    let peer = other_route(1).unwrap();
    drop(old);
    let fresh = offer(&p, 0).unwrap();
    assert!(other_route(0).is_ok());
    drop((peer, fresh));
    assert_eq!(p.snapshot(), empty);
}

#[tokio::test(start_paused = true)]
async fn symmetric_tenants_return_and_reborrow_idle_capacity() {
    let threshold = Duration::from_millis(50);
    for owner in [0, 1] {
        let peer = 1 - owner;
        for queue in [0, 4] {
            let cfg = Tenant {
                base: 8,
                max: 16,
                weight: 1,
                routes: vec![16],
                queue,
            };
            let policy = TenantPolicy::Dynamic {
                slow_after: threshold,
            };
            let p = AdaptivePool::with_policies(16, vec![16], vec![(cfg, policy); 2]).unwrap();
            let idle = p.snapshot();
            let oldest = offer(&p, owner).unwrap();
            advance(threshold - Duration::from_millis(1)).await;
            let mut fresh: Vec<_> = (0..15).map(|_| offer(&p, owner).unwrap()).collect();
            assert_eq!(p.snapshot().above_base[owner], 8);
            advance(Duration::from_millis(1)).await;
            assert_eq!(p.snapshot().active, 16);
            fresh.truncate(7);
            let waiting: Vec<_> = (0..queue).map(|_| offer(&p, owner).unwrap()).collect();
            assert_eq!(p.snapshot().queued[owner], queue);
            assert_eq!(offer(&p, owner).err(), Some(AdmissionError::QueueFull));
            let other: Vec<_> = (0..8).map(|_| offer(&p, peer).unwrap()).collect();
            assert_eq!(p.snapshot().by_tenant, [8, 8]);
            drop(other);
            assert_eq!(p.snapshot().active, 8);
            drop(oldest);
            assert_eq!(p.snapshot().queued[owner], 0);
            assert_eq!(p.snapshot().by_tenant[owner], 7 + queue);
            let borrowed: Vec<_> = (0..9 - queue).map(|_| offer(&p, owner).unwrap()).collect();
            assert_eq!(p.snapshot().above_base[owner], 8);
            drop((waiting, borrowed, fresh));
            assert_eq!(p.snapshot(), idle);
        }
    }
}
