// A background dispatcher owns spawned calls and joins them at shutdown.
use std::future::pending;
use tokio::{
    sync::oneshot,
    task::JoinSet,
    time::{Duration, Instant, advance},
};
use yuzuriha::{AdaptivePool, AdmissionError, Failure, Tenant};

fn dispatcher() -> AdaptivePool {
    let tenant = Tenant {
        base: 1,
        max: 2,
        weight: 1,
        queue: 1,
        routes: vec![2],
    };
    AdaptivePool::new(2, vec![2], vec![tenant.clone(), tenant]).unwrap()
}

#[tokio::test(start_paused = true)]
async fn handoff_preserves_the_original_deadline() {
    let pool = dispatcher();
    let empty = pool.snapshot();
    let start = Instant::now();
    let at = start + Duration::from_secs(10);
    let hold = || pool.try_start(0, 0, at, pending::<Result<(), ()>>).unwrap();
    let first = hold();
    let second = hold();
    assert_eq!(pool.snapshot().above_base, [1, 0]);

    let (entered, entry) = oneshot::channel();
    let job = pool
        .try_start(1, 0, at, move || async move {
            entered.send(Instant::now()).unwrap();
            pending::<Result<(), ()>>().await
        })
        .unwrap();
    let task = tokio::spawn(job);
    assert_eq!(pool.snapshot().queued, [0, 1]);
    assert!(matches!(
        pool.try_start(1, 0, at, pending::<Result<(), ()>>),
        Err(AdmissionError::QueueFull)
    ));
    advance(Duration::from_secs(7)).await;
    drop(first);
    assert_eq!(pool.snapshot().by_tenant, [1, 1]);
    assert_eq!(entry.await.unwrap(), start + Duration::from_secs(7));
    assert_eq!(task.await.unwrap(), Err(Failure::Deadline));
    assert_eq!(Instant::now(), at);
    drop(second);
    assert_eq!(pool.snapshot(), empty);
}

#[tokio::test(start_paused = true)]
async fn cancel_waiter_before_draining_active_tasks() {
    let pool = dispatcher();
    let empty = pool.snapshot();
    let at = Instant::now() + Duration::from_secs(30);
    let mut running = JoinSet::new();
    for _ in 0..2 {
        running.spawn(pool.try_start(0, 0, at, pending::<Result<(), ()>>).unwrap());
    }
    let queued = tokio::spawn(
        pool.try_start(1, 0, at, || -> std::future::Ready<Result<(), ()>> {
            panic!("cancelled waiter reached upstream")
        })
        .unwrap(),
    );
    assert_eq!(pool.snapshot().queued, [0, 1]);
    queued.abort();
    assert!(queued.await.unwrap_err().is_cancelled());
    assert_eq!(pool.snapshot().queued, [0, 0]);
    running.shutdown().await;
    assert_eq!(pool.snapshot(), empty);

    let payload = String::from("recovered");
    let job = pool
        .try_start(1, 0, at, move || async move { Ok::<_, ()>(payload) })
        .unwrap();
    assert_eq!(tokio::spawn(job).await.unwrap().unwrap(), "recovered");
    assert_eq!(pool.snapshot(), empty);
}

#[tokio::test(start_paused = true)]
async fn detaching_does_not_cancel() {
    let pool = dispatcher();
    let empty = pool.snapshot();
    let at = Instant::now() + Duration::from_secs(30);
    let (finish, wait) = oneshot::channel::<()>();
    let job = pool.try_start(0, 0, at, move || wait).unwrap();
    let (done, joined) = oneshot::channel();
    let task = tokio::spawn(async move { done.send(job.await).unwrap() });
    drop(task);
    tokio::task::yield_now().await;
    assert_eq!(pool.snapshot().active, 1);
    finish.send(()).unwrap();
    assert_eq!(joined.await.unwrap(), Ok(()));
    assert_eq!(pool.snapshot(), empty);
}
