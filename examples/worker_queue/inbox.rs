use std::{future::Future, sync::Arc};
use tokio::{
    sync::{Mutex, mpsc, oneshot},
    task::JoinSet,
    time::{Instant, timeout_at},
};
use yuzuriha::{Failure, Pool, Rejected};

#[derive(Debug, PartialEq)]
pub enum Error {
    Deadline,
    Closed,
    Rejected(Rejected),
    Upstream,
}

pub struct Job {
    id: u32,
    deadline: Instant,
    reply: oneshot::Sender<Result<u32, Error>>,
}

// Called directly from a bounded request handler. Do not spawn unlimited
// senders: each caller waiting outside the channel still consumes memory.
pub async fn request(tx: &mpsc::Sender<Job>, id: u32, deadline: Instant) -> Result<u32, Error> {
    let slot = timeout_at(deadline, tx.reserve())
        .await
        .map_err(|_| Error::Deadline)?
        .map_err(|_| Error::Closed)?;
    // An immediately available permit can win a race with the timer.
    if Instant::now() >= deadline {
        return Err(Error::Deadline);
    }
    let (reply, response) = oneshot::channel();
    slot.send(Job {
        id,
        deadline,
        reply,
    });
    let result = timeout_at(deadline, response).await;
    if Instant::now() >= deadline {
        return Err(Error::Deadline);
    }
    result
        .map_err(|_| Error::Deadline)?
        .map_err(|_| Error::Closed)?
}

pub fn start<F, Fut>(workers: usize, capacity: usize, read: F) -> (mpsc::Sender<Job>, JoinSet<()>)
where
    F: Fn(u32) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<u32, ()>> + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<Job>(capacity);
    let inbox = Arc::new(Mutex::new(rx));
    let lane = Pool::new(workers).lane(workers);
    let mut tasks = JoinSet::new();
    for _ in 0..workers {
        let (inbox, lane, read) = (inbox.clone(), lane.clone(), read.clone());
        tasks.spawn(async move {
            loop {
                // Serialize dequeue only. Release the receiver before any I/O.
                let next = { inbox.lock().await.recv().await };
                let Some(Job {
                    id,
                    deadline,
                    mut reply,
                }) = next
                else {
                    break;
                };
                if reply.is_closed() {
                    continue;
                }
                let result = match lane.try_start(deadline, || read(id)) {
                    Err(Rejected::Expired) => Err(Error::Deadline),
                    Err(error) => Err(Error::Rejected(error)),
                    Ok(call) => tokio::select! {
                        biased;
                        _ = reply.closed() => continue,
                        outcome = call => outcome.map_err(|error| match error {
                            Failure::Deadline => Error::Deadline,
                            Failure::Upstream(()) => Error::Upstream,
                        }),
                    },
                };
                let _ = reply.send(result);
            }
        });
    }
    (tx, tasks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::{pending, ready};
    use tokio::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn full_queue_waits_and_cancellation_releases_the_worker() {
        let (started, mut calls) = mpsc::unbounded_channel();
        let (tx, mut workers) = start(1, 1, move |id| {
            started.send(id).unwrap();
            async move { if id == 1 { pending().await } else { Ok(id) } }
        });
        let at = Instant::now() + Duration::from_secs(30);
        let mut first = Box::pin(request(&tx, 1, at));
        tokio::select! {
            result = &mut first => panic!("unexpected completion {result:?}"),
            id = calls.recv() => assert_eq!(id, Some(1)),
        }
        let mut second = Box::pin(request(&tx, 2, at));
        tokio::select! {
            biased;
            result = &mut second => panic!("unexpected completion {result:?}"),
            _ = ready(()) => {}
        }
        assert_eq!(tx.capacity(), 0);
        let mut third = Box::pin(request(&tx, 3, at));
        tokio::select! {
            biased;
            result = &mut third => panic!("unexpected completion {result:?}"),
            _ = ready(()) => {}
        }
        assert!(calls.try_recv().is_err());
        drop(first);
        assert_eq!(third.await, Ok(3));
        assert_eq!(second.await, Ok(2));
        drop(tx);
        workers.join_next().await.unwrap().unwrap();
        assert_eq!(calls.recv().await, Some(2));
        assert_eq!(calls.recv().await, Some(3));
        assert_eq!(calls.recv().await, None);
    }

    #[tokio::test(start_paused = true)]
    async fn full_and_closed_inbox_respect_the_callers_deadline() {
        let (tx, mut rx) = mpsc::channel(1);
        let at = Instant::now() + Duration::from_secs(1);
        assert_eq!(request(&tx, 1, at).await, Err(Error::Deadline));
        assert_eq!(tx.capacity(), 0);
        let later = Instant::now() + Duration::from_secs(1);
        assert_eq!(request(&tx, 2, later).await, Err(Error::Deadline));
        let queued = rx.recv().await.unwrap();
        assert_eq!(queued.id, 1);
        assert!(queued.reply.is_closed());
        assert_eq!(request(&tx, 3, at).await, Err(Error::Deadline));
        assert!(rx.try_recv().is_err());
        drop(rx);
        assert_eq!(
            request(&tx, 4, later + Duration::from_secs(1)).await,
            Err(Error::Closed)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn worker_skips_stale_jobs_and_drains_after_the_last_sender_drops() {
        let (tx, mut workers) = start(1, 3, |id| {
            assert_eq!(id, 3, "stale read reached the upstream");
            ready(Ok(id))
        });
        let now = Instant::now();
        let later = now + Duration::from_secs(5);
        let (expired, expired_rx) = oneshot::channel();
        let (abandoned, abandoned_rx) = oneshot::channel();
        let (live, live_rx) = oneshot::channel();
        drop(abandoned_rx);
        for (id, deadline, reply) in [(1, now, expired), (2, later, abandoned), (3, later, live)] {
            tx.try_send(Job {
                id,
                deadline,
                reply,
            })
            .unwrap();
        }
        drop(tx);
        workers.join_next().await.unwrap().unwrap();
        assert_eq!(expired_rx.await.unwrap(), Err(Error::Deadline));
        assert_eq!(live_rx.await.unwrap(), Ok(3));
    }
}
