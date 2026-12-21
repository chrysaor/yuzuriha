use std::future::{pending, ready};
use tokio::time::{Duration, Instant};
use yuzuriha::{AdaptivePool, AdmissionError, ConfigError, Failure, Tenant};

fn pair(limit: usize) -> AdaptivePool {
    let t = Tenant {
        base: limit / 2,
        max: limit,
        weight: 1,
        queue: limit,
        routes: vec![limit],
    };
    AdaptivePool::new(limit, vec![limit], vec![t.clone(), t]).unwrap()
}

fn end() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn ok() -> std::future::Ready<Result<(), ()>> {
    ready(Ok(()))
}

#[test]
fn invalid_policies_fail_at_startup() {
    let t = Tenant {
        base: 3,
        max: 4,
        weight: 1,
        queue: 0,
        routes: vec![2],
    };
    assert!(matches!(
        AdaptivePool::new(4, vec![4], vec![t.clone(), t]),
        Err(ConfigError::OvercommittedBases)
    ));
}

#[tokio::test(start_paused = true)]
async fn borrower_yields_only_on_release_even_with_older_backlog() {
    let p = pair(8);
    let mut old: Vec<_> = (0..8)
        .map(|_| p.try_start(0, 0, end(), ok).unwrap())
        .collect();
    let a: Vec<_> = (0..4)
        .map(|_| p.try_start(0, 0, end(), ok).unwrap())
        .collect();
    let b: Vec<_> = (0..4)
        .map(|_| p.try_start(1, 0, end(), ok).unwrap())
        .collect();
    assert_eq!(p.snapshot().above_base, vec![4, 0]);
    assert_eq!(p.snapshot().queued, vec![4, 4]);
    for n in 1..=4 {
        old.pop().unwrap().await.unwrap();
        assert_eq!(p.snapshot().by_tenant, vec![8 - n, n]);
    }
    assert_eq!(p.snapshot().queued, vec![4, 0]);
    drop(a);
    drop(old);
    for job in b {
        job.await.unwrap();
    }
    assert_eq!(p.snapshot().active, 0);
}

#[tokio::test(start_paused = true)]
async fn timeout_overload_and_drop_return_capacity() {
    let p = pair(1);
    let first = p.try_start(0, 0, end(), ok).unwrap();
    let late = p
        .try_start(
            1,
            0,
            Instant::now() + Duration::from_millis(5),
            || -> std::future::Ready<Result<(), ()>> { panic!("never dispatched") },
        )
        .unwrap();
    assert!(matches!(
        p.try_start(1, 0, end(), ok),
        Err(AdmissionError::QueueFull)
    ));
    assert_eq!(late.await, Err(Failure::Deadline));
    assert_eq!(p.snapshot().queued, vec![0, 0]);
    let queued = p.try_start(1, 0, end(), ok).unwrap();
    drop(first);
    assert_eq!(p.snapshot().by_tenant, vec![0, 1]);
    drop(queued); // cancellation after scheduling and before first poll
    assert_eq!(p.snapshot().active, 0);
    assert!(matches!(
        p.try_start(2, 0, end(), ok),
        Err(AdmissionError::UnknownRoute)
    ));
    assert!(matches!(
        p.try_start(1, 0, Instant::now(), ok),
        Err(AdmissionError::Expired)
    ));
}

#[tokio::test(start_paused = true)]
async fn slow_route_does_not_block_ready_work() {
    let cfg = Tenant {
        base: 1,
        max: 2,
        weight: 1,
        queue: 2,
        routes: vec![1, 2],
    };
    let p = AdaptivePool::new(2, vec![1, 2], vec![cfg.clone(), cfg]).unwrap();
    let slow = p.try_start(0, 0, end(), pending::<Result<(), ()>>).unwrap();
    let other = p.try_start(0, 1, end(), ok).unwrap();
    let blocked = p.try_start(1, 0, end(), ok).unwrap();
    let good = p.try_start(1, 1, end(), ok).unwrap();
    drop(other);
    good.await.unwrap();
    assert_eq!(p.snapshot().queued, vec![0, 1]);
    drop(slow);
    blocked.await.unwrap();
    assert_eq!(p.snapshot().active, 0);
}

#[tokio::test(start_paused = true)]
async fn stalled_call_and_aborted_waiter() {
    let p = pair(1);
    let active = p.try_start(0, 0, end(), pending::<Result<(), ()>>).unwrap();
    let waiting = tokio::spawn(p.try_start(1, 0, end(), ok).unwrap());
    tokio::task::yield_now().await;
    waiting.abort();
    assert!(waiting.await.unwrap_err().is_cancelled());
    assert_eq!(p.snapshot().queued, vec![0, 0]);
    let successor = p
        .try_start(1, 0, end() + Duration::from_secs(1), ok)
        .unwrap();
    assert_eq!(active.await, Err(Failure::Deadline));
    successor.await.unwrap();
    assert_eq!(p.snapshot().active, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_cancellation_and_completion_do_not_leak() {
    let p = pair(12);
    let mut tasks = Vec::new();
    for i in 0..2000 {
        let next = p.try_start(i % 2, 0, end(), || async {
            tokio::task::yield_now().await;
            Ok::<(), ()>(())
        });
        match next {
            Ok(job) => {
                let handle = tokio::spawn(job);
                if i % 5 == 0 {
                    handle.abort();
                }
                tasks.push(handle);
            }
            Err(AdmissionError::QueueFull) => tokio::task::yield_now().await,
            Err(e) => panic!("unexpected {e:?}"),
        }
        let s = p.snapshot();
        assert!(s.active <= 12 && s.queued.iter().all(|&n| n <= 12));
        assert_eq!(s.active, s.by_tenant.iter().sum::<usize>());
    }
    for task in tasks {
        match task.await {
            Ok(result) => result.unwrap(),
            Err(e) => assert!(e.is_cancelled()),
        }
    }
    assert_eq!(p.snapshot().active, 0);
    assert_eq!(p.snapshot().queued, vec![0, 0]);
}
