use std::future::{pending, ready};
use tokio::time::{Duration, Instant, advance, sleep};
use yuzuriha::{
    AdaptivePool, AdmissionError, ConfigError, Failure, Tenant, TenantPolicy, UpstreamConfigError,
    UpstreamPolicy::{Dynamic, Fixed},
};

const TARGET: Duration = Duration::from_millis(20);

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn tenant() -> Tenant {
    Tenant {
        base: 1,
        max: 6,
        weight: 1,
        queue: 8,
        routes: vec![4, 4],
    }
}

fn pool(initial: usize) -> AdaptivePool {
    AdaptivePool::with_upstream_policies(
        6,
        vec![
            Dynamic {
                min: 1,
                initial,
                max: 4,
                target: TARGET,
            },
            Fixed(4),
        ],
        vec![(tenant(), TenantPolicy::Fixed); 2],
    )
    .unwrap()
}

fn fast(
    p: &AdaptivePool,
    t: usize,
    u: usize,
) -> impl Future<Output = Result<(), Failure<()>>> + use<> {
    p.try_start(t, u, deadline(), || ready(Ok(()))).unwrap()
}

async fn slow() -> Result<(), ()> {
    sleep(TARGET * 2).await;
    Ok(())
}

#[test]
fn validates_policies_without_changing_existing_constructors() {
    for invalid in [
        Fixed(0),
        Dynamic {
            min: 0,
            initial: 1,
            max: 2,
            target: TARGET,
        },
        Dynamic {
            min: 2,
            initial: 1,
            max: 2,
            target: TARGET,
        },
        Dynamic {
            min: 1,
            initial: 3,
            max: 2,
            target: TARGET,
        },
        Dynamic {
            min: 1,
            initial: 2,
            max: 7,
            target: TARGET,
        },
        Dynamic {
            min: 1,
            initial: 2,
            max: 2,
            target: Duration::ZERO,
        },
    ] {
        assert_eq!(
            AdaptivePool::with_upstream_policies(
                6,
                vec![Fixed(1), invalid],
                vec![(tenant(), TenantPolicy::Fixed)]
            )
            .err(),
            Some(UpstreamConfigError::InvalidUpstream(1))
        );
    }
    assert_eq!(
        AdaptivePool::with_upstream_policies(
            6,
            vec![Fixed(1)],
            vec![(tenant(), TenantPolicy::Fixed)]
        )
        .err(),
        Some(UpstreamConfigError::Pool(ConfigError::InvalidTenant(0)))
    );
    let p = AdaptivePool::new(6, vec![2, 3], vec![tenant()]).unwrap();
    assert_eq!(p.upstream_limit(0), Some(2));
    assert_eq!(p.upstream_limit(2), None);
}

#[tokio::test(start_paused = true)]
async fn healthy_saturation_promotes_into_new_capacity_and_respects_ceiling() {
    let p = pool(2);
    for limit in 2..=4 {
        let mut calls: std::collections::VecDeque<_> =
            (0..2 * limit).map(|i| fast(&p, i % 2, 0)).collect();
        for _ in 0..limit {
            assert_eq!(p.upstream_limit(0), Some(limit));
            calls.pop_front().unwrap().await.unwrap();
        }
        assert_eq!(p.upstream_limit(0), Some((limit + 1).min(4)));
        drop(calls);
        assert_eq!(p.snapshot().active, 0);
    }
    let p = pool(1);
    let a = fast(&p, 0, 0);
    let b = fast(&p, 0, 0);
    let c = fast(&p, 1, 0);
    assert_eq!(p.snapshot().queued, [1, 1]);
    a.await.unwrap();
    assert_eq!(p.snapshot().by_tenant, [1, 1]);
    assert_eq!(p.snapshot().queued, [0, 0]);
    drop((b, c));
    assert_eq!(p.snapshot().active, 0);
}

#[tokio::test(start_paused = true)]
async fn no_growth_without_headroom_or_saturation() {
    let p = pool(2);
    for _ in 0..5 {
        fast(&p, 0, 0).await.unwrap();
    }
    let peers: Vec<_> = (0..4).map(|_| fast(&p, 1, 1)).collect();
    let first = fast(&p, 0, 0);
    for _ in 0..4 {
        fast(&p, 0, 0).await.unwrap();
    }
    assert_eq!(p.upstream_limit(0), Some(2));
    assert_eq!(p.upstream_limit(1), Some(4));
    drop((first, peers));
}

#[tokio::test(start_paused = true)]
async fn cut_before_promotion_drains_old_grants_and_ignores_stale_results() {
    let p = pool(4);
    let a = p.try_start(0, 0, deadline(), slow).unwrap();
    let b = p.try_start(1, 0, deadline(), slow).unwrap();
    let c = fast(&p, 0, 0);
    let d = fast(&p, 1, 0);
    let waiting = p.try_start(0, 0, deadline(), slow).unwrap();
    a.await.unwrap();
    assert_eq!(p.upstream_limit(0), Some(2));
    assert_eq!(p.snapshot().by_upstream, [3, 0]);
    b.await.unwrap();
    assert_eq!(p.upstream_limit(0), Some(2));
    assert_eq!(p.snapshot().queued, [1, 0]);
    p.try_start(0, 1, deadline(), slow).unwrap().await.unwrap();
    assert_eq!(p.upstream_limit(1), Some(4));
    drop(c);
    assert_eq!(p.snapshot().by_upstream, [2, 0]);
    assert_eq!(p.snapshot().queued, [0, 0]);
    waiting.await.unwrap();
    assert_eq!(p.upstream_limit(0), Some(1));
    d.await.unwrap();
    assert_eq!(p.upstream_limit(0), Some(1));
    p.try_start(0, 0, deadline(), slow).unwrap().await.unwrap();
    assert_eq!(p.upstream_limit(0), Some(1));
    fast(&p, 0, 0).await.unwrap();
    assert_eq!(p.upstream_limit(0), Some(2));
}

#[tokio::test(start_paused = true)]
async fn wait_and_executor_delay_do_not_pollute_service_time() {
    let p = pool(1);
    let head = fast(&p, 0, 0);
    let tail = p
        .try_start_with_wait(0, 0, deadline(), |wait| {
            assert_eq!(wait, Some(TARGET * 3));
            ready(Ok::<_, ()>(()))
        })
        .unwrap();
    advance(TARGET * 3).await;
    drop(head);
    advance(TARGET * 3).await;
    tail.await.unwrap();
    assert_eq!(p.upstream_limit(0), Some(2));
}

#[tokio::test(start_paused = true)]
async fn only_dispatched_timeouts_with_enough_budget_reduce_capacity() {
    let p = pool(2);
    let a = fast(&p, 0, 0);
    let b = fast(&p, 0, 0);
    let timeout = |budget| {
        p.try_start(0, 0, Instant::now() + budget, pending::<Result<(), ()>>)
            .unwrap()
    };
    assert_eq!(timeout(TARGET * 2).await, Err(Failure::Deadline));
    drop((a, b));
    let unpolled = timeout(TARGET * 2);
    advance(TARGET * 3).await;
    assert_eq!(unpolled.await, Err(Failure::Deadline));
    assert_eq!(timeout(TARGET / 2).await, Err(Failure::Deadline));
    assert_eq!(p.upstream_limit(0), Some(2));
    assert_eq!(timeout(TARGET).await, Err(Failure::Deadline));
    assert_eq!(p.upstream_limit(0), Some(1));
}

#[tokio::test(start_paused = true)]
async fn drops_and_operation_errors_are_neutral_and_route_caps_still_apply() {
    let mut cfg = tenant();
    cfg.routes[0] = 1;
    cfg.queue = 0;
    let p = AdaptivePool::with_upstream_policies(
        6,
        vec![
            Dynamic {
                min: 1,
                initial: 2,
                max: 4,
                target: TARGET,
            },
            Fixed(4),
        ],
        vec![
            (cfg, TenantPolicy::Dynamic { slow_after: TARGET }),
            (tenant(), TenantPolicy::Fixed),
        ],
    )
    .unwrap();
    let a = fast(&p, 0, 0);
    assert_eq!(
        p.try_start(0, 0, deadline(), pending::<Result<(), ()>>)
            .err(),
        Some(AdmissionError::QueueFull)
    );
    let job = p
        .try_start(1, 0, deadline(), pending::<Result<(), ()>>)
        .unwrap();
    let running = tokio::spawn(job);
    tokio::task::yield_now().await;
    advance(TARGET * 2).await;
    assert_eq!(
        p.try_start(0, 1, deadline(), pending::<Result<(), ()>>)
            .err(),
        Some(AdmissionError::QueueFull)
    );
    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());
    assert_eq!(
        p.try_start(1, 0, deadline(), || async {
            sleep(TARGET * 2).await;
            Err::<(), _>(42)
        })
        .unwrap()
        .await,
        Err(Failure::Upstream(42))
    );
    drop(a);
    assert_eq!(p.upstream_limit(0), Some(2));
    assert_eq!(p.snapshot().active, 0);
}

#[tokio::test(start_paused = true)]
async fn one_timeout_wave_cuts_once_and_promotes_both_tenants() {
    let p = pool(4);
    let at = Instant::now() + TARGET * 2;
    let offer = |tenant| {
        p.try_start(tenant, 0, at, pending::<Result<(), ()>>)
            .unwrap()
    };
    let jobs = (offer(0), offer(1), offer(0), offer(1));
    let queued = [fast(&p, 0, 0), fast(&p, 1, 0), fast(&p, 0, 0)];
    let (a, b, c, d) = tokio::join!(jobs.0, jobs.1, jobs.2, jobs.3);
    assert_eq!(
        [a, b, c, d],
        std::array::from_fn(|_| Err(Failure::Deadline))
    );
    assert_eq!(p.upstream_limit(0), Some(2));
    assert_eq!(p.snapshot().by_tenant, [1, 1]);
    assert_eq!(p.snapshot().queued, [1, 0]);
    drop(queued);
    assert_eq!(p.snapshot().active, 0);
    assert_eq!(p.snapshot().queued, [0, 0]);
}
