//! Compare every transition with a separately implemented JavaScript model.
use std::future::pending;
use tokio::time::{Duration, Instant};
use yuzuriha::{AdaptivePool, AdmissionError, Tenant};

#[tokio::test(start_paused = true)]
async fn replay_admissions_cancellations_and_credit_returns() {
    let pool = AdaptivePool::new(
        7,
        vec![3, 6],
        vec![
            Tenant {
                base: 2,
                max: 6,
                weight: 1,
                queue: 5,
                routes: vec![2, 5],
            },
            Tenant {
                base: 2,
                max: 5,
                weight: 2,
                queue: 6,
                routes: vec![3, 3],
            },
            Tenant {
                base: 1,
                max: 4,
                weight: 1,
                queue: 4,
                routes: vec![0, 4],
            },
        ],
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(100);
    let mut alive = Vec::new();
    // Hold futures without polling to force deterministic ordering of releases.
    for (i, line) in include_str!("fixtures/adaptive.trace").lines().enumerate() {
        let mut words = line.split_whitespace();
        let action = words.next().unwrap();
        let arg = words.next().unwrap().parse::<usize>().unwrap();
        let u = words.next().unwrap().parse::<usize>().unwrap();
        let expected = words.next().unwrap();
        let result = match action {
            "+" => match pool.try_start(arg, u, deadline, pending::<Result<(), ()>>) {
                Ok(f) => {
                    alive.push(f);
                    "ok"
                }
                Err(AdmissionError::QueueFull) => "full",
                Err(AdmissionError::Disabled) => "disabled",
                Err(e) => panic!("unexpected {e:?}"),
            },
            "-" => {
                drop(alive.remove(arg));
                "ok"
            }
            _ => panic!("invalid event"),
        };
        assert_eq!(result, expected, "admission at step {i}");
        let s = pool.snapshot();
        let mut actual = vec![s.active];
        actual.extend(s.by_tenant);
        actual.extend(s.queued);
        actual.extend(s.by_upstream);
        actual.extend(s.by_route.into_iter().flatten());
        let expected: Vec<_> = words.map(|s| s.parse::<usize>().unwrap()).collect();
        assert_eq!(actual, expected, "allocation at step {i}");
    }
    assert!(alive.is_empty());
    assert_eq!(pool.snapshot().active, 0);
}
