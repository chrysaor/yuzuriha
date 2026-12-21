//! A reviewed actor calling exactly one host-provided asynchronous operation.
use std::time::Duration;
use tokio::time::Instant;
use yuzuriha::{AdaptivePool, Tenant};
use yuzuriha_engine::{Lookup, Trust, execute_with_lookup};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tenant = Tenant {
        base: 1,
        max: 2,
        weight: 1,
        queue: 2,
        routes: vec![1, 2],
    };
    let pool = AdaptivePool::new(2, vec![1, 2], vec![tenant.clone(), tenant])?;
    let idle = pool.snapshot();
    let at = Instant::now() + Duration::from_secs(5);
    let probe = pool.clone();
    let lookup = Lookup::new(pool.clone(), 1, 1, at, "demo", move |id| async move {
        assert_eq!(probe.snapshot().by_route, [vec![0, 0], vec![0, 1]]);
        tokio::task::yield_now().await;
        match id.as_str() {
            "demo" => Ok(41),
            _ => Err(()),
        }
    });
    let result = execute_with_lookup(
        Trust::Reviewed,
        include_str!("../../typescript/examples/lookup.ts"),
        r#"{"id":"demo"}"#,
        lookup,
    )?;
    assert_eq!(result, "42");
    assert_eq!(pool.snapshot(), idle);
    println!("{result}");
    Ok(())
}
