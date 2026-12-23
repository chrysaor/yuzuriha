//! Reviewed HTTP response postprocessing. No external input or tool grants.
#[path = "../../src/bin/queue_http/http.rs"]
mod http;
#[path = "../../../examples/worker_queue/inbox.rs"]
mod inbox;
#[path = "../../src/bin/queue_http/outage.rs"]
mod outage;
use http::{LIMIT, WARM, fixture, p99};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use yuzuriha_engine::{PreparedActor, Trust};

const CAP: usize = 256;
const GATHER: Duration = Duration::from_millis(16);
struct Job {
    tenant: usize,
    value: u32,
    deadline: Instant,
    queued: Instant,
    reply: oneshot::Sender<()>,
}

fn reference(input: u32) -> u32 {
    (0..64).fold(input, |v, i| (v * 31 + i) % 1_000_003)
}

#[derive(Default)]
struct Metrics {
    turns: usize,
    verified: usize,
    peak: usize,
    late: usize,
}

fn execute(actor: &PreparedActor, mut jobs: Vec<Job>, stats: &mut Metrics) {
    jobs.retain(|job| !job.reply.is_closed() && job.deadline > Instant::now());
    if jobs.is_empty() {
        return;
    }
    assert!(jobs.iter().all(|job| job.tenant == jobs[0].tenant));
    let deadline = jobs.iter().map(|j| j.deadline).min().unwrap();
    let input: Vec<_> = jobs.iter().map(|j| j.value).collect();
    let json = serde_json::to_string(&input).unwrap();
    stats.turns += 1;
    stats.peak = stats.peak.max(jobs.len());
    let output = match actor.execute_until(Trust::Reviewed, &json, None, deadline) {
        Ok(value) => value,
        Err(yuzuriha_engine::Error::Deadline) => {
            stats.late += 1;
            return;
        }
        Err(err) => panic!("reviewed computation failed: {err:?}"),
    };
    let values: Vec<u32> = serde_json::from_str(&output).unwrap();
    assert_eq!(values.len(), jobs.len());
    for (job, value) in jobs.iter().zip(values) {
        assert_eq!(value, reference(job.value));
    }
    stats.verified += jobs.len();
    for job in jobs {
        let _ = job.reply.send(());
    }
}

// Only this synchronous owner enters V8. Each turn gets a fresh isolate.
fn serve(actor: PreparedActor, rx: mpsc::Receiver<Job>, limit: usize) -> Metrics {
    let mut stats = Metrics::default();
    while let Ok(first) = rx.recv() {
        let mut groups: [Vec<Job>; 2] = Default::default();
        let until = (first.queued + GATHER).min(first.deadline);
        let priority = first.tenant;
        groups[priority].push(first);
        for _ in 1..limit {
            let remaining = until.saturating_duration_since(Instant::now());
            let job = match rx.try_recv() {
                Ok(job) => job,
                Err(_) if remaining.is_zero() => break,
                Err(_) => {
                    let Ok(job) = rx.recv_timeout(remaining) else {
                        break;
                    };
                    job
                }
            };
            groups[job.tenant].push(job);
        }
        for tenant in [priority, 1 - priority] {
            execute(&actor, std::mem::take(&mut groups[tenant]), &mut stats);
        }
    }
    stats
}

fn main() {
    let mode = std::env::args().nth(1).expect("http, single or batch");
    let limit = match mode.as_str() {
        "http" => 0,
        "single" => 1,
        "batch" => CAP,
        _ => panic!("unknown mode"),
    };
    let actor = PreparedActor::prepare(Trust::Reviewed, include_str!("compute.ts")).unwrap();
    let (tx, rx) = mpsc::sync_channel(CAP);
    let busy = Arc::new(AtomicUsize::new(0));
    let full = busy.clone();
    let http = thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(outage::run("short", move |tenant, value, deadline| {
            let sender = tx.clone();
            let full = full.clone();
            async move {
                if limit == 0 {
                    return Ok(());
                }
                let (reply, result) = oneshot::channel();
                let job = Job {
                    tenant,
                    value,
                    deadline: deadline.into_std(),
                    queued: Instant::now(),
                    reply,
                };
                match sender.try_send(job) {
                    Ok(()) => result.await.map_err(|_| ()),
                    Err(mpsc::TrySendError::Full(_)) => {
                        full.fetch_add(1, Ordering::Relaxed);
                        Err(())
                    }
                    Err(mpsc::TrySendError::Disconnected(_)) => panic!("V8 owner stopped"),
                }
            }
        }));
    });
    let m = serve(actor, rx, limit);
    http.join().unwrap();
    assert_eq!(m.verified > 0, limit > 0);
    eprintln!(
        "compute,{mode},{},{},{},{},{}",
        m.turns,
        m.verified,
        m.peak,
        m.late,
        busy.load(Ordering::Relaxed)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reviewed_turns_separate_tenants_and_skip_stale_work() {
        let actor = PreparedActor::prepare(Trust::Reviewed, include_str!("compute.ts")).unwrap();
        let (tx, rx) = mpsc::sync_channel(CAP);
        let mut receivers = Vec::new();
        let now = Instant::now();
        for (tenant, value, expired) in [
            (0, 1, false),
            (1, 2, false),
            (0, 329999, false),
            (1, 17, true),
        ] {
            let (reply, result) = oneshot::channel();
            tx.try_send(Job {
                tenant,
                value,
                reply,
                queued: now,
                deadline: if expired {
                    now
                } else {
                    now + Duration::from_secs(5)
                },
            })
            .unwrap();
            receivers.push(result);
        }
        drop(tx);
        let m = serve(actor, rx, CAP);
        assert_eq!((m.turns, m.verified, m.peak, m.late), (2, 3, 2, 0));
        assert!(receivers.pop().unwrap().blocking_recv().is_err());
        for result in receivers {
            result.blocking_recv().unwrap();
        }
    }
}
