//! Optional host adapter. The published crate has no storage dependency.
#[path = "../../../examples/worker_queue/inbox.rs"]
pub mod wait;

use std::future::Future;
use tokio::{sync::mpsc, time::Instant};
use yuzuriha::Lane;

/// Bind these resources to an authenticated tenant in trusted host code.
pub enum Delivery<'a> {
    Wait(&'a mpsc::Sender<wait::Job>, Instant),
    Accepted(&'a Store, u32), // stable idempotency key
}

#[derive(Debug, PartialEq)]
pub enum Reply {
    Completed(u32),
    Accepted(i64),
}

impl Reply {
    pub fn http_status(&self) -> u16 {
        match self {
            Self::Completed(_) => 200,
            Self::Accepted(_) => 202,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Error {
    Wait(wait::Error),
    Conflict,
    Full,
    Storage,
    Busy,
    Unconfirmed,
}

pub async fn submit(mode: Delivery<'_>, input: u32) -> Result<Reply, Error> {
    match mode {
        Delivery::Wait(tx, deadline) => wait::request(tx, input, deadline)
            .await
            .map(Reply::Completed)
            .map_err(Error::Wait),
        Delivery::Accepted(store, key) => store.enqueue(key, input).await.map(Reply::Accepted),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Pending,
    Unconfirmed,
    Done(u32),
}

const LIMIT: usize = 256;

#[cfg(feature = "sqlite")]
mod sqlite;

struct Entry {
    key: u32,
    input: u32,
    status: Status,
}

enum Backend {
    Memory {
        base: i64,
        entries: std::sync::Mutex<Vec<Entry>>,
    },
    #[cfg(feature = "sqlite")]
    Sqlite(sqlite::Sqlite),
}

pub struct Store(Backend);

impl Store {
    /// Use a fresh namespace per tenant and process generation.
    pub fn memory(namespace: u32) -> Self {
        Self(Backend::Memory {
            base: -(i64::from(namespace) * LIMIT as i64 + 1),
            entries: Default::default(),
        })
    }

    #[cfg(feature = "sqlite")]
    pub fn open(path: std::path::PathBuf, tenant: u32) -> Result<Self, Error> {
        sqlite::Sqlite::open(path, tenant).map(|db| Self(Backend::Sqlite(db)))
    }

    async fn enqueue(&self, key: u32, input: u32) -> Result<i64, Error> {
        match &self.0 {
            Backend::Memory { base, entries } => {
                let mut jobs = entries.lock().map_err(|_| Error::Storage)?;
                if let Some((i, job)) = jobs.iter().enumerate().find(|(_, job)| job.key == key) {
                    return if job.input == input {
                        Ok(base - i as i64)
                    } else {
                        Err(Error::Conflict)
                    };
                }
                if jobs.len() >= LIMIT {
                    return Err(Error::Full);
                }
                let id = base - jobs.len() as i64;
                jobs.push(Entry {
                    key,
                    input,
                    status: Status::Pending,
                });
                Ok(id)
            }
            #[cfg(feature = "sqlite")]
            Backend::Sqlite(db) => db.enqueue(key, input).await,
        }
    }

    pub async fn status(&self, id: i64) -> Result<Option<Status>, Error> {
        match &self.0 {
            Backend::Memory { base, entries } => {
                let Some(i) = base.checked_sub(id).and_then(|n| usize::try_from(n).ok()) else {
                    return Ok(None);
                };
                Ok(entries
                    .lock()
                    .map_err(|_| Error::Storage)?
                    .get(i)
                    .map(|job| job.status.clone()))
            }
            #[cfg(feature = "sqlite")]
            Backend::Sqlite(db) => db.status(id).await,
        }
    }

    async fn claim(&self) -> Result<Option<(i64, u32)>, Error> {
        match &self.0 {
            Backend::Memory { base, entries } => {
                let mut jobs = entries.lock().map_err(|_| Error::Storage)?;
                Ok(jobs
                    .iter_mut()
                    .enumerate()
                    .find(|(_, job)| job.status == Status::Pending)
                    .map(|(i, job)| {
                        job.status = Status::Unconfirmed;
                        (base - i as i64, job.input)
                    }))
            }
            #[cfg(feature = "sqlite")]
            Backend::Sqlite(db) => db.claim().await,
        }
    }

    async fn complete(&self, id: i64, value: u32) -> Result<(), Error> {
        match &self.0 {
            Backend::Memory { base, entries } => {
                let mut jobs = entries.lock().map_err(|_| Error::Storage)?;
                let job = jobs
                    .get_mut((base - id) as usize)
                    .ok_or(Error::Unconfirmed)?;
                job.status = Status::Done(value);
                Ok(())
            }
            #[cfg(feature = "sqlite")]
            Backend::Sqlite(db) => db.complete(id, value).await,
        }
    }

    /// Pull at most one job after admission. A committed claim is never
    /// replayed automatically, even on cancellation or a lost acknowledgement.
    pub async fn run_one<F, Fut>(
        &self,
        lane: &Lane,
        deadline: Instant,
        operation: F,
    ) -> Result<Option<i64>, Error>
    where
        F: FnOnce(u32) -> Fut,
        Fut: Future<Output = Result<u32, ()>>,
    {
        let call = lane
            .try_start(deadline, || async {
                let Some((id, input)) = self.claim().await? else {
                    return Ok(None);
                };
                if Instant::now() >= deadline {
                    return Err(Error::Unconfirmed);
                }
                let value = operation(input).await.map_err(|_| Error::Unconfirmed)?;
                self.complete(id, value)
                    .await
                    .map_err(|_| Error::Unconfirmed)?;
                Ok(Some(id))
            })
            .map_err(|_| Error::Busy)?;
        call.await.map_err(|err| match err {
            yuzuriha::Failure::Deadline => Error::Unconfirmed,
            yuzuriha::Failure::Upstream(e) => e,
        })
    }
}

#[cfg(test)]
mod tests;
