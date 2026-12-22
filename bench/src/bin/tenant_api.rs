//! Loopback only. Run with make tenant-api. See bench/README.md.
use axum::{Router, extract::Path, routing::get};
use reqwest::Client;
use std::{env, hint::black_box, time::Duration};
use tokio::{
    net::TcpListener,
    task::JoinSet,
    time::{Instant, sleep, sleep_until},
};
use yuzuriha::{AdaptivePool, AdmissionError, Failure, Tenant, TenantPolicy};

const DELAY_MS: [u64; 3] = [10, 50, 200];
const DEADLINE: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug)]
enum Mode {
    Shared,
    Dynamic,
    Isolated,
}
const MODES: [Mode; 3] = [Mode::Shared, Mode::Dynamic, Mode::Isolated];

#[derive(Clone, Copy)]
struct Profile {
    slots: usize,
    a_slots: usize,
    rate: usize,
    seconds: usize,
    cpu_us: u64,
    share: usize,
    mix: [[usize; 3]; 2],
}

fn number(key: &str, default: usize, max: usize) -> usize {
    let value = env::var(key).map_or(default, |s| s.parse().expect("expected unsigned integer"));
    assert!(value <= max, "{key} exceeds {max}");
    value
}

fn percentages(mix: &str) -> [usize; 3] {
    let mix: [usize; 3] = mix
        .split(',')
        .map(|s| s.parse::<usize>().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .expect("three percentages");
    assert!(mix.iter().all(|&n| n <= 100) && mix.iter().sum::<usize>() == 100);
    mix
}

impl Profile {
    fn read() -> Self {
        let a = env::var("API_MIX").unwrap_or_else(|_| "70,20,10".into());
        let b = env::var("API_B_MIX").unwrap_or_else(|_| a.clone());
        let slots = number("API_SLOTS", 128, 1024);
        let p = Self {
            slots,
            a_slots: number("API_A_SLOTS", slots / 2, slots),
            rate: number("API_RATE", 3000, 20000),
            seconds: number("API_SECONDS", 5, 60),
            cpu_us: number("API_CPU_US", 250, 5000) as u64,
            share: number("API_A_PERCENT", 80, 99),
            mix: [percentages(&a), percentages(&b)],
        };
        assert!(p.a_slots > 0 && p.a_slots < p.slots && p.seconds > 0 && p.rate > 0 && p.share > 0);
        p
    }

    fn pools(self, mode: Mode) -> [(AdaptivePool, usize); 2] {
        let shares = [self.a_slots, self.slots - self.a_slots];
        let tenant = |base, max| Tenant {
            base,
            max,
            weight: 1,
            queue: 0,
            routes: vec![max],
        };
        if matches!(mode, Mode::Isolated) {
            return shares.map(|cap| {
                (
                    AdaptivePool::new(cap, vec![cap], vec![tenant(cap, cap)]).unwrap(),
                    0,
                )
            });
        }
        let policy = if matches!(mode, Mode::Dynamic) {
            TenantPolicy::Dynamic {
                slow_after: Duration::from_millis(100),
            }
        } else {
            TenantPolicy::Fixed
        };
        let pool = AdaptivePool::with_policies(
            self.slots,
            vec![self.slots],
            shares.map(|base| (tenant(base, self.slots), policy)).into(),
        )
        .unwrap();
        [(pool.clone(), 0), (pool, 1)]
    }

    // One deterministic permutation per 100 calls of each tenant. Use a
    // separate counter per tenant to avoid correlating slow calls with IDs.
    fn trace(self, count: usize) -> Vec<(usize, usize)> {
        let mut seen = [0usize; 2];
        (0..count)
            .map(|id| {
                let tenant = usize::from((id + 1) * self.share / 100 == id * self.share / 100);
                let n = seen[tenant];
                seen[tenant] += 1;
                let rank = (n * 37 + n / 100 * 17 + tenant * 23) % 100;
                let [normal, slow, _] = self.mix[tenant];
                let class = usize::from(rank >= normal) + usize::from(rank >= normal + slow);
                (tenant, class)
            })
            .collect()
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn cpu_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the output is a valid writable timespec. No await in a slice.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) },
        0
    );
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn cpu_ns() -> u64 {
    panic!("thread CPU measurement requires Linux or macOS")
}

fn burn(us: u64) {
    if us == 0 {
        return;
    }
    let end = cpu_ns() + us * 1000;
    let mut x = 1u64;
    while cpu_ns() < end {
        for _ in 0..128 {
            x = black_box(x.wrapping_mul(31).wrapping_add(1));
        }
    }
    black_box(x);
}

async fn fixture(Path((tenant, id, class)): Path<(usize, usize, usize)>) -> Vec<u8> {
    if tenant > 1 || class >= DELAY_MS.len() {
        return Vec::new();
    }
    sleep(Duration::from_millis(DELAY_MS[class])).await;
    let mut body = vec![tenant as u8; 256];
    body[..8].copy_from_slice(&(id as u64).to_le_bytes());
    body
}

fn local_client(slots: usize) -> Client {
    Client::builder()
        .http1_only()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(slots)
        .build()
        .unwrap()
}

async fn local_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/{tenant}/{id}/{class}", get(fixture)),
        )
        .await
        .unwrap();
    });
    (base, server)
}

async fn call(client: Client, url: String, cpu: u64, tenant: usize, id: usize) -> Result<(), ()> {
    burn(cpu / 2);
    let response = client.get(url).send().await.map_err(|_| ())?;
    if !response.status().is_success() || response.content_length() != Some(256) {
        return Err(());
    }
    let bytes = response.bytes().await.map_err(|_| ())?;
    assert_eq!(bytes.len(), 256);
    assert_eq!(bytes[..8], (id as u64).to_le_bytes());
    assert!(bytes[8..].iter().all(|&byte| byte == tenant as u8));
    burn(cpu - cpu / 2);
    Ok(())
}

#[derive(Default)]
struct Stats {
    offered: [usize; 3],
    admitted: usize,
    rejected: usize,
    expired: usize,
    timeout: usize,
    errors: usize,
    completed: usize,
    latency: Vec<u128>,
    lag: Vec<u128>,
}

fn p99(values: &mut [u128]) -> String {
    if values.is_empty() {
        return "NA".into();
    }
    values.sort_unstable();
    values[(values.len() * 99).div_ceil(100) - 1].to_string()
}

struct Sample {
    tenant: usize,
    due: Instant,
    end: Instant,
    result: Result<(), Failure<()>>,
}

fn record(stats: &mut [Stats; 2], sample: Sample, start: Instant, stop: Instant) {
    let s = &mut stats[sample.tenant];
    if sample.result.is_ok() && (start..stop).contains(&sample.end) {
        s.completed += 1;
    }
    if sample.due < start {
        return;
    }
    match sample.result {
        Ok(()) => s.latency.push((sample.end - sample.due).as_micros()),
        Err(Failure::Deadline) => s.timeout += 1,
        Err(Failure::Upstream(())) => s.errors += 1,
    }
}

async fn trial(p: Profile, mode: Mode, base: &str, round: usize) {
    let client = local_client(p.slots);
    let pools = p.pools(mode);
    let empty = pools.each_ref().map(|(pool, _)| pool.snapshot());
    let mut stats = [Stats::default(), Stats::default()];
    let mut jobs = JoinSet::new();
    let trace = p.trace((p.seconds + 1) * p.rate);
    let first = Instant::now();
    let start = first + Duration::from_secs(1);
    let stop = start + Duration::from_secs(p.seconds as u64);
    for (id, (tenant, class)) in trace.into_iter().enumerate() {
        let due = first + Duration::from_nanos(id as u64 * 1_000_000_000 / p.rate as u64);
        if Instant::now() < due {
            sleep_until(due).await;
        }
        while let Some(sample) = jobs.try_join_next() {
            record(&mut stats, sample.unwrap(), start, stop);
        }
        let measured = due >= start;
        let s = &mut stats[tenant];
        if measured {
            s.offered[class] += 1;
            s.lag.push(due.elapsed().as_micros());
        }
        let (pool, index) = &pools[tenant];
        let client = client.clone();
        let url = format!("{base}/{tenant}/{id}/{class}");
        match pool.try_start(*index, 0, due + DEADLINE, move || {
            call(client, url, p.cpu_us, tenant, id)
        }) {
            Ok(job) => {
                if measured {
                    s.admitted += 1;
                }
                jobs.spawn(async move {
                    let result = job.await;
                    Sample {
                        tenant,
                        due,
                        end: Instant::now(),
                        result,
                    }
                });
            }
            Err(AdmissionError::QueueFull) => s.rejected += usize::from(measured),
            Err(AdmissionError::Expired) => s.expired += usize::from(measured),
            Err(e) => panic!("{e:?}"),
        }
    }
    sleep_until(stop).await;
    while let Some(sample) = jobs.join_next().await {
        record(&mut stats, sample.unwrap(), start, stop);
    }
    assert_eq!(pools.each_ref().map(|(pool, _)| pool.snapshot()), empty);
    assert_eq!(
        stats
            .iter()
            .map(|s| s.offered.iter().sum::<usize>())
            .sum::<usize>(),
        p.rate * p.seconds
    );
    for (tenant, mut s) in stats.into_iter().enumerate() {
        let [normal, slow, very] = s.offered;
        assert_eq!(normal + slow + very, s.admitted + s.rejected + s.expired);
        assert_eq!(s.admitted, s.latency.len() + s.timeout + s.errors);
        let [a, b, c] = p.mix[tenant];
        println!(
            "{round},{mode:?},{},{},{},{},{},{},{a}-{b}-{c},{tenant},{normal},{slow},{very},{},{},{},{},{},{},{},{:.2},{},{}",
            p.slots,
            p.a_slots,
            p.rate,
            p.seconds,
            p.cpu_us,
            p.share,
            s.admitted,
            s.rejected,
            s.expired,
            s.timeout,
            s.errors,
            s.latency.len(),
            s.completed,
            s.completed as f64 / p.seconds as f64,
            p99(&mut s.latency),
            p99(&mut s.lag)
        );
    }
}

#[tokio::main(worker_threads = 4)]
async fn main() {
    let p = Profile::read();
    let rounds = number("API_ROUNDS", 1, 20);
    assert!(rounds > 0);
    let (base, server) = local_server().await;
    println!(
        "round,mode,slots,a_slots,rate,seconds,cpu_us,a_pct,mix,tenant,normal,slow,very_slow,admitted,rejected,expired,timeout,errors,success,completed,success_rps,p99_us,lag_p99_us"
    );
    for round in 0..rounds {
        for i in 0..3 {
            trial(p, MODES[(i + round) % 3], &base, round + 1).await;
        }
    }
    server.abort();
    let _ = server.await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> Profile {
        Profile {
            slots: 4,
            a_slots: 2,
            rate: 1000,
            seconds: 1,
            cpu_us: 0,
            share: 80,
            mix: [percentages("70,20,10"), percentages("80,10,10")],
        }
    }

    #[test]
    fn latency_mix_is_independent_of_tenant_skew() {
        let mut classes = [[0; 3]; 2];
        for (tenant, class) in profile().trace(1000) {
            classes[tenant][class] += 1;
        }
        assert_eq!(classes, [[560, 160, 80], [160, 20, 20]]);
    }

    #[test]
    #[should_panic]
    fn disallow_overlapping_percentages() {
        percentages("80,20,10");
    }

    #[test]
    fn isolation_reserves_slots_for_a_returning_peer() {
        for mode in MODES {
            let [(a, ai), (b, bi)] = profile().pools(mode);
            let deadline = Instant::now() + Duration::from_secs(30);
            let work = || async { Ok::<_, ()>(()) };
            let held: Vec<_> = (0..4)
                .filter_map(|_| a.try_start(ai, 0, deadline, work).ok())
                .collect();
            let isolated = matches!(mode, Mode::Isolated);
            assert_eq!(held.len(), if isolated { 2 } else { 4 });
            assert_eq!(b.try_start(bi, 0, deadline, work).is_ok(), isolated);
            drop(held);
            assert_eq!(a.snapshot().active + b.snapshot().active, 0);
        }
    }

    #[test]
    fn asymmetric_isolation_never_borrows_idle_slots() {
        let mut p = profile();
        p.a_slots = 3;
        for ((pool, tenant), expected) in p.pools(Mode::Isolated).into_iter().zip([3, 1]) {
            let deadline = Instant::now() + Duration::from_secs(30);
            let jobs: Vec<_> = (0..4)
                .filter_map(|_| {
                    pool.try_start(tenant, 0, deadline, || async { Ok::<_, ()>(()) })
                        .ok()
                })
                .collect();
            assert_eq!(jobs.len(), expected);
            drop(jobs);
            assert_eq!(pool.snapshot().active, 0);
        }
    }

    #[test]
    fn drain_and_warmup_use_different_windows() {
        let mut stats = [Stats::default(), Stats::default()];
        let start = Instant::now();
        let stop = start + Duration::from_secs(1);
        for (due, end) in [(start - DEADLINE, start), (start, stop), (start, start)] {
            record(
                &mut stats,
                Sample {
                    tenant: 0,
                    due,
                    end,
                    result: Ok(()),
                },
                start,
                stop,
            );
        }
        assert_eq!(stats[0].completed, 2);
        assert_eq!(stats[0].latency, [1_000_000, 0]);
    }
}

#[cfg(test)]
mod local {
    use super::*;

    #[tokio::test]
    #[ignore = "requires a loopback socket"]
    async fn local_api_round_trip() {
        let (base, server) = local_server().await;
        let client = local_client(2);
        for tenant in 0..2 {
            for class in 0..3 {
                let url = format!("{base}/{tenant}/123/{class}");
                call(client.clone(), url, 250, tenant, 123).await.unwrap();
            }
        }
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
    }
}
