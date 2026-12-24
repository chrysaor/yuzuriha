#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{future::Future, sync::Arc};
use tokio::{
    sync::Semaphore,
    time::{Instant, timeout_at},
};

/// Shared fixed concurrency budget across all its lanes.
#[derive(Debug, Clone)]
pub struct Pool(Arc<Semaphore>);

/// A per-dependency budget that also consumes pool capacity.
#[derive(Debug, Clone)]
pub struct Lane {
    global: Pool,
    local: Arc<Semaphore>,
}

/// Nothing has been sent when admission fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// The deadline had already passed.
    Expired,
    /// The dependency has no free slots.
    LaneFull,
    /// The shared pool has no free slots.
    PoolFull,
}

/// A deadline is not evidence that the remote side did nothing.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure<E> {
    /// The absolute deadline elapsed during waiting or execution.
    Deadline,
    /// The operation returned an error before the deadline.
    Upstream(E),
}

pub mod circuit;
mod error;
pub use error::InvalidLimit;

fn permits(limit: usize) -> Result<Arc<Semaphore>, InvalidLimit> {
    if !(1..=Semaphore::MAX_PERMITS).contains(&limit) {
        return Err(InvalidLimit(limit));
    }
    Ok(Arc::new(Semaphore::new(limit)))
}

impl Pool {
    /// # Panics
    /// Panics if the limit is zero or exceeds Tokio's semaphore limit.
    pub fn new(limit: usize) -> Self {
        Self::try_new(limit).expect("invalid pool limit")
    }

    /// Validate a configured limit in 1..=Tokio's semaphore maximum.
    pub fn try_new(limit: usize) -> Result<Self, InvalidLimit> {
        permits(limit).map(Self)
    }

    /// Allocate once per configured dependency. Cloning shares both budgets.
    /// # Panics
    /// Panics if the limit is zero or exceeds Tokio's semaphore limit.
    pub fn lane(&self, limit: usize) -> Lane {
        self.try_lane(limit).expect("invalid lane limit")
    }

    /// Create a shared lane or return the invalid configured limit.
    pub fn try_lane(&self, limit: usize) -> Result<Lane, InvalidLimit> {
        Ok(Lane {
            global: self.clone(),
            local: permits(limit)?,
        })
    }

    /// Currently free slots in this budget. This value can change immediately.
    pub fn available(&self) -> usize {
        self.0.available_permits()
    }
}

impl Lane {
    /// Currently free slots in this budget. This value can change immediately.
    pub fn available(&self) -> usize {
        self.local.available_permits()
    }

    /// Try admission synchronously. Drive the returned future immediately on
    /// a Tokio runtime with time enabled, or drop it to release both permits.
    /// Include body consumption in `operation`. Do not detach work inside it.
    /// CPU-bound or blocking operations cannot be preempted by timeout_at.
    ///
    /// Rejection order is expiry, lane capacity, then pool capacity.
    /// A pool rejection rolls back the lane permit.
    /// Both permits are reserved before this method returns.
    /// Admission at or after the deadline fails synchronously. Once admitted,
    /// the operation is skipped if the deadline has elapsed before dispatch.
    /// A result observed at or after the deadline becomes [`Failure::Deadline`].
    pub fn try_start<F, Fut, T, E>(
        &self,
        deadline: Instant,
        operation: F,
    ) -> Result<impl Future<Output = Result<T, Failure<E>>> + use<F, Fut, T, E>, Rejected>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        if Instant::now() >= deadline {
            return Err(Rejected::Expired);
        }
        let local = self
            .local
            .clone()
            .try_acquire_owned()
            .map_err(|_| Rejected::LaneFull)?;
        let global = self
            .global
            .0
            .clone()
            .try_acquire_owned()
            .map_err(|_| Rejected::PoolFull)?;

        Ok(async move {
            let _lease = (local, global);
            if Instant::now() >= deadline {
                return Err(Failure::Deadline);
            }
            let result = timeout_at(deadline, async move { operation().await }).await;
            match result {
                Ok(value) if Instant::now() < deadline => value.map_err(Failure::Upstream),
                _ => Err(Failure::Deadline),
            }
        })
    }
}

mod adaptive;
pub use adaptive::{
    AdaptivePool, AdmissionError, ConfigError, Snapshot, Tenant, TenantPolicy, UpstreamConfigError,
    UpstreamPolicy,
};
