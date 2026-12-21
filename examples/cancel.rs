//! Retain admission through a bounded body read, then cancel a stalled call.
use std::io;
use tokio::{
    sync::{mpsc, oneshot},
    time::{Duration, Instant},
};
use yuzuriha::{AdaptivePool, AdmissionError, Tenant};

async fn body(mut chunks: mpsc::Receiver<Vec<u8>>) -> io::Result<Vec<u8>> {
    const MAX: usize = 4096;
    let mut out = Vec::new();
    while let Some(chunk) = chunks.recv().await {
        if chunk.len() > MAX - out.len() {
            return Err(io::Error::other("body too large"));
        }
        out.extend(chunk);
    }
    Ok(out)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = Tenant {
        base: 1,
        max: 2,
        weight: 1,
        queue: 1,
        routes: vec![2],
    };
    let pool = AdaptivePool::new(2, vec![2], vec![cfg.clone(), cfg])?;
    let initial = pool.snapshot();
    let worker = pool.clone();
    // Indices come from the host's authenticated account and tool registry.
    let (owner, peer, lookup) = (0, 1, 0);
    let at = Instant::now() + Duration::from_secs(5);
    let (tx, rx) = mpsc::channel(1);
    let (started, reading) = oneshot::channel();
    let stalled = worker.try_start(owner, lookup, at, move || async move {
        let _ = started.send(());
        body(rx).await
    })?;
    let task = tokio::spawn(stalled);
    reading.await?;
    tx.send(vec![1, 2, 3]).await?;
    let reserve = pool.try_start(owner, lookup, at, || async { Ok::<_, io::Error>(()) })?;
    let (chunks, stream) = mpsc::channel(1);
    let waiting = worker.try_start(peer, lookup, at, move || body(stream))?;
    assert_eq!(pool.snapshot().queued, [0, 1]);
    assert!(matches!(
        pool.try_start(peer, lookup, at, || async { Ok::<_, io::Error>(()) }),
        Err(AdmissionError::QueueFull)
    ));

    // Join before assuming local resources are free. An accepted remote
    // write could still have committed. Reconcile it before retrying.
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(pool.snapshot().by_tenant, [1, 1]);
    drop(reserve); // unpolled grants release on drop too
    chunks.send(vec![42]).await?;
    drop(chunks);
    assert_eq!(waiting.await?, [42]);
    assert_eq!(pool.snapshot(), initial);
    Ok(())
}
