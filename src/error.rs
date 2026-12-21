use crate::{AdmissionError, ConfigError, Failure, Rejected};
use std::{error::Error, fmt};

/// Rejected fixed concurrency limit, including the supplied value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidLimit(pub usize);

impl fmt::Display for InvalidLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "concurrency limit {} is outside 1..={}",
            self.0,
            tokio::sync::Semaphore::MAX_PERMITS
        )
    }
}
impl Error for InvalidLimit {}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyOrZero => {
                f.write_str("expected tenants, upstreams and positive pool and upstream limits")
            }
            Self::InvalidTenant(i) => write!(f, "invalid configuration for tenant {i}"),
            Self::OvercommittedBases => f.write_str("tenant bases exceed pool capacity"),
        }
    }
}
impl Error for ConfigError {}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Expired => "deadline expired before admission",
            Self::LaneFull => "lane at capacity",
            Self::PoolFull => "pool at capacity",
        })
    }
}
impl Error for Rejected {}

impl fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Expired => "deadline expired before admission",
            Self::UnknownRoute => "unknown tenant or upstream",
            Self::Disabled => "route disabled",
            Self::QueueFull => "tenant queue full",
            Self::TicketExhausted => "queue ticket identifiers exhausted",
        })
    }
}
impl Error for AdmissionError {}

impl<E> fmt::Display for Failure<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Deadline => "call deadline elapsed",
            Self::Upstream(_) => "upstream operation failed",
        })
    }
}
impl<E: Error + 'static> Error for Failure<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Deadline => None,
            Self::Upstream(error) => Some(error),
        }
    }
}
