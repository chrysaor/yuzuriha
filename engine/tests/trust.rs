//! Exercise the disabled mode on both sides of a successful reviewed turn.
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use yuzuriha::{AdaptivePool, Tenant};
use yuzuriha_engine::{
    Error, JSON_LIMIT, Lookup, PROMISE_LIMIT, PreparedActor, Trust, WorkerBuffers, execute,
    execute_until, execute_with_buffer_guard, execute_with_heap_guard, execute_with_lookup,
};

const SOURCE: &str = include_str!("../../typescript/examples/lookup.ts");
const INPUT: &str = r#"{"id":"demo"}"#;

#[test]
fn untrusted_stays_disabled_across_reviewed_turns() {
    assert_eq!(Trust::default(), Trust::Untrusted);
    let tenant = Tenant {
        base: 1,
        max: 1,
        queue: 0,
        weight: 1,
        routes: vec![1],
    };
    let pool = AdaptivePool::new(1, vec![1], vec![tenant]).unwrap();
    let empty = pool.snapshot();
    let calls = Arc::new(AtomicUsize::new(0));
    let deadline = || Instant::now() + Duration::from_secs(5);
    let grant = || {
        let count = calls.clone();
        Lookup::new(
            pool.clone(),
            0,
            0,
            deadline().into(),
            "demo",
            move |_| async move {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(41)
            },
        )
    };

    let prepared = PreparedActor::prepare(Trust::Reviewed, SOURCE).unwrap();
    let check_denial = || {
        let before = calls.load(Ordering::SeqCst);
        let denied = Err(Error::UnsupportedTrust);
        assert_eq!(execute(Trust::default(), SOURCE, INPUT), denied);
        assert_eq!(
            execute_with_lookup(Trust::Untrusted, SOURCE, INPUT, grant()),
            denied
        );
        assert_eq!(
            execute_until(Trust::Untrusted, SOURCE, INPUT, Some(grant()), deadline()),
            denied
        );
        assert_eq!(
            execute_with_heap_guard(Trust::Untrusted, SOURCE, INPUT, Some(grant()), deadline()),
            denied
        );
        assert!(matches!(
            PreparedActor::prepare(Trust::Untrusted, SOURCE),
            Err(Error::UnsupportedTrust)
        ));
        assert_eq!(
            prepared.execute_until(Trust::Untrusted, INPUT, Some(grant()), deadline()),
            denied
        );
        assert_eq!(
            prepared.execute_with_heap_guard(Trust::Untrusted, INPUT, Some(grant()), deadline()),
            denied
        );
        assert_eq!(
            execute_with_buffer_guard(
                Trust::Untrusted,
                SOURCE,
                INPUT,
                Some(grant()),
                deadline(),
                WorkerBuffers {
                    create: || panic!("allocator created before trust check"),
                    denied: || panic!("allocator queried before trust check"),
                }
            ),
            denied
        );
        // Trust is checked before deadlines, input decoding or compilation.
        assert_eq!(
            execute_until(Trust::default(), "!", "!", Some(grant()), Instant::now()),
            denied
        );
        assert_eq!(calls.load(Ordering::SeqCst), before);
        assert_eq!(pool.snapshot(), empty);
    };
    check_denial();
    assert_eq!(
        execute_with_lookup(Trust::Reviewed, SOURCE, INPUT, grant()).unwrap(),
        "42"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(pool.snapshot(), empty);
    check_denial();

    // Test-only probe from rusty_v8 158.1.0 src/V8.rs::test_sandbox_use.
    // Recheck the ABI in src/binding.cc on each binding upgrade.
    unsafe extern "C" {
        fn v8__V8__IsSandboxEnabled() -> bool;
    }
    // SAFETY: The pinned binding exports this no-argument C function returning
    // a bool constant derived from V8_ENABLE_SANDBOX. It touches no VM state.
    let sandbox = unsafe { v8__V8__IsSandboxEnabled() };
    println!(
        "runtime_v8={} os={} arch={} native_v8_sandbox={sandbox} os_sandbox=none untrusted=denied json_bytes={} promise_initializations={}",
        deno_core::v8::V8::get_version(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        JSON_LIMIT,
        PROMISE_LIMIT
    );
    assert!(
        !sandbox,
        "native build changed, review the isolation evidence"
    );
}
