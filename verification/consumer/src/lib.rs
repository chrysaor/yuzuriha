//! This consumer gets its Tokio features exclusively from Yuzuriha.
use tokio::time::Instant;
use yuzuriha::{
    AdaptivePool, Pool, Tenant, TenantPolicy, UpstreamPolicy,
    circuit::{Admission, Breaker, Policy},
};

pub async fn check(deadline: Instant) -> Result<(), Box<dyn std::error::Error>> {
    let lane = Pool::try_new(1)?.try_lane(1)?;
    let op = || std::future::ready(Ok::<_, std::io::Error>(()));
    lane.try_start(deadline, op)?.await?;
    let policy = Tenant {
        base: 1,
        max: 1,
        weight: 1,
        queue: 0,
        routes: vec![1],
    };
    let pool = AdaptivePool::new(1, vec![1], vec![policy.clone()])?;
    pool.try_start(0, 0, deadline, op)?.await?;
    let wait = pool
        .try_start_with_wait(0, 0, deadline, |wait| {
            std::future::ready(Ok::<_, std::io::Error>(wait))
        })?
        .await?;
    assert_eq!(wait, None);
    let dynamic = TenantPolicy::Dynamic {
        slow_after: std::time::Duration::from_millis(20),
    };
    let pool = AdaptivePool::with_policies(1, vec![1], vec![(policy.clone(), dynamic)])?;
    pool.try_start(0, 0, deadline, op)?.await?;
    let target = std::time::Duration::from_millis(50);
    let pool = AdaptivePool::with_upstream_policies(
        2,
        vec![UpstreamPolicy::Dynamic {
            min: 1,
            initial: 1,
            max: 2,
            target,
        }],
        vec![(policy, dynamic)],
    )?;
    assert_eq!(pool.upstream_limit(0), Some(1));
    let breaker = Breaker::new(
        3.try_into()?,
        target,
        Policy::DuringProbe {
            total: 2,
            per_tenant: 1,
        },
    );
    let submit = |permit| pool.try_start(0, 0, deadline, op).map(|job| (permit, job));
    let (permit, job) = match breaker.try_acquire(0, deadline)? {
        Admission::Ready(p) => submit(p),
        Admission::Waiting(w) => w.dispatch(submit).await?,
    }?;
    job.await?;
    permit.success();
    Ok(())
}
