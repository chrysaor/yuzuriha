//! A host-owned, bounded pull queue for one trusted tenant and dependency.
//! Run with cargo run --example worker_queue.
#[path = "worker_queue/inbox.rs"]
mod worker_queue;
use tokio::{
    task::JoinSet,
    time::{Duration, Instant},
};
use worker_queue::{request, start};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let (tx, mut workers) = start(8, 8, |id| async move {
        // Replace this mock read with one bounded outbound operation.
        tokio::task::yield_now().await;
        Ok(id + 1)
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut callers = JoinSet::new();
    for id in 0..20 {
        let tx = tx.clone();
        callers.spawn(async move { assert_eq!(request(&tx, id, deadline).await, Ok(id + 1)) });
    }
    drop(tx);
    while let Some(done) = callers.join_next().await {
        done.unwrap();
    }
    while let Some(done) = workers.join_next().await {
        done.unwrap();
    }
    println!("20 replies delivered, 8 workers drained");
}
