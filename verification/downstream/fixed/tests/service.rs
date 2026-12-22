// A request handler owns its calls and borrows request data across await.
use std::{cell::Cell, future::pending};
use tokio::time::{Duration, Instant};
use yuzuriha::{Failure, Lane, Pool, Rejected};

#[derive(Debug, PartialEq)]
enum Error {
    Busy,
    Timeout,
    Missing,
}

async fn lookup<'a>(lane: &Lane, key: &'a str, deadline: Instant) -> Result<&'a str, Error> {
    let call = lane
        .try_start(deadline, || async {
            match key {
                "stall" => pending().await,
                "" => Err(Error::Missing),
                _ => Ok(key),
            }
        })
        .map_err(|e| match e {
            Rejected::Expired => Error::Timeout,
            Rejected::LaneFull | Rejected::PoolFull => Error::Busy,
        })?;
    call.await.map_err(|e| match e {
        Failure::Deadline => Error::Timeout,
        Failure::Upstream(e) => e,
    })
}

#[tokio::test(start_paused = true)]
async fn request_scope_releases_both_budgets() {
    let pool = Pool::try_new(1).unwrap();
    let catalog = pool.try_lane(1).unwrap();
    let other = pool.try_lane(1).unwrap();
    let at = Instant::now() + Duration::from_secs(1);
    let key = String::from("item");
    let started = Cell::new(false);
    let held = catalog
        .try_start(at, || {
            started.set(true);
            pending::<Result<(), ()>>()
        })
        .unwrap();
    assert_eq!(lookup(&catalog, &key, at).await, Err(Error::Busy));
    assert_eq!(lookup(&other, &key, at).await, Err(Error::Busy));
    assert_eq!(
        (catalog.available(), other.available(), pool.available()),
        (0, 1, 0)
    );
    drop(held);
    assert!(!started.get());

    // The request owner stops accepting work and drops an in-flight call.
    {
        let mut request = std::pin::pin!(lookup(&catalog, "stall", at));
        tokio::select! {
            biased;
            _ = &mut request => panic!("stalled dependency returned"),
            _ = std::future::ready(()) => assert_eq!(pool.available(), 0),
        }
    }
    assert_eq!((catalog.available(), pool.available()), (1, 1));
    assert_eq!(lookup(&catalog, "stall", at).await, Err(Error::Timeout));
    assert!(Instant::now() >= at);
    assert_eq!(lookup(&catalog, &key, at).await, Err(Error::Timeout));
    let fresh = Instant::now() + Duration::from_secs(1);
    assert_eq!(lookup(&catalog, "", fresh).await, Err(Error::Missing));
    let borrowed = lookup(&catalog, &key, fresh).await.unwrap();
    assert_eq!(borrowed.as_ptr(), key.as_ptr());
    assert_eq!((catalog.available(), pool.available()), (1, 1));
}
