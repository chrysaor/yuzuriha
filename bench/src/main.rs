//! Fixed loopback-only Rust baseline, including the mock on the same runtime.
//! cargo run --release --manifest-path bench/Cargo.toml
use axum::{Router, routing::get};
use reqwest::{Client, Url};
use std::future::pending;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};
use tokio::{
    net::TcpListener,
    task::{JoinHandle, JoinSet},
    time::{Duration, Instant, sleep, sleep_until},
};
use yuzuriha::{Failure, Pool, Rejected};

const WARM: usize = 6;
const SECS: usize = 15;
const BUDGET: Duration = Duration::from_secs(2);
const BODY_LIMIT: usize = 16 * 1024;
const PAYLOAD: &[u8] = &[b'x'; 256];

async fn serve(stall: bool, counter: Arc<AtomicUsize>) -> (Url, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let router = Router::new().route(
        "/",
        get(move || {
            let counter = counter.clone();
            async move {
                counter.fetch_add(1, Relaxed);
                if stall {
                    pending::<()>().await;
                }
                sleep(Duration::from_millis(50)).await;
                PAYLOAD
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (url, server)
}

// Hold the gate until the body has been consumed. Cap actual bytes even when
// Content-Length is missing. Plain loopback HTTP only in this example.
async fn read_body(client: Client, url: Url) -> Result<(), &'static str> {
    let mut res = client.get(url).send().await.map_err(|_| "send")?;
    if !res.status().is_success() {
        return Err("status");
    }
    let mut total = 0;
    while let Some(bytes) = res.chunk().await.map_err(|_| "body")? {
        if bytes.len() > BODY_LIMIT - total {
            return Err("oversize");
        }
        total += bytes.len();
    }
    if total != PAYLOAD.len() {
        return Err("bad fixture");
    }
    Ok(())
}

#[derive(Default, Debug)]
struct Counts {
    offered: usize,
    at_limit: usize,
    expired: usize,
    ok: usize,
    timeout: usize,
    error: usize,
    window_ok: usize,
}

struct Completion {
    lane: usize,
    due: Instant,
    finished: Instant,
    result: Result<(), Failure<&'static str>>,
}

struct Sample {
    start: Instant,
    end: Instant,
    lanes: [Counts; 2],
    latencies: Vec<u64>,
}

impl Sample {
    fn record(&mut self, c: Completion) {
        let counters = &mut self.lanes[c.lane];
        if c.finished >= self.start && c.finished < self.end && c.result.is_ok() {
            counters.window_ok += 1;
        }
        if c.due < self.start {
            return;
        }
        match c.result {
            Ok(()) => {
                counters.ok += 1;
                if c.lane == 0 {
                    self.latencies.push((c.finished - c.due).as_micros() as u64);
                }
            }
            Err(Failure::Deadline) => counters.timeout += 1,
            Err(Failure::Upstream(_)) => counters.error += 1,
        }
    }
}

async fn run(label: &str, rate: usize, mixed: bool, bad_limit: usize) {
    let seen = [Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))];
    let (normal, a) = serve(false, seen[0].clone()).await;
    let (stalled, b) = serve(true, seen[1].clone()).await;
    let urls = [normal, stalled];
    let client = Client::builder()
        .no_proxy()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(1024)
        .build()
        .unwrap();
    let pool = Pool::new(1024);
    let lanes = [pool.lane(1024), pool.lane(bad_limit)];
    let mut jobs = JoinSet::new();
    let first = Instant::now();
    let start = first + Duration::from_secs(WARM as u64);
    let end = start + Duration::from_secs(SECS as u64);
    let mut sample = Sample {
        start,
        end,
        lanes: Default::default(),
        latencies: Vec::new(),
    };
    for n in 0..rate * (WARM + SECS) {
        let due = first + Duration::from_nanos(n as u64 * 1_000_000_000 / rate as u64);
        if due > Instant::now() {
            sleep_until(due).await;
        }
        while let Some(done) = jobs.try_join_next() {
            sample.record(done.unwrap());
        }
        let i = if mixed && n % 10 == 0 { 1 } else { 0 };
        let counter = &mut sample.lanes[i];
        if due >= start {
            counter.offered += 1;
        }
        let transport = client.clone();
        let target = urls[i].clone();
        match lanes[i].try_start(due + BUDGET, move || read_body(transport, target)) {
            Ok(job) => {
                jobs.spawn(async move {
                    let result = job.await;
                    Completion {
                        lane: i,
                        due,
                        finished: Instant::now(),
                        result,
                    }
                });
            }
            Err(e) if due >= start => match e {
                Rejected::Expired => counter.expired += 1,
                Rejected::LaneFull | Rejected::PoolFull => counter.at_limit += 1,
            },
            Err(_) => {}
        }
    }
    while let Some(done) = jobs.join_next().await {
        sample.record(done.unwrap());
    }
    assert_eq!(pool.available(), 1024);
    for c in &sample.lanes {
        assert_eq!(
            c.offered,
            c.at_limit + c.expired + c.ok + c.error + c.timeout
        );
    }
    sample.latencies.sort_unstable();
    let p99 = if sample.latencies.is_empty() {
        None
    } else {
        Some(sample.latencies[(sample.latencies.len() * 99).div_ceil(100) - 1])
    };
    println!(
        "{label}: offer/s={rate} healthy_window_ok/s={:.1} healthy_p99_us={p99:?}",
        sample.lanes[0].window_ok as f64 / SECS as f64
    );
    println!(
        "healthy={:?} stalled={:?}",
        sample.lanes[0], sample.lanes[1]
    );
    println!(
        "requests seen incl warmup: [{}, {}]",
        seen[0].load(Relaxed),
        seen[1].load(Relaxed)
    );
    a.abort();
    b.abort();
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    run("healthy", 10_000, false, 1024).await;
    run("shared", 10_000, true, 1024).await;
    run("isolated", 10_000, true, 64).await;
    run("headroom", 11_000, false, 1024).await;
}
