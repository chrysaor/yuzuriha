//! Run with cargo run --example split. Each result is one fixed-size word.
#[path = "split/stages.rs"]
mod stages;

use std::{future::Future, sync::Arc};
use tokio::{
    sync::Semaphore,
    time::{Duration, Instant, sleep},
};
use yuzuriha::{AdaptivePool, AdmissionError, Failure, Tenant};

struct Host {
    network: AdaptivePool,
    results: Arc<Semaphore>,
    cpu: Semaphore,
}

impl Host {
    fn new() -> Self {
        let tenant = Tenant {
            base: 1,
            max: 1,
            queue: 1,
            weight: 1,
            routes: vec![1],
        };
        Self {
            network: AdaptivePool::new(1, vec![1], vec![tenant]).unwrap(),
            results: Arc::new(Semaphore::new(2)),
            cpu: Semaphore::new(1),
        }
    }

    fn submit(
        &self,
        deadline: Instant,
        consume: impl AsyncFnOnce(u32),
    ) -> Result<impl Future<Output = Result<u32, Failure<()>>>, AdmissionError> {
        if Instant::now() >= deadline {
            return Err(AdmissionError::Expired);
        }
        let slot = self
            .results
            .clone()
            .try_acquire_owned()
            .map_err(|_| AdmissionError::QueueFull)?;
        let job = self.network.try_start(0, 0, deadline, || async {
            // Read the entire bounded body here, never return a live stream.
            sleep(Duration::from_millis(5)).await;
            Ok([0, 0, 0, 42])
        })?;
        Ok(stages::finish(
            job,
            slot,
            &self.cpu,
            deadline,
            u32::from_be_bytes,
            consume,
        ))
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let host = Host::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let slow = host
        .submit(deadline, async |_| sleep(Duration::from_millis(30)).await)
        .unwrap();
    let fast = host.submit(deadline, async |_| {}).unwrap();
    println!("{:?}", tokio::join!(slow, fast));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn lookup_yields_cpu_and_delivery_cannot_extend_deadline() {
        let host = Host::new();
        let end = Instant::now() + Duration::from_millis(20);
        let mut task = Box::pin(
            host.submit(end, async |_| std::future::pending().await)
                .unwrap(),
        );
        tokio::select! {
            biased;
            _ = &mut task => panic!("lookup still pending"),
            _ = std::future::ready(()) => {}
        }
        assert_eq!(host.network.snapshot().active, 1);
        assert_eq!(host.cpu.available_permits(), 1);
        assert_eq!(task.await, Err(Failure::Deadline));
        assert_eq!(Instant::now(), end);
        assert_eq!(host.network.snapshot().active, 0);
        assert_eq!(host.results.available_permits(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn blocked_consumer_releases_network_and_cpu_but_retains_result() {
        let host = Host::new();
        let end = Instant::now() + Duration::from_secs(1);
        let mut slow = Box::pin(
            host.submit(end, async |_| std::future::pending().await)
                .unwrap(),
        );
        let fast = host.submit(end, async |_| {}).unwrap();
        assert!(matches!(
            host.submit(end, async |_| {}),
            Err(AdmissionError::QueueFull)
        ));
        tokio::select! {
            _ = &mut slow => panic!("consumer still blocked"),
            result = fast => assert_eq!(result, Ok(42)),
        }
        assert_eq!(host.network.snapshot().active, 0);
        assert_eq!(host.cpu.available_permits(), 1);
        assert_eq!(host.results.available_permits(), 1);
        drop(slow);
        assert_eq!(host.results.available_permits(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn unpolled_drop_and_cpu_timeout_restore_capacity() {
        let host = Host::new();
        let end = Instant::now() + Duration::from_millis(15);
        let first = host.submit(end, async |_| {}).unwrap();
        let queued = host.submit(end, async |_| {}).unwrap();
        drop(first);
        drop(queued);
        assert_eq!(host.network.snapshot().queued, [0]);
        assert_eq!(host.network.snapshot().active, 0);
        assert_eq!(host.results.available_permits(), 2);
        let _busy = host.cpu.acquire().await.unwrap();
        let task = host
            .submit(end, async |_| panic!("late consumption"))
            .unwrap();
        assert_eq!(task.await, Err(Failure::Deadline));
        assert_eq!(Instant::now(), end);
        assert_eq!(host.results.available_permits(), 2);
    }
}
