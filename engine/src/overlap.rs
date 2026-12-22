//! A strictly nested pair of reviewed turns. Never poll A or drop its
//! isolate while B is entered on the same thread.
mod mailbox;
use super::*;
use deno_core::futures::future::{Either, select};
use mailbox::{Mailbox, Reject, TurnError};
use tokio::sync::oneshot;
use yuzuriha::{AdaptivePool, Failure, Tenant};

#[derive(Clone, Copy)]
enum Ending {
    Resume,
    Cancel,
    Shutdown,
    ShutdownBoth,
    CancelPeer,
    RevokePeer,
    ExhaustOuter,
    ExhaustPeer,
    PoisonPeer,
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
            if ("marker" in globalThis) throw Error();
            globalThis.marker = "synthetic-A";
            for (let i = 0; i < 2300; ++i) Promise.resolve(i);
            const n = await ctx.tools.lookup("shared");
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
            if (!ctx.tools) return "denied";
            const n = await ctx.tools.lookup("shared");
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
                    Ending::RevokePeer,
                    Ending::Resume,
                    Ending::Cancel,
                    Ending::Shutdown,
                    Ending::ShutdownBoth,
                    Ending::CancelPeer,
                    Ending::ExhaustOuter,
                    Ending::ExhaustPeer,
                    Ending::PoisonPeer,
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
    let mailbox = Mailbox::new(actors.clone(), 2 * JSON_LIMIT, 2);
    let owner = thread::current().id();
    let (entered, ready) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    let lookup_a = Lookup::new(
        tools.clone(),
        0,
        0,
        deadline.into(),
        "shared",
        move |_| async move {
            assert_eq!(owner, thread::current().id());
            entered.send(()).unwrap();
            wait.await.map_err(|_| ())
        },
    );
    let input = if matches!(ending, Ending::ExhaustOuter) {
        "true"
    } else {
        "false"
    };
    let outer_bytes = input.len();
    let job = mailbox
        .submit(0, input, deadline, |data| async move {
            run(
                a.0.clone().into(),
                &data,
                Some(lookup_a),
                deadline,
                guard_a,
                None,
            )
            .await
        })
        .unwrap();
    let held = match select(ready, Box::pin(job)).await {
        Either::Left((Ok(()), held)) => held,
        _ => panic!("A must enter and hold its lookup"),
    };
    assert_eq!(tools.snapshot().by_tenant, [1, 0]);
    assert_eq!(
        mailbox
            .submit(0, "0", deadline, |_| async { Ok(String::new()) })
            .err(),
        Some(Reject::Admission(yuzuriha::AdmissionError::QueueFull))
    );
    let (peer_entered, peer_ready) = oneshot::channel();
    let (peer_release, peer_wait) = oneshot::channel();
    let hold_peer = matches!(ending, Ending::ShutdownBoth | Ending::CancelPeer);
    let lookup_b = Lookup::new(
        tools.clone(),
        1,
        0,
        deadline.into(),
        "shared",
        move |_| async move {
            assert_eq!(owner, thread::current().id());
            if hold_peer {
                peer_entered.send(()).unwrap();
                return peer_wait.await.map_err(|_| ());
            }
            Ok(42)
        },
    );
    let input = if matches!(ending, Ending::ExhaustPeer) {
        "5000"
    } else {
        "2300"
    };
    let peer = mailbox
        .submit(1, input, deadline, |data| async move {
            let reply = run(
                b.0.clone().into(),
                &data,
                (!matches!(ending, Ending::RevokePeer)).then_some(lookup_b),
                deadline,
                guard_b,
                None,
            )
            .await?;
            // Inject a worker failure after the lookup, before publishing B.
            if matches!(ending, Ending::PoisonPeer) {
                return Err(Error::Worker);
            }
            Ok(reply)
        })
        .unwrap();
    if hold_peer {
        let nested = match select(peer_ready, Box::pin(peer)).await {
            Either::Left((Ok(()), nested)) => nested,
            _ => panic!("B must enter while A is still suspended"),
        };
        assert_eq!(actors.snapshot().by_tenant, [1, 1]);
        assert_eq!(tools.snapshot().by_tenant, [1, 1]);
        assert_eq!(mailbox.available().1, 0);
        // The inner isolate must be disposed before polling the outer turn.
        if matches!(ending, Ending::ShutdownBoth) {
            mailbox.shutdown();
            assert_eq!(nested.await.err(), Some(TurnError::Shutdown));
        } else {
            drop(nested);
        }
        assert!(peer_release.send(42).is_err());
        assert_eq!(mailbox.available(), (2 * JSON_LIMIT - outer_bytes, 1));
    } else if matches!(ending, Ending::PoisonPeer) {
        assert_eq!(
            peer.await.err(),
            Some(TurnError::Failed(Failure::Upstream(Error::Worker)))
        );
    } else if matches!(ending, Ending::RevokePeer) {
        assert_eq!(peer.await.unwrap().text(), r#""denied""#);
    } else if matches!(ending, Ending::ExhaustPeer) {
        assert_eq!(
            peer.await.err(),
            Some(TurnError::Failed(Failure::Upstream(Error::PromiseLimit)))
        );
    } else {
        assert_eq!(peer.await.unwrap().text(), "42");
    }
    assert_eq!(tools.snapshot().by_tenant, [1, 0]);
    assert_eq!(actors.snapshot().by_tenant, [1, 0]);
    if matches!(ending, Ending::Shutdown) {
        mailbox.shutdown();
    }
    if matches!(
        ending,
        Ending::Shutdown | Ending::ShutdownBoth | Ending::PoisonPeer
    ) {
        assert_eq!(held.await.err(), Some(TurnError::Shutdown));
        assert!(release.send(41).is_err());
    } else if matches!(ending, Ending::Cancel) {
        drop(held);
        assert!(release.send(41).is_err());
    } else {
        release.send(41).unwrap();
        if matches!(ending, Ending::ExhaustOuter) {
            assert_eq!(
                held.await.err(),
                Some(TurnError::Failed(Failure::Upstream(Error::PromiseLimit)))
            );
        } else {
            assert_eq!(held.await.unwrap().text(), "41");
        }
    }
    assert_eq!(mailbox.available(), (2 * JSON_LIMIT, 2));
}
