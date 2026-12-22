//! Closed-loop reviewed fixtures. Driven by bench/workers/run.mjs.
use std::time::{Duration, Instant};
use yuzuriha::{AdaptivePool, Tenant};
use yuzuriha_engine::{Lookup, Trust, execute, execute_with_lookup};

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [fixture, profile] = args.as_slice() else {
        panic!("expected fixture and profile")
    };
    let (warmup, count) = match profile.as_str() {
        "smoke" => (1, 3),
        "sample" => (10, 200),
        _ => panic!("unknown profile"),
    };
    let tenant = Tenant {
        base: 1,
        max: 1,
        weight: 1,
        queue: 0,
        routes: vec![1],
    };
    let pool = AdaptivePool::new(1, vec![1], vec![tenant]).unwrap();
    let empty = pool.snapshot();
    let run = || match fixture.as_str() {
        "double" => execute(Trust::Reviewed, include_str!("double.ts"), "21"),
        "lookup" => {
            let grant = Lookup::new(
                pool.clone(),
                0,
                0,
                tokio::time::Instant::now() + Duration::from_secs(5),
                "demo",
                |_| async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    Ok(41)
                },
            );
            execute_with_lookup(
                Trust::Reviewed,
                include_str!("../../typescript/examples/lookup.ts"),
                r#"{"id":"demo"}"#,
                grant,
            )
        }
        _ => panic!("unknown fixture"),
    };
    let mut ns = Vec::with_capacity(count);
    for _ in 0..warmup {
        assert_eq!(run().unwrap(), "42");
    }
    let start = Instant::now();
    for _ in 0..count {
        let before = Instant::now();
        let result = run().unwrap();
        ns.push(before.elapsed().as_nanos() as u64);
        assert_eq!(result, "42");
    }
    let elapsed = start.elapsed().as_nanos() as u64;
    assert_eq!(pool.snapshot(), empty);
    println!("{}", serde_json::json!({"elapsed": elapsed, "ns": ns}));
}
