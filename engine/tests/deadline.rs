//! Keep native termination tests in their own process and bound the parent wait.
use std::{
    process::Command,
    thread,
    time::{Duration, Instant},
};
use yuzuriha::{AdaptivePool, Tenant};
use yuzuriha_engine::{Error, Lookup, Trust, execute, execute_until};

#[test]
fn interrupts_and_recovers() {
    const CHILD: &str = "YUZURIHA_WATCHDOG_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "interrupts_and_recovers"])
            .env(CHILD, "1")
            .spawn()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                return;
            }
            if Instant::now() >= until {
                let _ = child.kill();
                child.wait().unwrap();
                panic!("worker did not stop");
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    let deadline = || Instant::now() + Duration::from_millis(250);
    let healthy = include_str!("../examples/double.ts");
    assert_eq!(
        execute_until(Trust::Reviewed, "bad", "!", None, Instant::now()),
        Err(Error::Deadline)
    );
    assert_eq!(execute(Trust::Reviewed, healthy, "21").unwrap(), "42");
    let cfg = Tenant {
        base: 1,
        max: 1,
        weight: 1,
        queue: 1,
        routes: vec![1],
    };
    let p = AdaptivePool::new(1, vec![1], vec![cfg]).unwrap();
    let empty = p.snapshot();
    for body in [
        "for (;;) {}",
        "await Promise.resolve(); for (;;) {}",
        "return { toJSON() { for (;;) {} } };",
        "void ctx.tools.lookup('demo'); for (;;) {}",
        "return await ctx.tools.lookup('demo')",
    ] {
        let src = format!("export default async function run(ctx) {{ {body} }}");
        let lookup = Lookup::new(
            p.clone(),
            0,
            0,
            tokio::time::Instant::now() + Duration::from_secs(30),
            "demo",
            |_| std::future::pending(),
        );
        assert_eq!(
            execute_until(Trust::Reviewed, &src, "null", Some(lookup), deadline()),
            Err(Error::Deadline)
        );
        assert_eq!(p.snapshot(), empty);
        assert_eq!(execute(Trust::Reviewed, healthy, "21").unwrap(), "42");
    }

    // Count cumulative creation, including settled promises and async continuations.
    for body in [
        "void ctx.tools.lookup('demo'); for(let i=0;i<5000;i++) new Promise(() => {});",
        "for(let i=0;i<5000;i++) await Promise.resolve(i);",
        "return { toJSON() { for(let i=0;i<5000;i++) Promise.resolve(i); return 1; } };",
    ] {
        let src = format!("export default async function run(ctx) {{ {body} return 1; }}");
        let lookup = Lookup::new(
            p.clone(),
            0,
            0,
            tokio::time::Instant::now() + Duration::from_secs(30),
            "demo",
            |_| std::future::pending(),
        );
        let result = execute_until(
            Trust::Reviewed,
            &src,
            "null",
            Some(lookup),
            Instant::now() + Duration::from_secs(3),
        );
        assert_eq!(result, Err(Error::PromiseLimit), "{body}");
        assert_eq!(p.snapshot(), empty);
        assert_eq!(execute(Trust::Reviewed, healthy, "21").unwrap(), "42");
    }

    // The lookup's own budget is longer. A late fallback must not escape
    // the outer deadline, and dropping the worker must cancel the callback.
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let entered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let started = entered.clone();
    let lookup = Lookup::new(
        p.clone(),
        0,
        0,
        tokio::time::Instant::now() + Duration::from_secs(30),
        "demo",
        move |_| async move {
            started.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = rx.await;
            Ok(99)
        },
    );
    let fallback = "export default async function run(ctx) { try { return await ctx.tools.lookup('demo'); } catch { return 0; } }";
    assert_eq!(
        execute_until(
            Trust::Reviewed,
            fallback,
            "null",
            Some(lookup),
            Instant::now() + Duration::from_secs(1)
        ),
        Err(Error::Deadline)
    );
    assert!(entered.load(std::sync::atomic::Ordering::SeqCst));
    assert!(tx.send(()).is_err());
    assert_eq!(p.snapshot(), empty);
    assert_eq!(execute(Trust::Reviewed, healthy, "21").unwrap(), "42");
}
