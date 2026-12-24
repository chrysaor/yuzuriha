//! Per-upstream feedback, applied by the scheduler at release.
use super::{AdaptivePool, ConfigError, Tenant, TenantPolicy};
use std::{fmt, time::Duration};

/// Concurrency limits shared by all tenants using one upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamPolicy {
    /// A positive hard cap, as in [AdaptivePool::new].
    Fixed(usize),
    /// Adjust the limit using execution latency and pool headroom.
    Dynamic {
        /// Smallest limit after backing off. Must be positive.
        min: usize,
        /// Starting limit, between `min` and `max` inclusive.
        initial: usize,
        /// Largest limit, at most the pool size.
        max: usize,
        /// Positive latency target from invocation to observed completion.
        target: Duration,
    },
}

/// Configuration rejected by [AdaptivePool::with_upstream_policies].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamConfigError {
    /// Invalid policy at this upstream index.
    InvalidUpstream(usize),
    /// Invalid pool or tenant configuration.
    Pool(ConfigError),
}

impl fmt::Display for UpstreamConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUpstream(i) => write!(f, "invalid policy for upstream {i}"),
            Self::Pool(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for UpstreamConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Pool(e) => Some(e),
            Self::InvalidUpstream(_) => None,
        }
    }
}

impl AdaptivePool {
    /// Mix fixed and dynamic upstream limits with any tenant policies.
    ///
    /// A saturated upstream with pool headroom earns one more slot after
    /// its current limit's worth of successes at or below target. A slower
    /// success or a dispatched timeout with at least the target time available
    /// halves the limit (rounded down to the configured floor). Existing
    /// grants continue. Earlier grants cannot trigger repeated cuts.
    ///
    /// Queue residence and delay before invocation are excluded. Cancellation
    /// and operation errors are neutral. Include only upstream work in the
    /// operation, as local processing and executor stalls also affect latency.
    /// No background task or additional runtime features are required.
    pub fn with_upstream_policies(
        limit: usize,
        policies: Vec<UpstreamPolicy>,
        configs: Vec<(Tenant, TenantPolicy)>,
    ) -> Result<Self, UpstreamConfigError> {
        if limit == 0 {
            return Err(UpstreamConfigError::Pool(ConfigError::EmptyOrZero));
        }
        let mut limits = Vec::with_capacity(policies.len());
        let mut controls = Vec::with_capacity(policies.len());
        for (index, policy) in policies.into_iter().enumerate() {
            let (initial, control) = match policy {
                UpstreamPolicy::Fixed(n) if n > 0 => (n, None),
                UpstreamPolicy::Dynamic {
                    min,
                    initial,
                    max,
                    target,
                } if min > 0
                    && min <= initial
                    && initial <= max
                    && max <= limit
                    && !target.is_zero() =>
                {
                    (
                        initial,
                        Some(Controller {
                            min,
                            max,
                            target,
                            successes: 0,
                            epoch: 0,
                        }),
                    )
                }
                _ => return Err(UpstreamConfigError::InvalidUpstream(index)),
            };
            limits.push(initial);
            controls.push(control);
        }
        let pool =
            Self::with_policies(limit, limits, configs).map_err(UpstreamConfigError::Pool)?;
        pool.0.lock().unwrap().controls = controls;
        Ok(pool)
    }

    /// Current upstream admission limit, or `None` for an unknown index.
    /// Occupancy can exceed this value while old grants drain after a cut.
    pub fn upstream_limit(&self, upstream: usize) -> Option<usize> {
        self.0
            .lock()
            .unwrap()
            .upstream_limits
            .get(upstream)
            .copied()
    }
}

pub(super) struct Controller {
    min: usize,
    max: usize,
    target: Duration,
    successes: usize,
    pub(super) epoch: u64,
}

pub(super) enum Feedback {
    Fixed,
    Neutral,
    Success(Duration),
    Timeout(Duration),
}

impl Controller {
    pub(super) fn observe(
        &mut self,
        limit: &mut usize,
        epoch: u64,
        saturated: bool,
        feedback: &Feedback,
    ) {
        if self.epoch != epoch {
            return;
        }
        match feedback {
            Feedback::Success(elapsed) if *elapsed <= self.target => {
                if !saturated || *limit == self.max {
                    self.successes = 0;
                    return;
                }
                self.successes += 1;
                if self.successes == *limit {
                    *limit += 1;
                    self.successes = 0;
                }
            }
            Feedback::Timeout(budget) if *budget < self.target => {}
            Feedback::Success(_) | Feedback::Timeout(_) => {
                *limit = (*limit / 2).max(self.min);
                self.successes = 0;
                self.epoch = self.epoch.wrapping_add(1);
            }
            Feedback::Neutral | Feedback::Fixed => {}
        }
    }
}
