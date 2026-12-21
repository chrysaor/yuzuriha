use std::future::{pending, ready};
use tokio::time::{Duration, Instant, advance};
use yuzuriha::{Failure, Pool, Rejected};

fn deadline() -> Instant {
    Instant::now() + Duration::from_millis(250)
}

fn ok() -> std::future::Ready<Result<u8, ()>> {
    ready(Ok(42))
}

#[tokio::test(start_paused = true)]
async fn stalled_partner_does_not_starve_the_other_lane() {
    let pool = Pool::new(2);
    let stalled = pool.lane(1);
    let good = pool.lane(2);
    let first = stalled
        .try_start(deadline(), pending::<Result<u8, ()>>)
        .unwrap();
    assert!(matches!(
        stalled.clone().try_start(deadline(), ok),
        Err(Rejected::LaneFull)
    ));
    let second = good.try_start(deadline(), ok).unwrap();
    assert!(matches!(
        good.try_start(deadline(), ok),
        Err(Rejected::PoolFull)
    ));
    assert_eq!(good.available(), 1); // failed second acquisition rolled back
    assert_eq!(second.await, Ok(42));
    assert_eq!(first.await, Err(Failure::Deadline));
    assert_eq!(stalled.available(), 1);
    assert_eq!(pool.available(), 2);
}

#[tokio::test(start_paused = true)]
async fn expired_before_dispatch_does_not_run() {
    let lane = Pool::new(1).lane(1);
    assert!(matches!(
        lane.try_start(Instant::now(), ok),
        Err(Rejected::Expired)
    ));
    let never_run = || -> std::future::Ready<Result<u8, ()>> { panic!("late dispatch") };
    let job = lane.try_start(deadline(), never_run).unwrap();
    advance(Duration::from_secs(1)).await;
    assert_eq!(job.await, Err(Failure::Deadline));
    assert_eq!(lane.available(), 1);
}

#[tokio::test(start_paused = true)]
async fn release_on_unpolled_drop_and_inflight_abort() {
    let pool = Pool::new(1);
    let lane = pool.lane(1);
    let job = lane.try_start(deadline(), ok).unwrap();
    assert_eq!(pool.available(), 0);
    drop(job);
    assert_eq!(pool.available(), 1);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let job = lane
        .try_start(deadline(), move || async move {
            tx.send(()).unwrap();
            pending::<Result<u8, ()>>().await
        })
        .unwrap();
    let handle = tokio::spawn(job);
    rx.await.unwrap();
    handle.abort();
    assert!(handle.await.unwrap_err().is_cancelled());
    assert_eq!(pool.available(), 1);
    assert_eq!(lane.available(), 1);
}

#[tokio::test(start_paused = true)]
async fn upstream_errors_are_distinct_from_deadlines() {
    let lane = Pool::new(1).lane(1);
    let job = lane
        .try_start(deadline(), || ready(Err::<(), _>(503u16)))
        .unwrap();
    assert_eq!(job.await, Err(Failure::Upstream(503)));
    assert_eq!(lane.available(), 1);
}

#[tokio::test(start_paused = true)]
async fn exact_deadline_prevents_start_and_discards_late_success() {
    let pool = Pool::new(1);
    let lane = pool.lane(1);
    let calls = std::cell::Cell::new(0);
    let budget = Duration::from_millis(250);
    let job = lane
        .try_start(deadline(), || {
            calls.set(calls.get() + 1);
            ok()
        })
        .unwrap();
    advance(budget).await;
    assert_eq!(job.await, Err(Failure::Deadline));
    assert_eq!(calls.get(), 0);
    let at = deadline();
    let job = lane
        .try_start(at, || async {
            calls.set(calls.get() + 1);
            tokio::time::sleep_until(at).await;
            Ok::<_, ()>(42)
        })
        .unwrap();
    assert_eq!(job.await, Err(Failure::Deadline));
    assert_eq!(Instant::now(), at);
    assert_eq!(calls.get(), 1);
    assert_eq!((pool.available(), lane.available()), (1, 1));
}
