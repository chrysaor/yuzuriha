//! Reviewed open-loop fixture. Only the local driver writes to stdin.
use yuzuriha::circuit::{Admission, Breaker, Permit, Policy, Rejected};
#[path = "../../../examples/split/stages.rs"]
mod stages;

use std::{
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::Semaphore,
    task::JoinSet,
    time::{Duration, Instant, sleep, timeout_at},
};
use yuzuriha::{AdaptivePool, AdmissionError, Failure, Tenant, TenantPolicy};

// Only the single-threaded driver owns this list. The operation owns the
// strong reference until lookup completion or cancellation, never through ACK.
#[derive(Default)]
struct LiveLookups(Vec<Weak<OnceLock<Instant>>>);

impl LiveLookups {
    fn track(&mut self) -> Arc<OnceLock<Instant>> {
        let marker = Arc::new(OnceLock::new());
        self.0.push(Arc::downgrade(&marker));
        marker
    }

    fn sample(&mut self, now: Instant) -> (usize, u128) {
        let mut oldest = Duration::ZERO;
        self.0.retain(|weak| {
            let Some(marker) = weak.upgrade() else {
                return false;
            };
            if let Some(start) = marker.get() {
                oldest = oldest.max(now.saturating_duration_since(*start));
            }
            true
        });
        let limit = if oldest >= Duration::from_millis(50) {
            4
        } else {
            8
        };
        (limit, oldest.as_micros())
    }
}

// An incident has its own signal. A late completion can only write to
// the incident in which it was admitted, even after natural recovery.
#[derive(Default)]
struct Signal(OnceLock<(usize, Instant)>);

impl Signal {
    fn observe(&self, id: usize, start: Instant, deadline: Instant, result: &Result<usize, Stop>) {
        let now = Instant::now();
        if result.is_ok() && now < deadline && now - start < Duration::from_millis(50) {
            let _ = self.0.set((id, start));
        }
    }
}

#[derive(Default)]
struct Recovery(Option<Arc<Signal>>);

impl Recovery {
    // Zero means no override. Otherwise record the source request ID plus one.
    fn update(
        &mut self,
        live: &mut LiveLookups,
        now: Instant,
        sample: &mut (usize, u128),
    ) -> usize {
        if sample.0 == 8 {
            self.0 = None;
            return 0;
        }
        let signal = self.0.get_or_insert_with(Arc::default);
        let Some(&(id, start)) = signal.0.get() else {
            return 0;
        };
        // Retire observations, never tickets. Preserve queued and newer work.
        live.0.retain(|weak| {
            weak.upgrade()
                .is_some_and(|marker| marker.get().is_none_or(|t| *t >= start))
        });
        *sample = live.sample(now);
        self.0 = (sample.0 == 4).then(Arc::default);
        if sample.0 == 8 { id + 1 } else { 0 }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Stop {
    Cancelled,
    Budget,
}

// The outer timer ends only the wait for admission. The original pool
// deadline remains in force once the operation has entered.
async fn run_until_started(
    job: impl Future<Output = Result<usize, Failure<Stop>>>,
    started: &OnceLock<Duration>,
    cutoff: Instant,
) -> Result<usize, Failure<Stop>> {
    tokio::pin!(job);
    match timeout_at(cutoff, &mut job).await {
        Ok(result) => result,
        Err(_) if started.get().is_some() => job.await,
        Err(_) => Err(Failure::Upstream(Stop::Budget)),
    }
}

async fn enter(
    marker: Option<&OnceLock<Duration>>,
    submitted: Instant,
    cutoff: Option<Instant>,
    operation: impl Future<Output = Result<usize, Stop>>,
) -> Result<usize, Stop> {
    // A ready grant may win the timeout poll exactly at the cutoff.
    let now = Instant::now();
    if cutoff.is_some_and(|end| now >= end) {
        return Err(Stop::Budget);
    }
    if let Some(marker) = marker {
        marker.set(now - submitted).unwrap();
    }
    operation.await
}

// One writer at a time on the current-thread fixture. Zero means cold.
#[derive(Default)]
struct Estimate(AtomicU64);

impl Estimate {
    fn observe(&self, elapsed: Duration) {
        let sample = elapsed.as_micros().clamp(1, 100_000) as u64;
        let old = self.0.load(Ordering::Relaxed);
        let next = if old == 0 {
            sample
        } else {
            (7 * old + sample) / 8
        };
        self.0.store(next, Ordering::Relaxed);
    }

    fn reserve_ms(&self) -> u64 {
        match self.0.load(Ordering::Relaxed) {
            0 => 25,
            us => (us.div_ceil(1000) + 5).min(45),
        }
    }
}

async fn work(
    id: usize,
    tenant: usize,
    kind: &str,
    lookup_ms: u64,
    estimate: Option<&Estimate>,
) -> Result<usize, Stop> {
    // Cancel a stalled lookup or hold the slot through consumer acknowledgement.
    let start = Instant::now();
    match kind {
        "stall" => return std::future::pending().await,
        "cancel" => {
            let stalled = std::future::pending::<()>();
            tokio::time::timeout(Duration::from_millis(5), stalled)
                .await
                .unwrap_err();
            return Err(Stop::Cancelled);
        }
        "normal" | "slow" => sleep(Duration::from_millis(lookup_ms)).await,
        _ => panic!("unknown scenario"),
    }
    if let Some(estimate) = estimate {
        estimate.observe(start.elapsed());
    }
    let result = tenant * 1_000_000 + id + 1;
    if kind == "slow" {
        sleep(Duration::from_millis(30)).await;
    }
    Ok(result)
}

fn report(id: usize, result: Result<usize, Failure<Stop>>, wait_us: Option<u128>, telemetry: &str) {
    let suffix = wait_us.map_or_else(String::new, |us| format!(" {us}"));
    match result {
        Ok(value) => println!("{id} {value}{suffix}{telemetry}"),
        Err(Failure::Deadline) => println!("{id} deadline{suffix}{telemetry}"),
        Err(Failure::Upstream(Stop::Budget)) => println!("{id} budget{suffix}{telemetry}"),
        Err(Failure::Upstream(Stop::Cancelled)) => println!("{id} cancelled{suffix}{telemetry}"),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mode = std::env::args().nth(1).unwrap();
    assert!(matches!(mode.as_str(), "adaptive" | "tokio"));
    let flag = std::env::args().nth(2);
    let fresh = flag.as_deref() == Some("--freshQueue");
    let adaptive_queue = fresh || flag.as_deref() == Some("--liveQueue");
    let mut recovery: [Recovery; 2] = Default::default();
    let mut live: [LiveLookups; 2] = Default::default();
    let timed = flag.as_deref() == Some("--timed4");
    let probe_only = timed || flag.as_deref() == Some("--probe4");
    let hold_limit = match flag.as_deref() {
        Some("--hold4" | "--probe4" | "--timed4") => 4,
        Some("--hold8") => 8,
        _ => 0,
    };
    let outage = hold_limit > 0
        || matches!(
            flag.as_deref(),
            Some("--apiShared" | "--apiCap" | "--apiBreaker")
        );
    let protected = hold_limit > 0 || flag.as_deref() == Some("--apiBreaker");
    let policy = match hold_limit {
        0 => Policy::Reject,
        per_tenant if probe_only => Policy::DuringProbe {
            total: 2 * per_tenant,
            per_tenant,
        },
        per_tenant => Policy::WhileOpen {
            total: 2 * per_tenant,
            per_tenant,
        },
    };
    let breakers: [Breaker; 2] = std::array::from_fn(|_| {
        Breaker::new(3.try_into().unwrap(), Duration::from_millis(25), policy)
    });
    let split = outage
        || adaptive_queue
        || matches!(
            flag.as_deref(),
            Some(
                "--split16"
                    | "--split32"
                    | "--peerWait16"
                    | "--split2048"
                    | "--equal6"
                    | "--equal8"
            )
        );
    let cpu = Arc::new(Semaphore::new(1));

    let two_apis = split
        || matches!(
            flag.as_deref(),
            Some("--apiBase" | "--apiFixed" | "--apiLearned")
        );
    let estimates: [Arc<Estimate>; 2] = Default::default();
    let reserve_ms = match flag.as_deref() {
        Some("--apiFixed") => Some(25),
        Some("--reserve15") => Some(15),
        Some("--reserve45") => Some(45),
        _ => None,
    };
    let symmetric = two_apis
        || reserve_ms.is_some()
        || matches!(flag.as_deref(), Some("--symmetric" | "--symmetric4"));
    let cap = match flag.as_deref() {
        Some("--split2048") => 2048,
        Some("--split32") => 32,
        _ if symmetric => 16,
        Some("--slots16" | "--dynamic16" | "--peer16x8") if mode == "adaptive" => 16,
        _ => 8,
    };
    let result_limit = if cap == 2048 { cap + 4 } else { 32 };
    let results = [(); 2].map(|_| Arc::new(Semaphore::new(result_limit)));
    let queue = match flag.as_deref() {
        Some("--peerWait16") => 16,
        Some("--equal6") => 6,
        Some("--equal8" | "--liveQueue" | "--freshQueue") => 8,
        _ if two_apis || reserve_ms.is_some() => 4,
        Some("--queue4" | "--symmetric4") => 4,
        Some("--queue8" | "--peer8" | "--peer16x8") => 8,
        Some("--queue16") => 16,
        _ => 0,
    };
    let immediate = if queue == 0 { "" } else { " 0" };
    let policy = match flag.as_deref() {
        _ if symmetric && mode == "adaptive" => TenantPolicy::Dynamic {
            slow_after: Duration::from_millis(50),
        },
        Some("--slots8" | "--slots16") if mode == "adaptive" => TenantPolicy::Fixed,
        None | Some("--guard" | "--fixed") => TenantPolicy::Fixed,
        Some(
            "--dynamic" | "--dynamic16" | "--peer16x8" | "--queue4" | "--queue8" | "--queue16"
            | "--peer8",
        ) if mode == "adaptive" => TenantPolicy::Dynamic {
            slow_after: Duration::from_millis(20),
        },
        _ => panic!("unsupported policy"),
    };
    let guard = matches!(flag.as_deref(), Some("--guard" | "--fixed"));
    let mut routes = vec![cap; if two_apis { 2 } else { 1 }];
    if outage && flag.as_deref() != Some("--apiShared") {
        routes[1] = 12;
    }
    let api_cap = routes.last().copied().unwrap();
    let cfg = Tenant {
        base: cap / 2,
        max: cap,
        weight: 1,
        queue,
        routes: routes.clone(),
    };
    let mut first = cfg.clone();
    if matches!(flag.as_deref(), Some("--peer8" | "--peer16x8")) {
        first.queue = 0;
    }
    if flag.as_deref() == Some("--peerWait16") {
        first.queue = 4;
    }
    let first_queue = first.queue;
    if guard {
        first.max = cap / 2;
    }
    let peer_policy = if symmetric {
        policy
    } else {
        TenantPolicy::Fixed
    };
    let pool = AdaptivePool::with_policies(cap, routes, vec![(first, policy), (cfg, peer_policy)])
        .unwrap();
    let first_slots = Arc::new(Semaphore::new(cap / 2));
    let slots = Arc::new(Semaphore::new(cap));
    let mut jobs = JoinSet::new();
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let origin = Instant::now();
    let mut calibrated = false;
    println!("ready");
    loop {
        let line = tokio::select! {
            result = jobs.join_next(), if !jobs.is_empty() => {
                result.unwrap().unwrap();
                continue;
            }
            line = lines.next_line() => line.unwrap(),
        };
        let Some(line) = line else { break };
        if line == "limits" && split {
            if hold_limit > 0 {
                println!("{cap} {first_queue} {queue} {result_limit} {api_cap} {hold_limit}");
            } else if outage {
                println!("{cap} {first_queue} {queue} {result_limit} {api_cap}");
            } else {
                println!("{cap} {first_queue} {queue} {result_limit}");
            }
            continue;
        }
        if line == "policy" && mode == "adaptive" {
            let active = match policy {
                TenantPolicy::Dynamic { slow_after }
                    if (cap == 16 || split)
                        && slow_after == Duration::from_millis(50)
                        && peer_policy == policy
                        && (first_queue == queue || (split && first_queue == 4)) =>
                {
                    match (queue, reserve_ms) {
                        (6, None) if split && cap == 16 && first_queue == 6 => "equal6",
                        (8, None) if fresh && cap == 16 && first_queue == 8 => "freshQueue",
                        (8, None) if adaptive_queue && cap == 16 && first_queue == 8 => "liveQueue",
                        (8, None) if split && cap == 16 && first_queue == 8 => "equal8",
                        (16, None) if split && cap == 16 && first_queue == 4 => "peerWait16",
                        (4, None) if timed && api_cap == 12 => "timed4",
                        (4, None) if probe_only && api_cap == 12 => "probe4",
                        (4, None) if hold_limit == 4 && api_cap == 12 => "hold4",
                        (4, None) if hold_limit == 8 && api_cap == 12 => "hold8",
                        (4, None) if protected && api_cap == 12 => "apiBreaker",
                        (4, None) if outage && api_cap == 12 => "apiCap",
                        (4, None) if outage && api_cap == 16 => "apiShared",
                        (4, None) if split && cap == 2048 => "split2048",
                        (4, None) if split && cap == 32 => "split32",
                        (4, None) if split => "split16",
                        (4, Some(25)) if two_apis => "apiFixed",
                        (4, None) if flag.as_deref() == Some("--apiLearned") => "apiLearned",
                        (4, None) if two_apis => "apiBase",
                        (0, None) => "symmetric",
                        (4, None) => "symmetric4",
                        (4, Some(15)) => "reserve15",
                        (4, Some(45)) => "reserve45",
                        _ => panic!("unexpected symmetric queue"),
                    }
                }
                TenantPolicy::Dynamic { .. } if cap == 16 && queue == 8 && first_queue == 0 => {
                    "peer16x8"
                }
                TenantPolicy::Dynamic { .. } if cap == 16 && queue == 0 => "dynamic16",
                TenantPolicy::Dynamic { .. } if queue == 4 => "queue4",
                TenantPolicy::Dynamic { .. } if queue == 8 && first_queue == 0 => "peer8",
                TenantPolicy::Dynamic { .. } if queue == 8 => "queue8",
                TenantPolicy::Dynamic { .. } if queue == 16 => "queue16",
                TenantPolicy::Dynamic { .. } => "dynamic",
                TenantPolicy::Fixed if guard => "fixed",
                TenantPolicy::Fixed if cap == 16 => "slots16",
                TenantPolicy::Fixed if flag.as_deref() == Some("--slots8") => "slots8",
                TenantPolicy::Fixed => "shared",
            };
            println!("{active}");
            continue;
        }
        // Docker clock probes switch this connection to an elapsed-time
        // coordinate. A wall-clock correction must not extend any deadline.
        if line == "clock" {
            calibrated = true;
            println!("clock {}", origin.elapsed().as_millis());
            continue;
        }
        let now = if calibrated {
            origin.elapsed().as_millis()
        } else {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis()
        } as u64;
        let mut fields = line.split_whitespace();
        let id: usize = fields.next().unwrap().parse().unwrap();
        let tenant: usize = fields.next().unwrap().parse().unwrap();
        let kind = fields.next().unwrap().to_owned();
        let due: u64 = fields.next().unwrap().parse().unwrap();
        assert!(id < 1_000_000 && tenant < 2 && fields.next().is_none());
        // Deterministic routing independent of outcome, tenant and scenario.
        let api = if two_apis { (id / 8) % 2 } else { 0 };
        let lookup_ms = if two_apis { [5, 20][api] } else { 10 };
        let (kind, lookup_ms) = match kind.as_str() {
            "delay5" | "delay40" | "delay500" if protected && api == 1 => {
                ("normal".to_owned(), kind[5..].parse().unwrap())
            }
            _ => (kind, lookup_ms),
        };
        let learned = flag.as_deref() == Some("--apiLearned");
        let estimate = (learned || timed).then(|| estimates[api].clone());
        // A hold budget never changes the pool dispatch cutoff.
        let reserve_ms = learned.then(|| estimates[api].reserve_ms()).or(reserve_ms);
        let mut signal = None;
        let mut reopened_by = 0;
        let sample = adaptive_queue.then(|| {
            let now = Instant::now();
            let mut sample = live[tenant].sample(now);
            if fresh {
                reopened_by = recovery[tenant].update(&mut live[tenant], now, &mut sample);
                signal = recovery[tenant].0.clone();
            }
            sample
        });
        let submitted = Instant::now();
        let at = submitted + Duration::from_millis(due.saturating_sub(now).min(100));
        let hold_ms = if timed {
            estimates[api].reserve_ms()
        } else {
            50
        };
        let mut waiting = None;
        let permit = if protected && now < due {
            let until = at.min(submitted + Duration::from_millis(hold_ms));
            match breakers[api].try_acquire(tenant, until) {
                Ok(Admission::Ready(permit)) => Some(permit),
                Ok(Admission::Waiting(ticket)) => {
                    waiting = Some(ticket);
                    None
                }
                Err(Rejected::Expired) => {
                    println!("{id} deadline 0 0 expired");
                    continue;
                }
                Err(reason) => {
                    let state = if reason == Rejected::Full {
                        "full"
                    } else {
                        "blocked"
                    };
                    println!("{id} rejected 0 0 {state}");
                    continue;
                }
            }
        } else {
            None
        };
        let telemetry = if outage {
            let state = if now >= due {
                "expired"
            } else if permit.as_ref().is_some_and(|p| p.is_probe()) {
                "probe"
            } else {
                "pass"
            };
            format!(" 0 {state}")
        } else if let Some((limit, age)) = sample {
            if fresh {
                format!(" 0 {limit} {age} {reopened_by}")
            } else {
                format!(" 0 {limit} {age}")
            }
        } else if two_apis {
            format!(" {}", reserve_ms.unwrap_or(0))
        } else {
            String::new()
        };
        if now >= due {
            println!("{id} deadline{immediate}{telemetry}");
            continue;
        }
        let cutoff = reserve_ms.map(|ms| at - Duration::from_millis(ms));
        if cutoff.is_some_and(|end| submitted >= end) {
            println!("{id} budget 0{telemetry}");
            continue;
        }
        // Both routes span the full pool. With a queued tenant, a new
        // arrival cannot bypass its waiters. No task switches before try_start.
        if sample.is_some_and(|(limit, _)| limit < queue && pool.snapshot().queued[tenant] >= limit)
        {
            println!("{id} rejected{immediate}{telemetry}");
            continue;
        }
        let lookup = adaptive_queue.then(|| live[tenant].track());
        let reservation = if split {
            let Ok(slot) = results[tenant].clone().try_acquire_owned() else {
                println!("{id} rejected{immediate}{telemetry}");
                continue;
            };
            Some((slot, cpu.clone()))
        } else {
            None
        };
        let defer_ack = split && kind == "slow";
        let started = (queue > 0).then(|| Arc::new(OnceLock::new()));
        let marker = started.clone();
        let op = move || async move {
            let start = Instant::now();
            if let Some(lookup) = &lookup {
                lookup.set(start).unwrap();
            }
            let result = enter(
                marker.as_deref(),
                submitted,
                cutoff,
                work(
                    id,
                    tenant,
                    if defer_ack { "normal" } else { &kind },
                    lookup_ms,
                    estimate.as_deref(),
                ),
            )
            .await;
            if let Some(signal) = signal {
                signal.observe(id, start, at, &result);
            }
            result
        };
        if mode == "adaptive" {
            let held = waiting.is_some();
            let submit = move |pool: &AdaptivePool, permit: Option<Permit>, telemetry: String| {
                match pool.try_start(tenant, api, at, op) {
                    Ok(job) => Some(async move {
                        let result = if let Some((slot, cpu)) = reservation {
                            let network = async {
                                let outcome = job.await;
                                if let Some(permit) = permit {
                                    match &outcome {
                                        Ok(_) => permit.success(),
                                        Err(Failure::Deadline)
                                            if started.as_ref().unwrap().get().is_some() =>
                                        {
                                            permit.failure()
                                        }
                                        _ => {}
                                    }
                                }
                                outcome
                            };
                            stages::finish(
                                network,
                                slot,
                                &cpu,
                                at,
                                std::convert::identity,
                                async move |_| {
                                    if defer_ack {
                                        sleep(Duration::from_millis(30)).await;
                                    }
                                },
                            )
                            .await
                        } else {
                            match cutoff {
                                Some(end) => {
                                    run_until_started(job, started.as_deref().unwrap(), end).await
                                }
                                None => job.await,
                            }
                        };
                        // A deadline may fire before dispatch or during work.
                        let wait = started.map(|marker| {
                            marker
                                .get()
                                .copied()
                                .unwrap_or_else(|| submitted.elapsed())
                                .as_micros()
                        });
                        report(id, result, wait, &telemetry);
                    }),
                    Err(error @ (AdmissionError::QueueFull | AdmissionError::Expired)) => {
                        let result = if error == AdmissionError::Expired {
                            "deadline"
                        } else {
                            "rejected"
                        };
                        if held {
                            println!(
                                "{id} {result} {}{telemetry}",
                                submitted.elapsed().as_micros()
                            );
                        } else {
                            println!("{id} {result}{immediate}{telemetry}");
                        }
                        None
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            if let Some(ticket) = waiting {
                let pool = pool.clone();
                jobs.spawn(async move {
                    let budget = if probe_only {
                        format!(" {hold_ms}")
                    } else {
                        String::new()
                    };
                    let job = match ticket
                        .dispatch(|grant| submit(&pool, Some(grant), format!(" 0 resumed{budget}")))
                        .await
                    {
                        Ok(job) => job,
                        Err(reason) => {
                            let reason = if reason == Rejected::Expired {
                                "holdEnd"
                            } else {
                                "probeEnd"
                            };
                            let result = if Instant::now() >= at {
                                "deadline"
                            } else {
                                "rejected"
                            };
                            println!(
                                "{id} {result} {} 0 {reason}{budget}",
                                submitted.elapsed().as_micros()
                            );
                            return;
                        }
                    };
                    if let Some(job) = job {
                        job.await;
                    }
                });
            } else if let Some(job) = submit(&pool, permit, telemetry) {
                jobs.spawn(job);
            }
        } else if let Ok(permit) = slots.clone().try_acquire_owned() {
            let local = if guard && tenant == 0 {
                let Ok(slot) = first_slots.clone().try_acquire_owned() else {
                    drop(permit);
                    println!("{id} rejected");
                    continue;
                };
                Some(slot)
            } else {
                None
            };
            jobs.spawn(async move {
                let result = match timeout_at(at, op()).await {
                    Ok(result) if Instant::now() < at => result.map_err(Failure::Upstream),
                    _ => Err(Failure::Deadline),
                };
                drop(local);
                drop(permit);
                report(id, result, None, "");
            });
        } else {
            println!("{id} rejected");
        }
    }
    while let Some(result) = jobs.join_next().await {
        result.unwrap();
    }
    assert!(breakers.iter().all(|b| b.waiting() == 0));
    for mut lookups in live {
        assert_eq!(lookups.sample(Instant::now()), (8, 0));
        assert!(lookups.0.is_empty());
    }
    assert_eq!(cpu.available_permits(), 1);
    assert!(
        results
            .iter()
            .all(|r| r.available_permits() == result_limit)
    );
    assert_eq!(pool.snapshot().active, 0);
    assert_eq!(pool.snapshot().queued, [0, 0]);
    assert_eq!(slots.available_permits(), cap);
    assert_eq!(first_slots.available_permits(), cap / 2);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::advance;

    #[tokio::test(start_paused = true)]
    async fn fresh_success_reopens_only_its_tenant_and_keeps_newer_observations() {
        let [mut a, mut b]: [LiveLookups; 2] = Default::default();
        let [mut ra, mut rb]: [Recovery; 2] = Default::default();
        let old = a.track();
        let peer = b.track();
        old.set(Instant::now()).unwrap();
        peer.set(Instant::now()).unwrap();
        advance(Duration::from_millis(50)).await;
        let start = Instant::now();
        ra.update(&mut a, start, &mut (4, 50_000));
        rb.update(&mut b, start, &mut (4, 50_000));
        let signal = ra.0.clone().unwrap();
        let deadline = start + Duration::from_millis(100);
        signal.observe(1, start, deadline, &Err(Stop::Cancelled));
        signal.observe(2, start, start, &Ok(42));
        signal.observe(3, *old.get().unwrap(), deadline, &Ok(42));
        assert!(signal.0.get().is_none());
        advance(Duration::from_millis(1)).await;
        let newer = a.track();
        newer.set(Instant::now()).unwrap();
        signal.observe(4, start, deadline, &Ok(42));
        let now = Instant::now();
        let mut sample = a.sample(now);
        assert_eq!(ra.update(&mut a, now, &mut sample), 5);
        assert_eq!(sample, (8, 0));
        assert_eq!(rb.update(&mut b, now, &mut (4, 51_000)), 0);
        assert_eq!(b.sample(now).0, 4);
        advance(Duration::from_millis(50)).await;
        assert_eq!(a.sample(Instant::now()), (4, 50_000));
    }

    #[tokio::test(start_paused = true)]
    async fn previous_incident_cannot_release_a_later_one() {
        let mut live = LiveLookups::default();
        let mut state = Recovery::default();
        let now = Instant::now();
        state.update(&mut live, now, &mut (4, 50_000));
        let stale = state.0.clone().unwrap();
        state.update(&mut live, now, &mut (8, 0));
        let mut next = (4, 50_000);
        state.update(&mut live, now, &mut next);
        stale.observe(2, now, now + Duration::from_millis(100), &Ok(42));
        assert_eq!(state.update(&mut live, now, &mut next), 0);
        assert_eq!(next.0, 4);
    }

    #[tokio::test(start_paused = true)]
    async fn only_live_lookups_constrain_their_own_tenant() {
        let [mut a, mut b]: [LiveLookups; 2] = Default::default();
        let queued = a.track();
        advance(Duration::from_millis(80)).await;
        assert_eq!(a.sample(Instant::now()), (8, 0));
        queued.set(Instant::now()).unwrap();
        advance(Duration::from_micros(49_999)).await;
        assert_eq!(a.sample(Instant::now()), (8, 49_999));
        advance(Duration::from_micros(1)).await;
        assert_eq!(a.sample(Instant::now()), (4, 50_000));
        assert_eq!(b.sample(Instant::now()), (8, 0));
        let fresh = a.track();
        fresh.set(Instant::now()).unwrap();
        drop(queued);
        assert_eq!(a.sample(Instant::now()), (8, 0));
        drop(fresh);
        drop(a.track());
        assert_eq!(a.sample(Instant::now()), (8, 0));
        assert!(a.0.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn estimates_exclude_consumer_time_and_unfinished_lookups() {
        let [a, b]: [Estimate; 2] = Default::default();
        assert_eq!(a.reserve_ms(), 25);
        work(0, 0, "slow", 5, Some(&a)).await.unwrap();
        assert_eq!(a.reserve_ms(), 10);
        assert_eq!(
            work(1, 1, "cancel", 20, Some(&b)).await,
            Err(Stop::Cancelled)
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(60), work(2, 0, "stall", 20, Some(&b)))
                .await
                .is_err()
        );
        assert_eq!(b.reserve_ms(), 25);
        a.observe(Duration::from_millis(21));
        assert_eq!(a.reserve_ms(), 12);
        b.observe(Duration::from_millis(90));
        assert_eq!(b.reserve_ms(), 45);
        assert_eq!(a.reserve_ms(), 12);
    }

    #[tokio::test(start_paused = true)]
    async fn hold_estimate_tracks_latency_without_extending_a_ticket() {
        let estimate = Estimate::default();
        estimate.observe(Duration::from_micros(1));
        let breaker = Breaker::new(
            1.try_into().unwrap(),
            Duration::ZERO,
            Policy::DuringProbe {
                total: 4,
                per_tenant: 4,
            },
        );
        let frozen = estimate.reserve_ms();
        let until = Instant::now() + Duration::from_millis(frozen);
        let Admission::Ready(first) = breaker.try_acquire(0, until).unwrap() else {
            panic!()
        };
        first.failure();
        let Admission::Ready(probe) = breaker.try_acquire(0, until).unwrap() else {
            panic!()
        };
        let Admission::Waiting(ticket) = breaker.try_acquire(0, until).unwrap() else {
            panic!()
        };
        assert_eq!(frozen, 6);
        for _ in 0..32 {
            estimate.observe(Duration::from_millis(80));
        }
        assert_eq!(estimate.reserve_ms(), 45);
        assert_eq!(ticket.dispatch(drop).await.err(), Some(Rejected::Expired));
        assert_eq!(Instant::now(), until);
        probe.success();
        assert_eq!(breaker.waiting(), 0);
        for _ in 0..96 {
            estimate.observe(Duration::from_millis(5));
        }
        assert_eq!(estimate.reserve_ms(), 10);
    }

    #[tokio::test(start_paused = true)]
    async fn delayed_grant_at_cutoff_never_polls_work() {
        let marker = OnceLock::new();
        let now = Instant::now();
        let cutoff = now + Duration::from_millis(55);
        let job = enter(Some(&marker), now, Some(cutoff), async {
            panic!("late work")
        });
        advance(Duration::from_millis(55)).await;
        assert_eq!(job.await, Err(Stop::Budget));
        assert!(marker.get().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_ticket_expires_but_started_work_keeps_its_deadline() {
        let pool = AdaptivePool::new(
            1,
            vec![1],
            vec![Tenant {
                base: 1,
                max: 1,
                queue: 1,
                weight: 1,
                routes: vec![1],
            }],
        )
        .unwrap();
        let now = Instant::now();
        let deadline = now + Duration::from_millis(100);
        let cutoff = now + Duration::from_millis(15);
        let held = pool
            .try_start(0, 0, deadline, std::future::pending::<Result<(), ()>>)
            .unwrap();
        let marker = OnceLock::new();
        let queued = pool
            .try_start(0, 0, deadline, || async { panic!("still blocked") })
            .unwrap();
        assert_eq!(
            run_until_started(queued, &marker, cutoff).await,
            Err(Failure::Upstream(Stop::Budget))
        );
        assert_eq!(pool.snapshot().queued, [0]);
        assert_eq!(pool.snapshot().active, 1);
        drop(held);
        let cutoff = now + Duration::from_millis(25);
        let job = pool
            .try_start(0, 0, deadline, || {
                enter(Some(&marker), now, Some(cutoff), async {
                    sleep(Duration::from_millis(40)).await;
                    Ok(42)
                })
            })
            .unwrap();
        assert_eq!(run_until_started(job, &marker, cutoff).await, Ok(42));
        assert_eq!(pool.snapshot().active, 0);
    }
}
