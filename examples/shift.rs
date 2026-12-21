//! cargo run --release --example shift
//! A scaled deterministic handoff. Calls complete when the mock backend tells
//! them to. There are no arbitrary sleeps and no external network requests.
use tokio::{
    sync::oneshot,
    task::JoinHandle,
    time::{Duration, Instant},
};
use yuzuriha::{AdaptivePool, Tenant};

type Call = (oneshot::Sender<()>, JoinHandle<()>);

fn submit(pool: &AdaptivePool, tenant: usize) -> Call {
    let (finish, wait_for_backend) = oneshot::channel::<()>();
    let deadline = Instant::now() + Duration::from_secs(30);
    let job = pool
        .try_start(tenant, 0, deadline, move || wait_for_backend)
        .unwrap();
    let task = tokio::spawn(async move { job.await.unwrap() });
    (finish, task)
}

async fn finish((tx, task): Call) {
    tx.send(()).unwrap();
    task.await.unwrap();
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let tenant = Tenant {
        base: 1024,
        max: 2048,
        weight: 1,
        queue: 2048,
        routes: vec![2048],
    };
    let pool = AdaptivePool::new(2048, vec![2048], vec![tenant.clone(), tenant]).unwrap();
    let mut a: Vec<_> = (0..1800).map(|_| submit(&pool, 0)).collect();
    let mut b: Vec<_> = (0..248).map(|_| submit(&pool, 1)).collect();
    assert_eq!(pool.snapshot().by_tenant, vec![1800, 248]);
    println!("early {:?}", pool.snapshot());

    b.extend((0..1552).map(|_| submit(&pool, 1)));
    assert_eq!(pool.snapshot().queued, vec![0, 1552]);
    for _ in 0..776 {
        finish(a.pop().unwrap()).await;
    }
    assert_eq!(pool.snapshot().by_tenant, vec![1024, 1024]);
    println!("handoff {:?}", pool.snapshot());
    for _ in 0..776 {
        finish(a.pop().unwrap()).await;
    }
    assert_eq!(pool.snapshot().by_tenant, vec![248, 1800]);
    assert_eq!(pool.snapshot().queued, vec![0, 0]);
    println!("morning {:?}", pool.snapshot());

    for job in a.into_iter().chain(b) {
        finish(job).await;
    }
    assert_eq!(pool.snapshot().active, 0);
}
