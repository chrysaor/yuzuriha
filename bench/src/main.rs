//! Matched local HTTP admission controls. See bench/README.md.
//! cargo run --release --manifest-path bench/Cargo.toml
use axum::{Router, routing::get};
use reqwest::{Client, Url};
use std::future::pending;
use std::pin::Pin;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};
use tokio::{
    net::TcpListener,
    task::{JoinHandle, JoinSet},
    time::{Duration, Instant, sleep, sleep_until},
};
use tokio::{sync::Semaphore, time::timeout_at};
use tower::{Service, ServiceExt, limit::ConcurrencyLimit, load_shed::LoadShed, service_fn};
use yuzuriha::{AdaptivePool, AdmissionError, Failure, Pool, Rejected, Tenant};

const LIMIT: usize = 1024;
const ROUTES: [usize; 2] = [LIMIT, 64];
const TASK_CAP: usize = 32768;
const BUDGET: Duration = Duration::from_secs(2);
const BODY_LIMIT: usize = 16 * 1024;
const PAYLOAD: &[u8] = &[b'x'; 256];

async fn serve(stall: bool) -> (Url, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let counter = Arc::new(AtomicUsize::new(0));
    let seen = counter.clone();
    let router = Router::new()
        .route(
            "/count",
            get(move || async move { seen.load(Relaxed).to_string() }),
        )
        .route(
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

#[derive(Clone, Copy, Debug)]
enum Mode {
    Bare,
    Tokio,
    Tower,
    Fixed,
    Adaptive,
}
const MODES: [Mode; 5] = [
    Mode::Bare,
    Mode::Tokio,
    Mode::Tower,
    Mode::Fixed,
    Mode::Adaptive,
];

type ResultIo = Result<(), Failure<&'static str>>;
type Job = Pin<Box<dyn Future<Output = ResultIo> + Send>>;

async fn bounded(at: Instant, work: impl Future<Output = Result<(), &'static str>>) -> ResultIo {
    if Instant::now() >= at {
        return Err(Failure::Deadline);
    }
    match timeout_at(at, work).await {
        Ok(result) if Instant::now() < at => result.map_err(Failure::Upstream),
        _ => Err(Failure::Deadline),
    }
}

struct Gates {
    pool: Pool,
    lanes: [yuzuriha::Lane; 2],
    adaptive: AdaptivePool,
    global: Arc<Semaphore>,
    local: [Arc<Semaphore>; 2],
}
impl Gates {
    fn new() -> Self {
        let pool = Pool::new(LIMIT);
        let tenant = Tenant {
            base: LIMIT,
            max: LIMIT,
            weight: 1,
            queue: 0,
            routes: ROUTES.to_vec(),
        };
        Self {
            lanes: ROUTES.map(|n| pool.lane(n)),
            pool,
            adaptive: AdaptivePool::new(LIMIT, ROUTES.to_vec(), vec![tenant]).unwrap(),
            global: Arc::new(Semaphore::new(LIMIT)),
            local: ROUTES.map(|n| Arc::new(Semaphore::new(n))),
        }
    }
    fn drained(&self) {
        assert_eq!(self.pool.available(), LIMIT);
        assert_eq!(self.global.available_permits(), LIMIT);
        assert_eq!(self.adaptive.snapshot().active, 0);
        for (i, cap) in ROUTES.iter().enumerate() {
            assert_eq!(self.lanes[i].available(), *cap);
            assert_eq!(self.local[i].available_permits(), *cap);
        }
    }

    // Every path decides before spawn. Tower calls the inner service only
    // on a grant. Drop the one-use wrapper to return partial reservations.
    async fn admit(
        &self,
        mode: Mode,
        i: usize,
        at: Instant,
        client: Client,
        url: Url,
    ) -> Result<Job, Rejected> {
        if Instant::now() >= at {
            return Err(Rejected::Expired);
        }
        let full = Rejected::LaneFull;
        Ok(match mode {
            Mode::Fixed => Box::pin(self.lanes[i].try_start(at, move || read_body(client, url))?),
            Mode::Adaptive => Box::pin(
                self.adaptive
                    .try_start(0, i, at, move || read_body(client, url))
                    .map_err(|e| match e {
                        AdmissionError::Expired => Rejected::Expired,
                        AdmissionError::QueueFull => full,
                        _ => panic!("bad benchmark configuration: {e}"),
                    })?,
            ),
            Mode::Bare => Box::pin(bounded(at, read_body(client, url))),
            Mode::Tokio => {
                let a = self.local[i]
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| full)?;
                let b = self
                    .global
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| Rejected::PoolFull)?;
                Box::pin(async move {
                    let _lease = (a, b);
                    bounded(at, read_body(client, url)).await
                })
            }
            Mode::Tower => {
                let mut accepted = false;
                let service = service_fn(|(client, url)| {
                    accepted = true;
                    read_body(client, url)
                });
                let global = ConcurrencyLimit::with_semaphore(service, self.global.clone());
                let local = ConcurrencyLimit::with_semaphore(global, self.local[i].clone());
                let mut shed = LoadShed::new(local);
                let result = shed.ready().await.unwrap().call((client, url));
                drop(shed);
                if !accepted {
                    return Err(full);
                }
                Box::pin(bounded(
                    at,
                    async move { result.await.map_err(|_| "transport") },
                ))
            }
        })
    }
}

#[derive(Default, Debug)]
struct Counts {
    offers: usize,
    overflow: usize,
    expired: usize,
    rejected: usize,
    admitted: usize,
    ok: usize,
    timeout: usize,
    error: usize,
    completed_per_second: Vec<usize>,
    delays: Vec<u64>,
    latencies: Vec<u64>,
}
fn p99(v: &mut [u64]) -> Option<u64> {
    v.sort_unstable();
    v.get((v.len() * 99).div_ceil(100).checked_sub(1)?).copied()
}
impl Counts {
    fn check(&self) {
        assert_eq!(
            self.offers,
            self.overflow + self.expired + self.rejected + self.admitted
        );
        assert_eq!(self.admitted, self.ok + self.timeout + self.error);
    }
}
struct Completion {
    lane: usize,
    due: Instant,
    finished: Instant,
    result: ResultIo,
}
struct Sample {
    start: Instant,
    end: Instant,
    lanes: [Counts; 2],
}
impl Sample {
    fn record(&mut self, c: Completion) {
        let s = &mut self.lanes[c.lane];
        if c.finished >= self.start && c.finished < self.end && c.result.is_ok() {
            s.completed_per_second[(c.finished - self.start).as_secs() as usize] += 1;
        }
        if c.due < self.start {
            return;
        }
        match c.result {
            Ok(()) => {
                s.ok += 1;
                s.latencies.push((c.finished - c.due).as_micros() as u64);
            }
            Err(Failure::Deadline) => s.timeout += 1,
            Err(Failure::Upstream(_)) => s.error += 1,
        }
    }
}

#[derive(Clone, Copy)]
struct Schedule {
    rate: usize,
    stall_every: usize,
    warm: usize,
    seconds: usize,
}
impl Schedule {
    fn events(self) -> impl Iterator<Item = (Duration, usize)> {
        (0..self.rate * (self.warm + self.seconds)).map(move |n| {
            let due = Duration::from_nanos(n as u64 * 1_000_000_000 / self.rate as u64);
            (
                due,
                usize::from(self.stall_every != 0 && n % self.stall_every == 0),
            )
        })
    }
}

async fn receives(client: &Client, url: &Url) -> usize {
    client
        .get(url.join("count").unwrap())
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
        .parse()
        .unwrap()
}
async fn run(mode: Mode, urls: &[Url; 2], schedule: Schedule) -> [Counts; 2] {
    let client = Client::builder()
        .no_proxy()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(LIMIT)
        .build()
        .unwrap();
    let before = [
        receives(&client, &urls[0]).await,
        receives(&client, &urls[1]).await,
    ];
    let gates = Gates::new();
    let mut jobs = JoinSet::new();
    let first = Instant::now();
    let start = first + Duration::from_secs(schedule.warm as u64);
    let mut s = Sample {
        start,
        end: start + Duration::from_secs(schedule.seconds as u64),
        lanes: std::array::from_fn(|_| Counts {
            completed_per_second: vec![0; schedule.seconds],
            ..Default::default()
        }),
    };
    for (offset, i) in schedule.events() {
        let due = first + offset;
        if due > Instant::now() {
            sleep_until(due).await;
        }
        while let Some(done) = jobs.try_join_next() {
            s.record(done.unwrap());
        }
        let measured = due >= start;
        let c = &mut s.lanes[i];
        if measured {
            c.offers += 1;
            c.delays
                .push(Instant::now().saturating_duration_since(due).as_micros() as u64);
        }
        if jobs.len() >= TASK_CAP {
            if measured {
                c.overflow += 1;
            }
            continue;
        }
        match gates
            .admit(mode, i, due + BUDGET, client.clone(), urls[i].clone())
            .await
        {
            Ok(job) => {
                if measured {
                    c.admitted += 1;
                }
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
            Err(e) if measured => match e {
                Rejected::Expired => c.expired += 1,
                _ => c.rejected += 1,
            },
            Err(_) => {}
        }
    }
    while let Some(done) = jobs.join_next().await {
        s.record(done.unwrap());
    }
    gates.drained();
    for (i, c) in s.lanes.iter_mut().enumerate() {
        c.check();
        let seen = receives(&client, &urls[i]).await - before[i];
        println!(
            "{mode:?} rate={} lane={i} offers={} overflow={} expired={} rejected={} admitted={} ok={} timeout={} error={} receives_incl_warmup={seen} generator_p99_us={:?} ok_p99_us={:?} completed_per_second={:?}",
            schedule.rate,
            c.offers,
            c.overflow,
            c.expired,
            c.rejected,
            c.admitted,
            c.ok,
            c.timeout,
            c.error,
            p99(&mut c.delays),
            p99(&mut c.latencies),
            c.completed_per_second
        );
    }
    s.lanes
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let mut fixtures = vec![];
    let urls = if let Ok(ports) = std::env::var("FIXTURE_PORTS") {
        let [a, b]: [u16; 2] = ports
            .split(',')
            .map(|p| p.parse().unwrap())
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        [a, b].map(|port| Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap())
    } else {
        let (a, x) = serve(false).await;
        let (b, y) = serve(true).await;
        fixtures.extend([x, y]);
        [a, b]
    };
    if std::env::args().any(|a| a == "--serve") {
        assert!(!fixtures.is_empty());
        println!(
            "FIXTURE_PORTS={},{}",
            urls[0].port_or_known_default().unwrap(),
            urls[1].port_or_known_default().unwrap()
        );
        pending::<()>().await;
    }
    let full = std::env::args().any(|a| a == "--full");
    for mode in MODES {
        for (rate, stall_every) in if full {
            [(10000, 0), (12000, 12)]
        } else {
            [(100, 0), (120, 12)]
        } {
            run(
                mode,
                &urls,
                Schedule {
                    rate,
                    stall_every,
                    warm: if full { 6 } else { 0 },
                    seconds: if full { 15 } else { 1 },
                },
            )
            .await;
        }
    }
    for f in fixtures {
        f.abort();
        let _ = f.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_schedule() {
        let s = Schedule {
            rate: 12000,
            stall_every: 12,
            warm: 0,
            seconds: 1,
        };
        assert!(s.events().eq(s.events()));
        assert_eq!(s.events().filter(|(_, i)| *i == 1).count(), 1000);
        assert!(s.events().all(|(d, _)| d < Duration::from_secs(1)));
    }
    #[tokio::test]
    async fn matched_controls_reject_before_spawn_and_recover() {
        let gates = Gates::new();
        let client = Client::new();
        let url = Url::parse("http://127.0.0.1/").unwrap();
        let at = Instant::now() + BUDGET;
        for mode in &MODES[1..] {
            let mut held = Vec::new();
            for _ in 0..ROUTES[1] {
                held.push(
                    gates
                        .admit(*mode, 1, at, client.clone(), url.clone())
                        .await
                        .unwrap(),
                );
            }
            assert!(matches!(
                gates.admit(*mode, 1, at, client.clone(), url.clone()).await,
                Err(Rejected::LaneFull)
            ));
            let healthy = gates
                .admit(*mode, 0, at, client.clone(), url.clone())
                .await
                .unwrap();
            drop((held, healthy));
            gates.drained();
        }
    }

    #[tokio::test]
    async fn local_accounting() {
        let (a, x) = serve(false).await;
        let (b, y) = serve(true).await;
        let urls = [a, b];
        for mode in MODES {
            let [ok, bad] = run(
                mode,
                &urls,
                Schedule {
                    rate: 2,
                    stall_every: 0,
                    warm: 0,
                    seconds: 1,
                },
            )
            .await;
            assert_eq!((ok.offers, ok.ok, bad.offers), (2, 2, 0));
        }
        x.abort();
        y.abort();
    }
}
