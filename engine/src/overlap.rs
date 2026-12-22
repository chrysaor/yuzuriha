//! A strictly nested pair of reviewed turns. Never poll A or drop its
//! isolate while B is entered on the same thread.
use super::*;
use deno_core::futures::future::{Either, select};
use tokio::sync::oneshot;
use yuzuriha::{AdaptivePool, Failure, Tenant};

#[derive(Clone, Copy)]
enum Ending {
    Resume,
    Cancel,
    ExhaustOuter,
    ExhaustPeer,
}

fn pool() -> AdaptivePool {
    let cfg = Tenant {
        base: 1,
        max: 1,
        weight: 1,
        queue: 0,
        routes: vec![1],
    };
    AdaptivePool::new(2, vec![2], vec![cfg; 2]).unwrap()
}

#[test]
fn peer_finishes_while_lookup_is_held() {
    JsRuntime::init_platform(None);
    let a = PreparedActor::prepare(
        Trust::Reviewed,
        r#"
        export default async function a(ctx) {
            globalThis.marker = "synthetic-A";
            for (let i = 0; i < 2300; ++i) Promise.resolve(i);
            const n = await ctx.tools.lookup("a");
            if (globalThis.marker !== "synthetic-A") throw Error();
            if (ctx.input) {
                for (let i = 0; i < 2300; ++i) Promise.resolve(i);
            }
            return n;
        }"#,
    )
    .unwrap();
    let b = PreparedActor::prepare(
        Trust::Reviewed,
        r#"
        export default async function b(ctx) {
            if ("marker" in globalThis) throw Error();
            globalThis.marker = "synthetic-B";
            const n = await ctx.tools.lookup("b");
            for (let i = 0; i < ctx.input; ++i) Promise.resolve(i);
            return n;
        }"#,
    )
    .unwrap();
    let actors = pool();
    let tools = pool();
    let empty = actors.snapshot();
    thread::scope(|scope| {
        let worker = thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn_scoped(scope, || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                    .unwrap();
                for ending in [
                    Ending::Resume,
                    Ending::Cancel,
                    Ending::ExhaustOuter,
                    Ending::ExhaustPeer,
                    Ending::Resume,
                ] {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    let (watch_a, guard_a) = watchdog::pair();
                    let (watch_b, guard_b) = watchdog::pair();
                    let timer_a = scope.spawn(move || watch_a.supervise(deadline));
                    let timer_b = scope.spawn(move || watch_b.supervise(deadline));
                    rt.block_on(pair(
                        [&a, &b],
                        &actors,
                        &tools,
                        deadline,
                        [guard_a, guard_b],
                        ending,
                    ));
                    timer_b.join().unwrap();
                    timer_a.join().unwrap();
                    assert_eq!(actors.snapshot(), empty);
                    assert_eq!(tools.snapshot(), empty);
                }
            })
            .unwrap();
        worker.join().unwrap();
    });
}

async fn pair(
    [a, b]: [&PreparedActor; 2],
    actors: &AdaptivePool,
    tools: &AdaptivePool,
    deadline: Instant,
    [guard_a, guard_b]: [watchdog::Guard; 2],
    ending: Ending,
) {
    let owner = thread::current().id();
    let (entered, ready) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    let lookup_a = Lookup::new(
        tools.clone(),
        0,
        0,
        deadline.into(),
        "a",
        move |_| async move {
            assert_eq!(owner, thread::current().id());
            entered.send(()).unwrap();
            wait.await.map_err(|_| ())
        },
    );
    let job = actors
        .try_start(0, 0, deadline.into(), || {
            run(
                a.0.clone().into(),
                if matches!(ending, Ending::ExhaustOuter) {
                    "true"
                } else {
                    "false"
                },
                Some(lookup_a),
                deadline,
                guard_a,
                None,
            )
        })
        .unwrap();
    let held = match select(ready, Box::pin(job)).await {
        Either::Left((Ok(()), held)) => held,
        _ => panic!("A must enter and hold its lookup"),
    };
    assert_eq!(tools.snapshot().by_tenant, [1, 0]);
    assert_eq!(
        actors
            .try_start(0, 0, deadline.into(), || async { Ok::<_, ()>(()) })
            .err(),
        Some(yuzuriha::AdmissionError::QueueFull)
    );
    let lookup_b = Lookup::new(
        tools.clone(),
        1,
        0,
        deadline.into(),
        "b",
        move |_| async move {
            assert_eq!(owner, thread::current().id());
            Ok(42)
        },
    );
    let peer = actors
        .try_start(1, 0, deadline.into(), || {
            run(
                b.0.clone().into(),
                if matches!(ending, Ending::ExhaustPeer) {
                    "5000"
                } else {
                    "2300"
                },
                Some(lookup_b),
                deadline,
                guard_b,
                None,
            )
        })
        .unwrap();
    if matches!(ending, Ending::ExhaustPeer) {
        assert_eq!(peer.await, Err(Failure::Upstream(Error::PromiseLimit)));
    } else {
        assert_eq!(peer.await.unwrap(), "42");
    }
    assert_eq!(tools.snapshot().by_tenant, [1, 0]);
    assert_eq!(actors.snapshot().by_tenant, [1, 0]);
    if matches!(ending, Ending::Cancel) {
        drop(held);
        assert!(release.send(41).is_err());
    } else {
        release.send(41).unwrap();
        if matches!(ending, Ending::ExhaustOuter) {
            assert_eq!(held.await, Err(Failure::Upstream(Error::PromiseLimit)));
        } else {
            assert_eq!(held.await.unwrap(), "41");
        }
    }
}
