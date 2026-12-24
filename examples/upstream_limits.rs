//! A deterministic example using Tokio's paused test clock.
use std::time::Duration;
use tokio::time::{Instant, sleep};
use yuzuriha::{AdaptivePool, Tenant, TenantPolicy, UpstreamPolicy};

#[tokio::main(flavor = "current_thread", start_paused = true)]
async fn main() {
    let tenant = Tenant {
        base: 1,
        max: 8,
        weight: 1,
        queue: 4,
        routes: vec![4, 6],
    };
    let pool = AdaptivePool::with_upstream_policies(
        8,
        vec![
            UpstreamPolicy::Fixed(4),
            UpstreamPolicy::Dynamic {
                min: 2,
                initial: 4,
                max: 6,
                target: Duration::from_millis(60),
            },
        ],
        vec![(tenant, TenantPolicy::Fixed)],
    )
    .unwrap();

    for (latency, expected) in [(40, 5), (40, 6), (500, 3), (40, 4)] {
        let limit = pool.upstream_limit(1).unwrap();
        // Stagger completions. Each healthy call has enough budget for the
        // whole round, including time reserved before its first poll.
        let budget = if latency == 500 { 100 } else { 1000 };
        let deadline = Instant::now() + Duration::from_millis(budget);
        let submit = || {
            pool.try_start(0, 1, deadline, || async {
                sleep(Duration::from_millis(latency)).await;
                Ok::<_, ()>(())
            })
            .unwrap()
        };
        let mut calls: std::collections::VecDeque<_> = (0..limit).map(|_| submit()).collect();
        for _ in 0..limit {
            let result = calls.pop_front().unwrap().await;
            if result.is_err() {
                assert_eq!(latency, 500);
                break;
            }
            calls.push_back(submit());
        }
        drop(calls);
        assert_eq!(pool.upstream_limit(0), Some(4));
        assert_eq!(pool.upstream_limit(1), Some(expected));
        println!("Lookup {latency} ms, limit {limit} -> {expected}");
    }
}
