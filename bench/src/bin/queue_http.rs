//! Open-loop load against the Wait example. Loopback only.
#[path = "../../../examples/worker_queue/inbox.rs"]
mod inbox;
#[path = "queue_http/outage.rs"]
mod outage;

use axum::{Router, extract::Path, routing::get};
use std::{
    env,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::{
    net::TcpListener,
    task::JoinSet,
    time::{Duration, Instant, sleep, sleep_until},
};

const RATE: usize = 11_000;
const WARM: usize = 4;
const SECONDS: usize = 10;
const LIMIT: Duration = Duration::from_secs(2);

fn delay(profile: &str, id: u32) -> u64 {
    match profile {
        "50" => 50,
        "200" => 200,
        "500" => 500,
        "mixed" => match id % 10 {
            0 => 1000,
            1..=4 => 400,
            _ => 200,
        },
        _ => panic!("unknown delay profile"),
    }
}

async fn reply(Path((id, ms)): Path<(u32, u64)>) -> (axum::http::StatusCode, Vec<u8>) {
    if ms == 0 {
        return (axum::http::StatusCode::SERVICE_UNAVAILABLE, Vec::new());
    }
    sleep(Duration::from_millis(ms.min(3000))).await;
    let mut body = vec![0; 256];
    body[..4].copy_from_slice(&id.to_le_bytes());
    (axum::http::StatusCode::OK, body)
}

fn scheduled(id: usize) -> Duration {
    Duration::from_nanos(id as u64 * 1_000_000_000 / RATE as u64)
}

struct Outcome {
    id: usize,
    end: Duration,
    result: Result<u32, inbox::Error>,
}

#[derive(Default)]
struct Stats {
    rejected: usize,
    expired: usize,
    failed: usize,
    latencies: Vec<u64>,
    completions: [usize; SECONDS],
}

impl Stats {
    fn record(&mut self, sample: Outcome) {
        let elapsed = sample.end - scheduled(sample.id);
        let success = match sample.result {
            Ok(value) => {
                assert_eq!(value as usize, sample.id);
                elapsed < LIMIT
            }
            Err(_) => false,
        };
        if success && (WARM..WARM + SECONDS).contains(&(sample.end.as_secs() as usize)) {
            self.completions[sample.end.as_secs() as usize - WARM] += 1;
        }
        if sample.id < WARM * RATE {
            return;
        }
        if success {
            self.latencies.push(elapsed.as_micros() as u64);
        } else if elapsed >= LIMIT || matches!(sample.result, Err(inbox::Error::Deadline)) {
            self.expired += 1;
        } else {
            self.failed += 1;
        }
    }
}

fn p99(values: &mut [u64]) -> u64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    values[(values.len() * 99).div_ceil(100) - 1]
}

async fn fixture(
    slots: usize,
) -> (
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
    reqwest::Client,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/{id}/{ms}", get(reply)))
            .await
            .unwrap();
    });
    let client = reqwest::Client::builder()
        .http1_only()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(slots)
        .build()
        .unwrap();
    (addr, server, client)
}

#[tokio::main(worker_threads = 4)]
async fn main() {
    if env::args().nth(1).as_deref() == Some("outage") {
        return outage::run(&env::args().nth(2).unwrap()).await;
    }
    let slots: usize = env::args().nth(1).unwrap().parse().unwrap();
    assert!(matches!(slots, 64 | 256 | 1024 | 4096 | 6144));
    let profile = env::args().nth(2).unwrap();
    delay(&profile, 0);
    let (addr, server, client) = fixture(slots).await;
    let count = (WARM + SECONDS) * RATE;
    let waits: Arc<[AtomicU64]> = (0..count).map(|_| AtomicU64::new(u64::MAX)).collect();
    let measurements = waits.clone();
    let mode = profile.clone();
    let start = Instant::now() + Duration::from_millis(100);
    let (tx, mut workers) = inbox::start(slots, slots, move |id| {
        let wait = Instant::now() - (start + scheduled(id as usize));
        measurements[id as usize].store(wait.as_micros() as u64, Ordering::Relaxed);
        let ms = delay(&mode, id);
        let client = client.clone();
        async move {
            let response = client
                .get(format!("http://{addr}/{id}/{ms}"))
                .send()
                .await
                .map_err(|_| ())?;
            if !response.status().is_success() {
                return Err(());
            }
            let body = response.bytes().await.map_err(|_| ())?;
            let mut expected = [0u8; 256];
            expected[..4].copy_from_slice(&id.to_le_bytes());
            assert_eq!(&body[..], expected);
            Ok(id)
        }
    });
    let mut active = JoinSet::new();
    let mut stats = Stats::default();
    let mut lag = Vec::new();
    for id in 0..count {
        let at = start + scheduled(id);
        if Instant::now() < at {
            sleep_until(at).await;
        }
        while let Some(done) = active.try_join_next() {
            stats.record(done.unwrap());
        }
        if id >= WARM * RATE {
            lag.push(at.elapsed().as_micros() as u64);
        }
        if active.len() >= 2 * slots {
            if id >= WARM * RATE {
                stats.rejected += 1;
            }
            continue;
        }
        let sender = tx.clone();
        active.spawn(async move {
            let result = inbox::request(&sender, id as u32, at + LIMIT).await;
            Outcome {
                id,
                end: start.elapsed(),
                result,
            }
        });
    }
    drop(tx);
    while let Some(done) = active.join_next().await {
        stats.record(done.unwrap());
    }
    while let Some(done) = workers.join_next().await {
        done.unwrap();
    }
    server.abort();
    let mut dispatch: Vec<_> = waits[WARM * RATE..]
        .iter()
        .map(|v| v.load(Ordering::Relaxed))
        .filter(|&v| v != u64::MAX)
        .collect();
    assert_eq!(
        stats.latencies.len() + stats.expired + stats.failed + stats.rejected,
        SECONDS * RATE
    );
    println!(
        "{slots},{profile},{:.1},{},{},{},{},{},{},{},{},{}",
        stats.completions.iter().sum::<usize>() as f64 / SECONDS as f64,
        stats.completions.iter().min().unwrap(),
        stats.latencies.len(),
        stats.rejected,
        stats.expired,
        stats.failed,
        dispatch.len(),
        p99(&mut lag),
        p99(&mut dispatch),
        p99(&mut stats.latencies)
    );
}

#[cfg(test)]
mod checks {
    use super::*;
    #[test]
    fn distinguish_completion_window_from_arrival_cohort() {
        let mut stats = Stats::default();
        for (id, end) in [
            (WARM * RATE - 1, WARM),
            ((WARM + SECONDS) * RATE - 1, WARM + SECONDS),
        ] {
            stats.record(Outcome {
                id,
                end: Duration::from_secs(end as u64),
                result: Ok(id as u32),
            });
        }
        stats.record(Outcome {
            id: WARM * RATE,
            end: scheduled(WARM * RATE) + LIMIT,
            result: Ok((WARM * RATE) as u32),
        });
        assert_eq!(stats.completions.iter().sum::<usize>(), 1);
        assert_eq!(stats.latencies.len(), 1);
        assert_eq!(stats.expired, 1);
        assert_eq!((0..10).map(|id| delay("mixed", id)).sum::<u64>(), 3600);
    }
}
