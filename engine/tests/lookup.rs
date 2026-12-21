use std::time::Duration;
use tokio::time::Instant;
use yuzuriha::{AdaptivePool, Tenant};
use yuzuriha_engine::{Lookup, Trust, execute_with_lookup};

const SOURCE: &str = include_str!("../../typescript/examples/lookup.ts");
const INPUT: &str = r#"{"id":"demo"}"#;

fn policy(queue: usize) -> AdaptivePool {
    let cfg = Tenant {
        base: 1,
        max: 1,
        queue,
        weight: 1,
        routes: vec![1, 0],
    };
    AdaptivePool::new(1, vec![1, 1], vec![cfg]).unwrap()
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

#[test]
fn host_lookup_obeys_the_pool() {
    let p = policy(0);
    let empty = p.snapshot();
    let probe = p.clone();
    let lookup = Lookup::new(p.clone(), 0, 0, deadline(), "demo", move |id| async move {
        assert_eq!(id, "demo");
        assert_eq!(probe.snapshot().active, 1);
        tokio::task::yield_now().await;
        Ok(41)
    });
    assert_eq!(
        execute_with_lookup(Trust::Reviewed, SOURCE, INPUT, lookup).unwrap(),
        "42"
    );
    assert_eq!(p.snapshot(), empty);

    use std::{
        future::pending,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };
    use yuzuriha_engine::{Error, execute};
    let calls = Arc::new(AtomicUsize::new(0));
    let capability = |pool: &AdaptivePool, route, at| {
        let count = calls.clone();
        Lookup::new(pool.clone(), 0, route, at, "demo", move |_| async move {
            count.fetch_add(1, Ordering::Relaxed);
            Ok(1)
        })
    };
    let invoke = |source: &str, lookup| execute_with_lookup(Trust::Reviewed, source, INPUT, lookup);
    let catch_error = r#"export default async function run(ctx) {
        try { return await ctx.tools.lookup(ctx.input.id); }
        catch (error) { return error.message; }
    }"#;
    assert_eq!(
        execute(Trust::Reviewed, SOURCE, INPUT),
        Err(Error::Execution)
    );
    assert_eq!(
        invoke(catch_error, capability(&p, 1, deadline())).unwrap(),
        r#""lookup denied""#
    );
    assert_eq!(
        invoke(catch_error, capability(&p, 0, Instant::now())).unwrap(),
        r#""lookup deadline""#
    );
    for invalid in ["null", "{}", r#""../bad""#, "'x'.repeat(129)"] {
        let src = catch_error.replace("ctx.input.id", invalid);
        assert_eq!(
            invoke(&src, capability(&p, 0, deadline())).unwrap(),
            r#""lookup denied""#
        );
    }
    // A valid identifier can still belong to a different tenant. This must
    // be denied even while the pool is free and without entering the handler.
    let foreign = catch_error.replace("ctx.input.id", "'foreign'");
    assert_eq!(
        invoke(&foreign, capability(&p, 0, deadline())).unwrap(),
        r#""lookup denied""#
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let hold = p
        .try_start(0, 0, deadline(), pending::<Result<(), ()>>)
        .unwrap();
    assert_eq!(
        invoke(catch_error, capability(&p, 0, deadline())).unwrap(),
        r#""lookup overloaded""#
    );
    drop(hold);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let duplicate = r#"export default async function run(ctx) {
        await ctx.tools.lookup("demo");
        try { return await Deno.core.ops.op_yuzuriha_lookup("demo"); }
        catch (error) { return error.message; }
    }"#;
    assert_eq!(
        invoke(duplicate, capability(&p, 0, deadline())).unwrap(),
        r#""lookup denied""#
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let failed = Lookup::new(p.clone(), 0, 0, deadline(), "demo", |_| async { Err(()) });
    assert_eq!(invoke(catch_error, failed).unwrap(), r#""lookup failed""#);
    let stall = |pool: &AdaptivePool, at| {
        Lookup::new(pool.clone(), 0, 0, at, "demo", |_| {
            pending::<Result<i32, ()>>()
        })
    };
    let at = Instant::now() + Duration::from_millis(150);
    assert_eq!(
        invoke(catch_error, stall(&p, at)).unwrap(),
        r#""lookup deadline""#
    );
    assert_eq!(p.snapshot(), empty);

    for queued in [false, true] {
        let pool = policy(1);
        let held = queued.then(|| {
            pool.try_start(0, 0, deadline(), pending::<Result<(), ()>>)
                .unwrap()
        });
        let start = pool.snapshot();
        for (ending, expected) in [
            ("return 42;", Ok("42".to_string())),
            ("throw Error('discard');", Err(Error::Execution)),
            ("return 1n;", Err(Error::InvalidResult)),
        ] {
            let src = format!(
                "export default async function run(ctx) {{ void ctx.tools.lookup('demo'); {ending} }}"
            );
            assert_eq!(invoke(&src, stall(&pool, deadline())), expected);
            assert_eq!(pool.snapshot(), start);
        }
        drop(held);
        assert_eq!(pool.snapshot(), empty);
    }
}
