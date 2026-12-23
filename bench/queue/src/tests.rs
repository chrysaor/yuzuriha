use super::*;
use std::future::ready;
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

#[tokio::test]
async fn memory_delivery_is_bounded_and_scoped() {
    let (tx, mut tasks) = wait::start(1, 2, |n| ready(Ok(n + 1)));
    let result = submit(Delivery::Wait(&tx, deadline()), 41).await.unwrap();
    assert_eq!(result.http_status(), 200);
    assert_eq!(result, Reply::Completed(42));
    drop(tx);
    tasks.join_next().await.unwrap().unwrap();

    let store = Store::memory(7);
    let accepted = submit(Delivery::Accepted(&store, 10), 41).await.unwrap();
    assert_eq!(accepted.http_status(), 202);
    let Reply::Accepted(id) = accepted else {
        panic!()
    };
    assert_eq!(store.status(id).await, Ok(Some(Status::Pending)));
    assert_eq!(store.status(i64::MAX).await, Ok(None));
    let other = Store::memory(8);
    other.enqueue(10, 42).await.unwrap();
    assert_eq!(other.status(id).await, Ok(None));
    let lane = Pool::new(1).lane(1);
    assert_eq!(
        store.run_one(&lane, deadline(), |n| ready(Ok(n + 1))).await,
        Ok(Some(id))
    );
    assert_eq!(store.status(id).await, Ok(Some(Status::Done(42))));
    for key in 11..10 + LIMIT as u32 {
        store.enqueue(key, 1).await.unwrap();
    }
    assert_eq!(store.enqueue(10, 41).await, Ok(id));
    assert_eq!(store.enqueue(10, 40).await, Err(Error::Conflict));
    assert_eq!(store.enqueue(0, 41).await, Err(Error::Full));
}

use yuzuriha::Pool;
#[cfg(feature = "sqlite")]
mod durable {
    use super::*;
    use rusqlite::Connection;
    use std::path::PathBuf;
    use std::{
        fs,
        sync::atomic::{AtomicUsize, Ordering},
    };
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "yuzuriha-queue-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn open(&self, tenant: u32) -> Store {
            Store::open(self.0.join("jobs.db"), tenant).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[tokio::test]
    async fn pending_survives_reopen() {
        let db = Fixture::new();
        let accepted = submit(Delivery::Accepted(&db.open(1), 10), 41)
            .await
            .unwrap();
        assert_eq!(accepted.http_status(), 202);
        let Reply::Accepted(id) = accepted else {
            panic!()
        };
        let store = db.open(1);
        assert_eq!(db.open(2).status(id).await.unwrap(), None);
        assert_eq!(store.status(id).await.unwrap(), Some(Status::Pending));
        let lane = Pool::new(1).lane(1);
        let held = lane
            .try_start(deadline(), || ready(Ok::<_, ()>(())))
            .unwrap();
        assert_eq!(
            store.run_one(&lane, deadline(), |_| ready(Ok(0))).await,
            Err(Error::Busy)
        );
        assert_eq!(store.status(id).await.unwrap(), Some(Status::Pending));
        drop(held);
        assert_eq!(
            store.run_one(&lane, deadline(), |n| ready(Ok(n + 1))).await,
            Ok(Some(id))
        );
        assert_eq!(db.open(1).status(id).await.unwrap(), Some(Status::Done(42)));
    }

    #[tokio::test]
    async fn concurrent_submit_and_claim_do_not_duplicate_work() {
        let db = Fixture::new();
        let store = db.open(7);
        let (a, b) = tokio::join!(store.enqueue(5, 2), store.enqueue(5, 2));
        let id = a.unwrap();
        assert_eq!(b, Ok(id));
        assert_eq!(store.enqueue(5, 3).await, Err(Error::Conflict));
        assert_ne!(db.open(8).enqueue(5, 2).await.unwrap(), id);
        let count = AtomicUsize::new(0);
        let operation = |n| {
            count.fetch_add(1, Ordering::Relaxed);
            ready(Ok(n))
        };
        let lane = Pool::new(2).lane(2);
        let (a, b) = tokio::join!(
            store.run_one(&lane, deadline(), operation),
            store.run_one(&lane, deadline(), operation)
        );
        let mut jobs = [a.unwrap(), b.unwrap()];
        jobs.sort();
        assert_eq!(jobs, [None, Some(id)]);
        assert_eq!(count.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn lost_ack_is_not_replayed_after_reopen() {
        let db = Fixture::new();
        let store = db.open(7);
        let id = store.enqueue(5, 41).await.unwrap();
        let lane = Pool::new(1).lane(1);
        let writes = AtomicUsize::new(0);
        let write = |_| {
            writes.fetch_add(1, Ordering::Relaxed);
            ready(Err(()))
        };
        assert_eq!(
            store.run_one(&lane, deadline(), write).await,
            Err(Error::Unconfirmed)
        );
        let restarted = db.open(7);
        assert_eq!(restarted.enqueue(5, 41).await, Ok(id));
        assert_eq!(restarted.run_one(&lane, deadline(), write).await, Ok(None));
        assert_eq!(
            restarted.status(id).await.unwrap(),
            Some(Status::Unconfirmed)
        );
        assert_eq!(writes.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn full_or_unavailable_storage_cannot_acknowledge_a_new_job() {
        let db = Fixture::new();
        let store = db.open(1);
        let id = store.enqueue(0, 42).await.unwrap();
        Connection::open(db.0.join("jobs.db"))
            .unwrap()
            .execute_batch(
                "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<255)
         INSERT INTO jobs(tenant,request,input) SELECT 1,i,42 FROM n;",
            )
            .unwrap();
        assert_eq!(store.enqueue(0, 42).await, Ok(id));
        assert_eq!(store.enqueue(256, 42).await, Err(Error::Full));
        fs::remove_file(db.0.join("jobs.db")).unwrap();
        assert_eq!(
            submit(Delivery::Accepted(&store, 257), 42).await,
            Err(Error::Storage)
        );
    }

    #[tokio::test]
    async fn restart_only_runs_unclaimed_work() {
        const CHILD: &str = "YUZURIHA_QUEUE_CRASH_TEST";
        let lane = Pool::new(1).lane(1);
        if let Some(path) = std::env::var_os(CHILD) {
            let store = Store::open(PathBuf::from(path), 7).unwrap();
            let _ = store
                .run_one(&lane, deadline(), |n| async move {
                    assert_eq!(n, 11);
                    std::process::exit(17)
                })
                .await;
            panic!("no claim");
        }
        let db = Fixture::new();
        let store = db.open(7);
        let first = store.enqueue(1, 11).await.unwrap();
        let second = store.enqueue(2, 22).await.unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::durable::restart_only_runs_unclaimed_work",
            ])
            .env(CHILD, db.0.join("jobs.db"))
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(17));
        let restarted = db.open(7);
        assert_eq!(restarted.status(first).await, Ok(Some(Status::Unconfirmed)));
        assert_eq!(restarted.status(second).await, Ok(Some(Status::Pending)));
        assert_eq!(
            restarted.run_one(&lane, deadline(), |n| ready(Ok(n))).await,
            Ok(Some(second))
        );
        assert_eq!(restarted.status(second).await, Ok(Some(Status::Done(22))));
    }
}
