//! Distinguish queue residence from time to operation entry with a paused clock.
use std::{future::ready, time::Duration};
use tokio::time::{Instant, advance};
use yuzuriha::{AdaptivePool, Tenant};

#[tokio::main(flavor = "current_thread", start_paused = true)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tenant = Tenant {
        base: 1,
        max: 1,
        weight: 1,
        queue: 2,
        routes: vec![1],
    };
    let pool = AdaptivePool::new(1, vec![1], vec![tenant])?;
    let idle = pool.snapshot();
    let deadline = Instant::now() + Duration::from_secs(1);
    let direct = pool.try_start_with_wait(0, 0, deadline, |wait| ready(Ok::<_, ()>(wait)))?;
    let cancelled =
        pool.try_start_with_wait(0, 0, deadline, |_| -> std::future::Ready<Result<(), ()>> {
            panic!("a cancelled waiter must never start");
        })?;
    let submitted = Instant::now();
    let queued = pool.try_start_with_wait(0, 0, deadline, |wait| {
        ready(Ok::<_, ()>((wait, submitted.elapsed())))
    })?;
    assert_eq!(pool.snapshot().queued, [2]);
    drop(cancelled);
    assert_eq!(pool.snapshot().queued, [1]);

    // Finishing the direct call reserves the slot for the surviving waiter.
    advance(Duration::from_millis(7)).await;
    assert_eq!(direct.await, Ok(None));
    assert_eq!(pool.snapshot().queued, [0]);
    assert_eq!(pool.snapshot().active, 1);

    // Delay the first poll after promotion without extending queue residence.
    advance(Duration::from_millis(11)).await;
    let (wait, entry) = queued.await.unwrap();
    let residence = wait.expect("queued admission");
    assert_eq!(residence, Duration::from_millis(7));
    assert_eq!(entry, Duration::from_millis(18));
    assert_eq!(pool.snapshot(), idle);
    println!("direct=None queued={residence:?} entry={entry:?} cancelled=1 active=0");
    Ok(())
}
