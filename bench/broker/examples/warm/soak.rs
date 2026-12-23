//! Linux-only measurements. No per-request history or unbounded producers.
use super::{LIMIT, WARM, transport::Transport};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::{
    task::JoinSet,
    time::{Instant, sleep_until},
};
use yuzuriha::{AdaptivePool, AdmissionError, Failure, Tenant};

pub(super) const RATE: usize = 15_000;
const MAX_SECONDS: usize = 3600;
const SLOTS: usize = 8192;

#[derive(Default, Debug)]
pub struct Probe {
    pub generation: AtomicUsize,
    pub heap: AtomicUsize,
    pub initial: AtomicUsize,
}

pub(super) fn profile(id: usize, tenants: usize) -> (usize, u64) {
    let peer = id * 4 / 15;
    if (id + 1) * 4 / 15 == peer {
        return (0, 500);
    }
    let second = id / RATE;
    let peers = tenants - 1;
    // Use each peer's own sequence. A global modulo 5 would assign
    // permanent faults to individual tenants in the 16-tenant case.
    let ms = if second >= WARM && (second - WARM) % 60 < 10 {
        match (peer / peers) % 5 {
            0 => 0,
            1 => 3000,
            _ => 1200,
        }
    } else {
        200
    };
    (1 + peer % peers, ms)
}

pub(super) fn capacity(i: usize, n: usize) -> usize {
    if i == 0 {
        6144
    } else {
        2048 / (n - 1) + usize::from(i <= 2048 % (n - 1))
    }
}
fn due(id: usize) -> Duration {
    Duration::from_nanos(id as u64 * 1_000_000_000 / RATE as u64)
}

struct Completed {
    id: usize,
    end: Duration,
    result: Result<(bool, Option<Duration>), Failure<()>>,
}

// Fixed 100 us buckets up to two seconds, plus an overflow bin.
#[derive(Default)]
struct Delay {
    counts: Vec<u32>,
    samples: u32,
}

impl Delay {
    const OVERFLOW: usize = 20_001;

    fn push(&mut self, elapsed: Duration) {
        if self.counts.is_empty() {
            self.counts.resize(Self::OVERFLOW + 1, 0);
        }
        let bucket = elapsed
            .as_nanos()
            .div_ceil(100_000)
            .min(Self::OVERFLOW as u128);
        self.counts[bucket as usize] += 1;
        self.samples += 1;
    }

    fn percentile(&self, percent: u64) -> usize {
        let rank = (u64::from(self.samples) * percent).div_ceil(100);
        let mut total = 0;
        for (i, &count) in self.counts.iter().enumerate() {
            total += u64::from(count);
            if total >= rank {
                return i * 100;
            }
        }
        0
    }

    fn report(&self, name: &str) {
        println!(
            "delay,{name},{},{},{},{},{}",
            self.samples,
            self.percentile(50),
            self.percentile(95),
            self.percentile(99),
            self.counts.last().copied().unwrap_or_default()
        );
    }
}

#[derive(Default)]
struct Stats {
    after_cut: usize,
    queued: Delay,
    collected: Delay,
    offered: usize,
    ok: usize,
    // Scheduled arrivals, first five seconds and remainder.
    job_cap: [usize; 2],
    queue_full: [usize; 2],
    expired: usize,
    unavailable: usize,
    failed: usize,
    histogram: Vec<usize>,
}
impl Stats {
    fn rejected(&self) -> usize {
        self.job_cap.iter().chain(&self.queue_full).sum()
    }

    fn p99(&self) -> usize {
        if self.ok == 0 {
            return 0;
        }
        let mut sum = 0;
        for (i, count) in self.histogram.iter().enumerate() {
            sum += count;
            if sum >= (self.ok * 99).div_ceil(100) {
                return i + 1;
            }
        }
        unreachable!()
    }
}

fn record(row: Completed, collected: Duration, stats: &mut [Stats], seconds: &mut [usize]) {
    let (tenant, _) = profile(row.id, stats.len());
    let latency = row.end - due(row.id);
    if tenant == 0
        && matches!(row.result, Ok((true, _)))
        && latency < LIMIT
        && let Some(second) = (row.end.as_secs() as usize)
            .checked_sub(WARM)
            .and_then(|i| seconds.get_mut(i))
    {
        *second += 1;
    }
    if row.id < WARM * RATE {
        return;
    }
    let s = &mut stats[tenant];
    if tenant == 0 {
        s.collected.push(collected - row.end);
    }
    if latency >= LIMIT || matches!(row.result, Err(Failure::Deadline)) {
        s.expired += 1;
    } else {
        match row.result {
            Ok((true, wait)) => {
                if tenant == 0
                    && let Some(elapsed) = wait
                {
                    s.queued.push(elapsed);
                }
                s.ok += 1;
                s.after_cut += usize::from(row.id >= (WARM + 21) * RATE);
                s.histogram[latency.as_millis() as usize] += 1;
            }
            Ok((false, _)) => s.unavailable += 1,
            Err(_) => s.failed += 1,
        }
    }
}

fn sample(probes: &[Arc<Probe>], second: usize, lag: Duration) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let field = |name: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap()
    };
    let fds = std::fs::read_dir("/proc/self/fd").unwrap().count();
    let sum = |get: fn(&Probe) -> &AtomicUsize| {
        probes.iter().map(|p| get(p).load(Relaxed)).sum::<usize>()
    };
    println!(
        "sample,{},{second},{},{},{},{},{},{},{},{}",
        probes.len(),
        field("VmRSS:"),
        field("VmHWM:"),
        field("Threads:"),
        fds,
        sum(|p| &p.generation),
        sum(|p| &p.initial),
        sum(|p| &p.heap),
        lag.as_micros()
    );
}

pub async fn run<F, Fut>(
    probes: Vec<Arc<Probe>>,
    seconds: usize,
    tls: Option<bool>,
    prime: bool,
    drain: bool,
    h2: super::transport::H2,
    verify: F,
) where
    F: Fn(usize, u32, Instant) -> Fut + Clone + Send + 'static,
    Fut: Future<Output = Result<(), ()>> + Send + 'static,
{
    let n = probes.len();
    assert!(matches!(n, 2 | 4 | 8 | 16) && matches!(seconds, 60 | MAX_SECONDS));
    let cfg = (0..n)
        .map(|i| {
            let cap = capacity(i, n);
            Tenant {
                base: cap,
                max: cap,
                weight: 1,
                queue: if i == 0 { 256 } else { 0 },
                routes: vec![cap],
            }
        })
        .collect();
    let pool = AdaptivePool::new(SLOTS, vec![SLOTS], cfg).unwrap();
    let (client, server, connections) = Transport::start(SLOTS, tls, prime, h2, n).await;
    let after_setup = connections.opened.load(Relaxed);
    let mut stats: Vec<_> = (0..n)
        .map(|_| Stats {
            histogram: vec![0; 2000],
            ..Default::default()
        })
        .collect();
    let mut bins = [0usize; MAX_SECONDS];
    let bins = &mut bins[..seconds];
    let mut jobs = JoinSet::new();
    let mut evicted = 0;
    let mut opened = [0; 2];
    let mut lag = Duration::ZERO;
    let start = Instant::now() + Duration::from_millis(100);
    for id in 0..(WARM + seconds) * RATE {
        let at = start + due(id);
        if Instant::now() < at {
            let timer = sleep_until(at);
            tokio::pin!(timer);
            while drain && !jobs.is_empty() && Instant::now() < at {
                tokio::select! {
                    biased;
                    _ = &mut timer => break,
                    Some(done) = jobs.join_next() => {
                        record(done.unwrap(), start.elapsed(), &mut stats, bins);
                    }
                }
            }
            if Instant::now() < at {
                timer.await;
            }
        }
        while let Some(done) = jobs.try_join_next() {
            record(done.unwrap(), start.elapsed(), &mut stats, bins);
        }
        if id >= RATE * WARM {
            let offset = id - RATE * WARM;
            if tls.is_some() && (offset == 0 || offset == RATE * 5) {
                opened[usize::from(offset != 0)] = connections.opened.load(Relaxed);
            }
            if tls == Some(true)
                && offset.is_multiple_of(RATE)
                && matches!(offset / RATE, 0 | 2 | 5 | 10 | 12 | 15)
            {
                connections.sample(offset / RATE);
            }
            if offset.is_multiple_of(RATE)
                && matches!(h2, super::transport::H2::Delayed { .. })
                && let Transport::Isolated(pools) = &client
            {
                let removed = pools.evict(Duration::from_secs(2));
                evicted += removed;
                if removed > 0 {
                    println!("evict,{},{}", offset / RATE, removed);
                }
            }
            if offset.is_multiple_of(RATE * 10) {
                sample(&probes, offset / RATE, lag);
                lag = Duration::ZERO;
            }
            lag = lag.max(at.elapsed());
        }
        let (tenant, ms) = profile(id, n);
        let measured = id >= WARM * RATE;
        let window = usize::from(id >= (WARM + 5) * RATE);
        let s = &mut stats[tenant];
        s.offered += usize::from(measured);
        if jobs.len() >= SLOTS + 256 {
            s.job_cap[window] += usize::from(measured);
            continue;
        }
        let deadline = at + LIMIT;
        let client = client.clone();
        let check = verify.clone();
        match pool.try_start_with_wait(tenant, 0, deadline, move |wait| async move {
            let (status, body) = client.get(tenant, id, ms).await?;
            if ms == 0 {
                assert_eq!(status, 503);
                assert!(body.is_empty());
                return Ok((false, wait));
            }
            assert_eq!(status, 200);
            let mut expected = [0; 256];
            expected[..4].copy_from_slice(&(id as u32).to_le_bytes());
            assert_eq!(&body[..], expected);
            check(
                tenant,
                u32::from_le_bytes(body[..4].try_into().unwrap()),
                deadline,
            )
            .await?;
            Ok((true, wait))
        }) {
            Ok(call) => {
                jobs.spawn(async move {
                    let result = call.await;
                    Completed {
                        id,
                        end: start.elapsed(),
                        result,
                    }
                });
            }
            Err(AdmissionError::QueueFull) => s.queue_full[window] += usize::from(measured),
            Err(AdmissionError::Expired) => s.expired += usize::from(measured),
            Err(err) => panic!("admission {err:?}"),
        }
    }
    sleep_until(start + Duration::from_secs((WARM + seconds) as u64)).await;
    sample(&probes, seconds, lag);
    while let Some(done) = jobs.join_next().await {
        record(done.unwrap(), start.elapsed(), &mut stats, bins);
    }
    if tls == Some(true) {
        connections.sample(seconds);
    }
    if let Transport::Isolated(pools) = &client {
        pools.report();
        assert_eq!(connections.denied.load(Relaxed), 0);
    }
    if let super::transport::H2::Delayed { cut } = h2 {
        let later = stats[1].after_cut;
        let closed = connections.closed.load(Relaxed);
        println!("recovery,{cut},{evicted},{closed},{later}");
        if cut {
            assert!(stats[1].failed > 0, "forced disconnect did not surface");
        }
        assert_eq!(connections.cut.load(Relaxed), cut);
        assert!(later > 0);
    }
    server.abort();
    let snapshot = pool.snapshot();
    assert_eq!(snapshot.active, 0);
    assert_eq!(snapshot.queued, vec![0; n]);
    assert_eq!(
        stats.iter().map(|s| s.offered).sum::<usize>(),
        RATE * seconds
    );
    for (i, s) in stats.iter().enumerate() {
        assert_eq!(
            s.offered,
            s.ok + s.rejected() + s.expired + s.unavailable + s.failed
        );
        println!(
            "tenant,{n},{i},{},{},{},{},{},{},{}",
            s.offered,
            s.ok,
            s.rejected(),
            s.expired,
            s.unavailable,
            s.failed,
            s.p99()
        );
        if tls.is_some() {
            println!(
                "denied,{i},{},{},{},{}",
                s.job_cap[0], s.job_cap[1], s.queue_full[0], s.queue_full[1]
            );
        }
    }
    if tls.is_some() {
        let healthy = &stats[0];
        healthy.queued.report("queue");
        healthy.collected.report("collect");
        let early = healthy.job_cap[0] + healthy.queue_full[0];
        println!("rejections,{early},{}", healthy.rejected() - early);
        println!(
            "connections,{after_setup},{},{},{}",
            opened[0],
            opened[1],
            connections.opened.load(Relaxed)
        );
    }
    for (minute, window) in bins.chunks(60).enumerate() {
        println!(
            "bins,{n},{minute},{}",
            window
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join("/")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_peer_sees_all_faults() {
        for n in [2, 4, 8, 16] {
            assert_eq!((0..n).map(|i| capacity(i, n)).sum::<usize>(), SLOTS);
            let mut offers = vec![[0; 4]; n];
            for id in WARM * RATE..(WARM + 1) * RATE {
                let (i, ms) = profile(id, n);
                offers[i][match ms {
                    500 => 0,
                    0 => 1,
                    3000 => 2,
                    1200 => 3,
                    _ => panic!(),
                }] += 1;
            }
            assert_eq!(offers[0], [11000, 0, 0, 0]);
            assert!(offers[1..].iter().all(|a| a[1..].iter().all(|&v| v > 0)));
            assert_eq!(profile((WARM + 10) * RATE + 3, n).1, 200);
        }
    }
    #[test]
    fn completions_and_arrivals_have_distinct_boundaries() {
        let mut stats = [
            Stats {
                histogram: vec![0; 2000],
                ..Default::default()
            },
            Stats::default(),
        ];
        let mut bins = [0; 60];
        for id in [WARM * RATE - 2, (WARM + 60) * RATE - 2] {
            record(
                Completed {
                    id,
                    end: due(id + 2),
                    result: Ok((true, Some(Duration::from_micros(150)))),
                },
                due(id + 2) + Duration::from_millis(3),
                &mut stats,
                &mut bins,
            );
        }
        assert_eq!(bins.iter().sum::<usize>(), 1);
        assert_eq!(stats[0].ok, 1);
        assert_eq!(stats[0].p99(), 1);
        assert_eq!(stats[0].queued.samples, 1);
        assert_eq!(stats[0].queued.percentile(95), 200);
        assert_eq!(stats[0].collected.samples, 1);
        assert_eq!(stats[0].collected.percentile(99), 3000);
    }

    #[test]
    fn delay_ranks_include_zero_and_bound_overflow() {
        let mut delay = Delay::default();
        assert_eq!(delay.percentile(99), 0);
        for i in 0..100 {
            delay.push(Duration::from_micros(i * 100));
        }
        assert_eq!(delay.percentile(50), 4900);
        assert_eq!(delay.percentile(95), 9400);
        assert_eq!(delay.percentile(99), 9800);
        delay.push(Duration::from_secs(10));
        assert_eq!(delay.percentile(100), 2_000_100);
    }
}
