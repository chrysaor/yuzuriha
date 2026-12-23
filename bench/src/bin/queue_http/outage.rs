//! Equal execution ceilings and a scheduled peer fault.
#[path = "governor.rs"]
mod governor;
use super::{LIMIT, WARM, fixture, inbox, p99};
use governor::Governor;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use tokio::{
    task::JoinSet,
    time::{Duration, Instant, sleep_until},
};
use yuzuriha::{AdmissionError, Failure};

const RATE: usize = 15_000;
const FAULT: usize = 10;
const RECOVER: usize = 8;
const END: usize = WARM + FAULT + RECOVER;
const SLOTS: [usize; 2] = [6144, 2048];
const TOTAL: usize = SLOTS[0] + SLOTS[1];

fn due(id: usize) -> Duration {
    Duration::from_nanos(id as u64 * 1_000_000_000 / RATE as u64)
}

fn phase(second: usize) -> usize {
    if second < WARM {
        0
    } else if second < WARM + FAULT {
        1
    } else {
        2
    }
}

// Spread 4 peer arrivals across each block of 15. Use a peer-local
// sequence to keep the 503 and timeout mix independent of the tenant split.
fn trace(id: usize) -> (usize, u64) {
    let peer = id * 4 / 15;
    if (id + 1) * 4 / 15 == peer {
        return (0, 500);
    }
    let delay = if phase(id / RATE) != 1 {
        200
    } else {
        match peer % 5 {
            0 => 0, // HTTP 503
            1 => 3000,
            _ => 1200,
        }
    };
    (1, delay)
}

#[derive(Default)]
struct Stats {
    rejected: usize,
    expired: usize,
    unavailable: usize,
    errors: usize,
    replies: Vec<u64>,
    lag: Vec<u64>,
    dispatch: Vec<u64>,
    completions: [usize; END],
}

struct ResultRow {
    id: usize,
    end: Duration,
    result: Result<u32, inbox::Error>,
}

type Rows = [[Stats; 3]; 2];
fn record(rows: &mut Rows, row: ResultRow) {
    let (tenant, ms) = trace(row.id);
    let elapsed = row.end - due(row.id);
    let second = row.end.as_secs() as usize;
    let group = phase(row.id / RATE);
    if elapsed >= LIMIT || matches!(row.result, Err(inbox::Error::Deadline)) {
        rows[tenant][group].expired += 1;
        return;
    }
    match row.result {
        Ok(value) => {
            assert_eq!(value as usize, row.id);
            if ms == 0 {
                rows[tenant][group].unavailable += 1;
            } else {
                rows[tenant][group].replies.push(elapsed.as_micros() as u64);
                if second < END {
                    rows[tenant][phase(second)].completions[second] += 1;
                }
            }
        }
        Err(inbox::Error::Upstream) => rows[tenant][group].errors += 1,
        Err(error) => panic!("unexpected queue error {error:?}"),
    }
}

pub(super) async fn run<F, Fut>(mode: &str, verify: F)
where
    F: Fn(usize, u32, Instant) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<(), ()>> + Send + 'static,
{
    let mut policy = matches!(mode, "short" | "dynamic" | "pressure").then(|| Governor::new(mode));
    let split = match mode {
        "shared" => false,
        "isolated" | "short" | "dynamic" | "pressure" => true,
        _ => panic!("expected shared or isolated"),
    };
    let (addr, server, client) = fixture(TOTAL).await;
    let count = END * RATE;
    let waits: Arc<[AtomicU64]> = (0..count).map(|_| AtomicU64::new(u64::MAX)).collect();
    let measurements = waits.clone();
    let start = Instant::now() + Duration::from_millis(250);
    let operation = move |id: u32| {
        let i = id as usize;
        measurements[i].store(
            (start + due(i)).elapsed().as_micros() as u64,
            Ordering::Relaxed,
        );
        let (tenant, ms) = trace(i);
        let verify = verify.clone();
        let client = client.clone();
        async move {
            let response = client
                .get(format!("http://{addr}/{id}/{ms}"))
                .send()
                .await
                .map_err(|_| ())?;
            let status = response.status().as_u16();
            let body = response.bytes().await.map_err(|_| ())?;
            if ms == 0 {
                assert_eq!(status, 503);
                assert!(body.is_empty());
            } else {
                assert_eq!(status, 200);
                let mut expected = [0; 256];
                expected[..4].copy_from_slice(&id.to_le_bytes());
                assert_eq!(&body[..], expected);
                let value = u32::from_le_bytes(body[..4].try_into().unwrap());
                verify(tenant, value, start + due(i) + LIMIT).await?;
            }
            // Return the verified ID for both response classes. Only 200s
            // count as successful completions in record().
            Ok(id)
        }
    };
    let caps = if split { &SLOTS[..] } else { &[TOTAL][..] };
    let mut senders = Vec::new();
    let mut workers = Vec::new();
    for &cap in caps.iter().filter(|_| policy.is_none()) {
        let (tx, tasks) = inbox::start(cap, cap, operation.clone());
        senders.push(tx);
        workers.push(tasks);
    }
    let mut rows: Rows = Default::default();
    let mut callers: [JoinSet<ResultRow>; 2] = Default::default();
    let mut tick = start;
    for id in 0..count {
        let at = start + due(id);
        if Instant::now() < at {
            sleep_until(at).await;
        }
        let (tenant, _) = trace(id);
        let pool = if split { tenant } else { 0 };
        while let Some(done) = callers[pool].try_join_next() {
            let row = done.unwrap();
            if let Some(g) = policy.as_mut().filter(|_| pool == 1) {
                g.feedback(
                    row.end - due(row.id),
                    row.result.is_ok() && trace(row.id).1 != 0,
                );
            }
            record(&mut rows, row);
        }
        let stats = &mut rows[tenant][phase(id / RATE)];
        stats.lag.push(at.elapsed().as_micros() as u64);
        if let Some(g) = policy.as_mut() {
            if Instant::now() >= tick {
                g.sample(governor::rss());
                tick = Instant::now() + Duration::from_millis(250);
            }
            if !g.accepts(tenant, callers.each_ref().map(JoinSet::len)) {
                stats.rejected += 1;
                continue;
            }
            let op = operation.clone();
            match g
                .pool
                .try_start(tenant, 0, at + LIMIT, move || op(id as u32))
            {
                Ok(job) => {
                    callers[pool].spawn(async move {
                        let result = job.await.map_err(|err| match err {
                            Failure::Deadline => inbox::Error::Deadline,
                            Failure::Upstream(()) => inbox::Error::Upstream,
                        });
                        ResultRow {
                            id,
                            end: start.elapsed(),
                            result,
                        }
                    });
                }
                Err(AdmissionError::QueueFull) => stats.rejected += 1,
                Err(AdmissionError::Expired) => stats.expired += 1,
                Err(err) => panic!("admission error {err:?}"),
            }
            continue;
        }
        let active = &mut callers[pool];
        if active.len() >= 2 * caps[pool] {
            stats.rejected += 1;
            continue;
        }
        let tx = senders[pool].clone();
        active.spawn(async move {
            let result = inbox::request(&tx, id as u32, at + LIMIT).await;
            ResultRow {
                id,
                end: start.elapsed(),
                result,
            }
        });
    }
    drop(senders);
    for mut tasks in callers {
        while let Some(done) = tasks.join_next().await {
            record(&mut rows, done.unwrap());
        }
    }
    for mut tasks in workers {
        while let Some(done) = tasks.join_next().await {
            done.unwrap();
        }
    }
    server.abort();
    if let Some(g) = policy {
        g.finish(mode);
    }
    for (id, wait) in waits.iter().enumerate() {
        let us = wait.load(Ordering::Relaxed);
        if us != u64::MAX {
            rows[trace(id).0][phase(id / RATE)].dispatch.push(us);
        }
    }
    for (tenant, phases) in rows.iter_mut().enumerate() {
        for (group, s) in phases.iter_mut().enumerate() {
            let bounds = [0, WARM, WARM + FAULT, END];
            let bins = &s.completions[bounds[group]..bounds[group + 1]];
            let offered = [11000, 4000][tenant] * bins.len();
            assert_eq!(s.lag.len(), offered);
            assert_eq!(
                s.replies.len() + s.rejected + s.unavailable + s.expired + s.errors,
                offered
            );
            if group == 0 {
                continue;
            }
            let counts = bins
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join("/");
            println!(
                "{mode},{tenant},{group},{:.1},{},{},{},{},{},{},{},{},{},{},{counts}",
                bins.iter().sum::<usize>() as f64 / bins.len() as f64,
                bins.iter().min().unwrap(),
                s.replies.len(),
                s.rejected,
                s.expired,
                s.unavailable,
                s.errors,
                s.dispatch.len(),
                p99(&mut s.lag),
                p99(&mut s.dispatch),
                p99(&mut s.replies)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offered_mix_and_boundaries() {
        for (second, expected) in [
            (WARM - 1, [11000, 4000, 0, 0, 0]),
            (WARM, [11000, 0, 800, 800, 2400]),
            (WARM + FAULT, [11000, 4000, 0, 0, 0]),
        ] {
            let mut counts = [0; 5];
            for id in second * RATE..(second + 1) * RATE {
                let index = match trace(id) {
                    (0, 500) => 0,
                    (1, 200) => 1,
                    (1, 0) => 2,
                    (1, 3000) => 3,
                    (1, 1200) => 4,
                    _ => panic!(),
                };
                counts[index] += 1;
            }
            assert_eq!(counts, expected);
        }
    }
    #[test]
    fn crossing_phases_and_http_errors() {
        let mut rows: Rows = Default::default();
        let edge = (WARM + FAULT) * RATE;
        let id = edge - 2;
        assert_eq!(trace(id).0, 0);
        record(
            &mut rows,
            ResultRow {
                id,
                end: due(edge),
                result: Ok(id as u32),
            },
        );
        assert_eq!(rows[0][1].replies.len(), 1);
        assert_eq!(rows[0][2].completions[WARM + FAULT], 1);
        let id = WARM * RATE + 3;
        assert_eq!(trace(id), (1, 0));
        record(
            &mut rows,
            ResultRow {
                id,
                end: due(id),
                result: Ok(id as u32),
            },
        );
        record(
            &mut rows,
            ResultRow {
                id: id + 1,
                end: due(id + 1) + LIMIT,
                result: Err(inbox::Error::Deadline),
            },
        );
        assert_eq!(rows[1][1].unavailable, 1);
        assert_eq!(rows[1][1].completions.iter().sum::<usize>(), 0);
        assert_eq!(rows[0][1].expired, 1);
    }
}
