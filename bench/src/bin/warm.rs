//! Reviewed open-loop fixture. Only the local driver writes to stdin.
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::Semaphore,
    task::JoinSet,
    time::{Duration, Instant, sleep, timeout_at},
};
use yuzuriha::{AdaptivePool, AdmissionError, Failure, Tenant, TenantPolicy};

const CAP: usize = 8;

async fn work(id: usize, tenant: usize, kind: &str) -> Result<usize, ()> {
    // Cancel a stalled lookup or hold the slot through consumer acknowledgement.
    match kind {
        "stall" => return std::future::pending().await,
        "cancel" => {
            let stalled = std::future::pending::<()>();
            tokio::time::timeout(Duration::from_millis(5), stalled)
                .await
                .unwrap_err();
            return Err(());
        }
        "normal" | "slow" => sleep(Duration::from_millis(10)).await,
        _ => panic!("unknown scenario"),
    }
    let result = tenant * 1_000_000 + id + 1;
    if kind == "slow" {
        sleep(Duration::from_millis(30)).await;
    }
    Ok(result)
}

fn report(id: usize, result: Result<usize, Failure<()>>) {
    match result {
        Ok(value) => println!("{id} {value}"),
        Err(Failure::Deadline) => println!("{id} deadline"),
        Err(Failure::Upstream(())) => println!("{id} cancelled"),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mode = std::env::args().nth(1).unwrap();
    assert!(matches!(mode.as_str(), "adaptive" | "tokio"));
    let flag = std::env::args().nth(2);
    let policy = match flag.as_deref() {
        None | Some("--guard" | "--fixed") => TenantPolicy::Fixed,
        Some("--dynamic") if mode == "adaptive" => TenantPolicy::Dynamic {
            slow_after: Duration::from_millis(20),
        },
        _ => panic!("unsupported policy"),
    };
    let guard = flag.is_some() && policy == TenantPolicy::Fixed;
    let cfg = Tenant {
        base: CAP / 2,
        max: CAP,
        weight: 1,
        queue: 0,
        routes: vec![CAP],
    };
    let mut first = cfg.clone();
    if guard {
        first.max = CAP / 2;
    }
    let pool = AdaptivePool::with_policies(
        CAP,
        vec![CAP],
        vec![(first, policy), (cfg, TenantPolicy::Fixed)],
    )
    .unwrap();
    let first_slots = Arc::new(Semaphore::new(CAP / 2));
    let slots = Arc::new(Semaphore::new(CAP));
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
        if line == "policy" && mode == "adaptive" {
            let active = match policy {
                TenantPolicy::Dynamic { .. } => "dynamic",
                TenantPolicy::Fixed if guard => "fixed",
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
        if now >= due {
            println!("{id} deadline");
            continue;
        }
        let at = Instant::now() + Duration::from_millis((due - now).min(100));
        let op = move || async move { work(id, tenant, &kind).await };
        if mode == "adaptive" {
            match pool.try_start(tenant, 0, at, op) {
                Ok(job) => {
                    jobs.spawn(async move { report(id, job.await) });
                }
                Err(AdmissionError::QueueFull) => println!("{id} rejected"),
                Err(AdmissionError::Expired) => println!("{id} deadline"),
                Err(error) => panic!("{error}"),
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
                report(id, result);
            });
        } else {
            println!("{id} rejected");
        }
    }
    while let Some(result) = jobs.join_next().await {
        result.unwrap();
    }
    assert_eq!(pool.snapshot().active, 0);
    assert_eq!(slots.available_permits(), CAP);
    assert_eq!(first_slots.available_permits(), CAP / 2);
}
