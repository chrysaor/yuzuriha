//! Reviewed, single-item TypeScript only. One serial V8 owner per tenant.
#[path = "warm/check.rs"]
mod check;
#[path = "../../src/bin/queue_http/http.rs"]
mod http;
#[path = "../../../examples/worker_queue/inbox.rs"]
mod inbox;
#[path = "warm/isolate.rs"]
mod isolate;
#[path = "../../src/bin/queue_http/outage.rs"]
mod outage;
#[path = "warm/pools.rs"]
mod pools;
#[path = "warm/soak.rs"]
mod soak;
#[path = "warm/transport.rs"]
mod transport;
use check::Check;
use http::{LIMIT, WARM, fixture, p99};
use isolate::{Instance, Watch};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};
use std::{thread, time::Instant};
use tokio::sync::{mpsc, oneshot};

const TURNS: usize = 8192;
const HEAP: usize = 16 * 1024 * 1024;
const CAP: usize = 128;
struct Job {
    tenant: usize,
    value: u32,
    deadline: Instant,
    result: oneshot::Sender<()>,
}

#[derive(Default)]
struct Counts {
    generations: usize,
    verified: usize,
    retired: usize,
    skipped: usize,
    heap: usize,
    high: usize,
    checked: usize,
    turn_ns: u128,
    check_ns: u128,
}

async fn worker(
    tenant: usize,
    source: &str,
    limit: usize,
    heap_limit: usize,
    check: Check,
    mut rx: mpsc::Receiver<Job>,
    ready: oneshot::Sender<Arc<soak::Probe>>,
) -> Counts {
    let mut counts = Counts::default();
    let timer = Watch::new();
    let mut instance = Some(Instance::new(source).await);
    counts.generations += 1;
    let probe = Arc::new(soak::Probe::default());
    probe
        .initial
        .store(instance.as_mut().unwrap().heap(), Relaxed);
    probe.generation.store(1, Relaxed);
    ready.send(probe.clone()).unwrap();
    while let Some(job) = rx.recv().await {
        assert_eq!(job.tenant, tenant);
        if job.result.is_closed() || Instant::now() >= job.deadline {
            counts.skipped += 1;
            continue;
        }
        if instance.is_none() {
            instance = Some(Instance::new(source).await);
            counts.generations += 1;
            probe
                .initial
                .store(instance.as_mut().unwrap().heap(), Relaxed);
            probe.generation.store(counts.generations, Relaxed);
        }
        let js = instance.as_mut().unwrap();
        let started = check.timed().then(Instant::now);
        let value = js.turn(&timer, job.value, job.deadline).await;
        if let Some(actual) = value {
            let returned = started.map(|_| Instant::now());
            assert_eq!(actual, check.expected(job.value));
            if let (Some(start), Some(end)) = (started, returned) {
                let elapsed = end.elapsed();
                counts.checked += 1;
                counts.turn_ns += (end - start).as_nanos();
                counts.check_ns += elapsed.as_nanos();
            }
            let heap = js.heap();
            probe.heap.store(heap, Relaxed);
            counts.heap = counts.heap.max(heap);
            let high = heap >= heap_limit;
            counts.high += usize::from(high);
            if Instant::now() >= job.deadline || job.result.send(()).is_err() {
                counts.retired += 1;
                instance = None;
            } else {
                counts.verified += 1;
                if high || js.turns >= limit {
                    instance = None;
                }
            }
        } else {
            counts.retired += 1;
            instance = None;
        }
    }
    counts
}

// The HTTP pool slot bounds this wait. No detached sender or retry.
async fn handoff(
    sender: &mpsc::Sender<Job>,
    tenant: usize,
    value: u32,
    deadline: tokio::time::Instant,
    full: &AtomicUsize,
    wait: bool,
) -> Result<(), ()> {
    use tokio::time::{Instant as Clock, timeout_at};
    let permit = match sender.try_reserve() {
        Ok(permit) => permit,
        Err(mpsc::error::TrySendError::Full(_)) => {
            full.fetch_add(1, Relaxed);
            if !wait {
                return Err(());
            }
            timeout_at(deadline, sender.reserve())
                .await
                .map_err(|_| ())?
                .expect("V8 owner stopped")
        }
        Err(mpsc::error::TrySendError::Closed(_)) => panic!("V8 owner stopped"),
    };
    // A ready permit or reply can win a race with the deadline.
    if Clock::now() >= deadline {
        return Err(());
    }
    let (result, done) = oneshot::channel();
    permit.send(Job {
        tenant,
        value,
        deadline: deadline.into_std(),
        result,
    });
    timeout_at(deadline, done)
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
    if Clock::now() >= deadline {
        return Err(());
    }
    Ok(())
}

fn main() {
    let mode = std::env::args().nth(1).unwrap();
    let h2 = match mode.as_str() {
        "https-h2" => transport::H2::Shared,
        "h2-delay" => transport::H2::Delayed { cut: false },
        "h2-cut" => transport::H2::Delayed { cut: true },
        "h2-100" => transport::H2::Isolated(100),
        "h2-250" => transport::H2::Isolated(250),
        "h2-500" => transport::H2::Isolated(500),
        _ => transport::H2::Off,
    };
    let limit = match mode.as_str() {
        _ if h2.enabled() => TURNS,
        "cold" => 1,
        "warm" | "soak" | "soak-wait" | "http" | "https" | "https-prime" | "https-drain"
        | "https-timed" | "https-affine" => TURNS,
        _ => {
            panic!(
                "expected cold, warm, soak, soak-wait, http, https, https-prime, https-drain, https-timed, https-affine, https-h2, h2-100, h2-250, h2-500, h2-delay or h2-cut"
            )
        }
    };
    let tls = match mode.as_str() {
        _ if h2.enabled() => Some(true),
        "http" => Some(false),
        "https" | "https-prime" | "https-drain" | "https-timed" | "https-affine" => Some(true),
        _ => None,
    };
    let rounds = if tls.is_some() {
        std::env::args().nth(4).unwrap().parse::<u32>().unwrap()
    } else {
        64
    };
    assert!(matches!(rounds, 64 | 2048 | 8192));
    let memory = tls.map(|_| std::env::args().nth(5).unwrap().parse::<u64>().unwrap());
    if let Some(mb) = memory {
        transport::counters("start", mb);
    }
    let wait = mode == "soak-wait" || tls.is_some();
    let long = wait || mode == "soak";
    let n = if long {
        std::env::args().nth(2).unwrap().parse::<usize>().unwrap()
    } else {
        2
    };
    assert!(matches!(n, 2 | 4 | 8 | 16));
    let mut probes = Vec::new();
    deno_core::JsRuntime::init_platform(None);
    let source = yuzuriha_typescript::prepare(
        &include_str!("compute.ts").replace("i < 64", &format!("i < {rounds}")),
        Default::default(),
    )
    .unwrap();
    let check = match mode.as_str() {
        "https-timed" => Check::Timed(rounds),
        _ if h2.enabled() || mode == "https-affine" => Check::affine(rounds),
        _ => Check::Reference(rounds),
    };
    let full = Arc::new((0..n).map(|_| AtomicUsize::new(0)).collect::<Vec<_>>());
    let queue_full = full.clone();
    let mut senders = Vec::new();
    let mut workers = Vec::new();
    for tenant in 0..n {
        let source = source.clone();
        let (tx, rx) = mpsc::channel(CAP);
        let (ready, started) = oneshot::channel();
        workers.push(thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(worker(tenant, &source, limit, HEAP, check, rx, ready))
        }));
        probes.push(started.blocking_recv().unwrap());
        senders.push(tx);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let verify = move |tenant: usize, value: u32, deadline: tokio::time::Instant| {
        let sender = senders[tenant].clone();
        let queue_full = queue_full.clone();
        async move { handoff(&sender, tenant, value, deadline, &queue_full[tenant], wait).await }
    };
    if long {
        let seconds = std::env::args().nth(3).unwrap().parse().unwrap();
        runtime.block_on(soak::run(
            probes,
            seconds,
            tls,
            mode == "https-prime",
            mode == "https-drain",
            h2,
            verify,
        ));
    } else {
        runtime.block_on(outage::run("short", verify));
    }
    for (tenant, task) in workers.into_iter().enumerate() {
        let n = task.join().unwrap();
        assert!(n.verified > 0);
        if check.timed() {
            assert!(n.checked >= n.verified && n.checked <= n.verified + n.retired);
            println!("cost,{tenant},{},{},{}", n.checked, n.turn_ns, n.check_ns);
        }
        let line = format!(
            "isolate,{mode},{tenant},{},{},{},{},{},{},{}",
            n.generations,
            n.verified,
            n.retired,
            n.skipped,
            n.heap,
            n.high,
            full[tenant].load(std::sync::atomic::Ordering::Relaxed)
        );
        if tls.is_some() {
            println!("{line}");
        } else {
            eprintln!("{line}");
        }
    }
    if let Some(mb) = memory {
        transport::counters("end", mb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn full_mailbox_waits_for_space_without_replaying() {
        let (tx, mut rx) = mpsc::channel(1);
        let held = tx.reserve().await.unwrap();
        let full = AtomicUsize::new(0);
        let at = tokio::time::Instant::now() + Duration::from_secs(2);
        let mut request = Box::pin(handoff(&tx, 0, 17, at, &full, true));
        tokio::select! {
            biased;
            outcome=&mut request=>panic!("lost request before space returned: {outcome:?}"),
            _=std::future::ready(())=>{}
        }
        assert_eq!(full.load(Relaxed), 1);
        drop(held);
        let reply = async {
            let job = rx.recv().await.unwrap();
            assert_eq!((job.value, job.deadline), (17, at.into_std()));
            job.result.send(()).unwrap();
        };
        assert_eq!(tokio::join!(request, reply).0, Ok(()));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_and_expired_senders_leave_no_job() {
        let (tx, mut rx) = mpsc::channel(1);
        let held = tx.reserve().await.unwrap();
        let full = AtomicUsize::new(0);
        let at = tokio::time::Instant::now() + Duration::from_secs(2);
        assert_eq!(handoff(&tx, 0, 1, at, &full, false).await, Err(()));
        let mut cancelled = Box::pin(handoff(&tx, 0, 2, at, &full, true));
        tokio::select! {
            biased;
            _=&mut cancelled=>panic!("unexpected completion"),
            _=std::future::ready(())=>{}
        }
        drop(cancelled);
        assert_eq!(handoff(&tx, 0, 3, at, &full, true).await, Err(()));
        assert_eq!(tokio::time::Instant::now(), at);
        drop(held);
        assert_eq!(handoff(&tx, 0, 4, at, &full, true).await, Err(()));
        assert_eq!(tx.capacity(), 1);
        assert!(rx.try_recv().is_err());
        assert_eq!(full.load(Relaxed), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn reply_uses_remaining_time_only() {
        let (tx, mut rx) = mpsc::channel(1);
        let held = tx.reserve().await.unwrap();
        let full = AtomicUsize::new(0);
        let at = tokio::time::Instant::now() + Duration::from_secs(2);
        let release = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            drop(held);
        };
        let (result, _) = tokio::join!(handoff(&tx, 0, 5, at, &full, true), release);
        assert_eq!(result, Err(()));
        assert_eq!(tokio::time::Instant::now(), at);
        assert!(rx.try_recv().unwrap().result.is_closed());
    }

    #[test]
    fn retire_on_timeout_or_residual_work_then_rotate_and_drain() {
        deno_core::JsRuntime::init_platform(None);
        // Fixed probes only. A marker survives within one generation and
        // would fail the next calculation if a poisoned runtime were reused.
        let module = include_str!("compute.ts").replace(
            "return ctx.input.map",
            r#"
            if (globalThis.dirty) throw new Error("stale");
            if (ctx.input[0] === 1) {
                globalThis.dirty = true;
                new Promise(() => {});
            }
            if (ctx.input[0] === 2) {
                globalThis.dirty = true;
                const end = Date.now() + 2000;
                while (Date.now() < end) {}
            }
            return ctx.input.map"#,
        );
        let source = yuzuriha_typescript::prepare(&module, Default::default()).unwrap();
        let (tx, rx) = mpsc::channel(CAP);
        let (ready, started) = oneshot::channel();
        let owner = thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(worker(0, &source, 2, HEAP, Check::Reference(64), rx, ready))
        });
        started.blocking_recv().unwrap();
        let submit = |value, ms| {
            let (result, done) = oneshot::channel();
            tx.try_send(Job {
                tenant: 0,
                value,
                deadline: Instant::now() + Duration::from_millis(ms),
                result,
            })
            .unwrap();
            done.blocking_recv().is_ok()
        };
        assert!(!submit(0, 0));
        assert!(!submit(1, 5000));
        assert!(submit(8, 5000));
        let before = Instant::now();
        assert!(!submit(2, 100));
        assert!(before.elapsed() < Duration::from_millis(1800));
        for i in 3..6 {
            assert!(submit(i, 5000));
        }
        drop(tx);
        let counts = owner.join().unwrap();
        assert_eq!(
            (
                counts.retired,
                counts.skipped,
                counts.verified,
                counts.generations
            ),
            (2, 1, 4, 4)
        );

        // Trigger heap rotation without allocating up to the actual watermark.
        let (tx, rx) = mpsc::channel(2);
        let (ready, _started) = oneshot::channel();
        let mut replies = Vec::new();
        for value in [8, 9] {
            let (result, reply) = oneshot::channel();
            tx.try_send(Job {
                tenant: 0,
                value,
                deadline: Instant::now() + Duration::from_secs(5),
                result,
            })
            .unwrap();
            replies.push(reply);
        }
        drop(tx);
        let source =
            yuzuriha_typescript::prepare(include_str!("compute.ts"), Default::default()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let counts = rt.block_on(worker(0, &source, TURNS, 1, Check::affine(64), rx, ready));
        assert_eq!(
            (counts.high, counts.generations, counts.verified),
            (2, 2, 2)
        );
        assert_eq!(counts.checked, 2);
        for reply in replies {
            reply.blocking_recv().unwrap();
        }

        const MARKER: &str = r#"export default async function f(ctx) {
            globalThis.marker ??= ctx.input[0];
            return [globalThis.marker];
        }"#;
        let handles = [11, 22].map(|marker| {
            thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let timer = Watch::new();
                    let mut instance = Instance::new(MARKER).await;
                    for n in [marker, 0] {
                        assert_eq!(
                            instance
                                .turn(&timer, n, Instant::now() + Duration::from_secs(5))
                                .await,
                            Some(marker)
                        );
                    }
                });
            })
        });
        for handle in handles {
            handle.join().unwrap();
        }
    }
}
