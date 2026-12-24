//! A fixed-size result reservation spans admission through consumption.
use std::future::Future;
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, timeout_at},
};
use yuzuriha::Failure;

pub async fn finish<T, U, E>(
    job: impl Future<Output = Result<T, Failure<E>>>,
    _reservation: OwnedSemaphorePermit,
    cpu: &Semaphore,
    deadline: Instant,
    process: impl FnOnce(T) -> U,
    consume: impl AsyncFnOnce(U),
) -> Result<U, Failure<E>>
where
    U: Copy,
{
    // Await by value so the network ticket is dropped before CPU admission.
    let body = job.await?;
    let remaining = async {
        let value = {
            let _turn = cpu.acquire().await.expect("private CPU semaphore");
            if Instant::now() >= deadline {
                return Err(Failure::Deadline);
            }
            process(body)
        };
        if Instant::now() >= deadline {
            return Err(Failure::Deadline);
        }
        consume(value).await;
        Ok(value)
    };
    match timeout_at(deadline, remaining).await {
        Ok(result) if Instant::now() < deadline => result,
        _ => Err(Failure::Deadline),
    }
}
