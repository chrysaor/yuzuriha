//! Fixed scripts in a disposable isolate. No caller-supplied code.
use super::{Turn, emit, resident};
use deno_core::v8;
use std::time::{Duration, Instant};
use std::{
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
};
use yuzuriha::AdaptivePool;
use yuzuriha_engine::{Error, Lookup, Trust, WorkerBuffers, execute_with_buffer_guard};

const LIMIT: usize = 8 * 1024 * 1024;

// One isolate per disposable process. V8 may free stores on other threads.
struct Budget {
    live: AtomicUsize,
    denied: AtomicBool,
}
static BUDGET: Budget = Budget {
    live: AtomicUsize::new(0),
    denied: AtomicBool::new(false),
};

unsafe extern "C" fn allocate(budget: &Budget, len: usize) -> *mut c_void {
    if budget
        .live
        .try_update(Relaxed, Relaxed, |live| {
            live.checked_add(len).filter(|&total| total <= LIMIT)
        })
        .is_err()
    {
        budget.denied.store(true, Relaxed);
        return ptr::null_mut();
    }
    // SAFETY: Both allocation paths return zeroed storage owned by V8.
    let data = unsafe { libc::calloc(1, len.max(1)) };
    if data.is_null() {
        budget.denied.store(true, Relaxed);
        budget.live.fetch_sub(len, Relaxed);
    }
    data
}

unsafe extern "C" fn free(budget: &Budget, data: *mut c_void, len: usize) {
    // SAFETY: V8 returns each successful allocation once with its original length.
    unsafe { libc::free(data) };
    if budget.live.fetch_sub(len, Relaxed) < len {
        std::process::abort();
    }
}

unsafe extern "C" fn release(_: *const Budget) {} // Static handle.
unsafe extern "C" fn maximum(_: &Budget) -> usize {
    LIMIT
}

static CALLBACKS: v8::RustAllocatorVtable<Budget> = v8::RustAllocatorVtable {
    allocate,
    allocate_uninitialized: allocate,
    free,
    drop: release,
    max_allocation_size: Some(maximum),
};

const SOURCE: &str = r#"export default async function run(ctx) {
    const mib = 1024 * 1024;
    const kept = [new Uint8Array(3 * mib), new Uint8Array(3 * mib)];
    kept[0][0] = await ctx.tools.lookup("demo");
    kept[1][0] = 1;
    if (ctx.input === "buffers") {
        try { new Uint8Array(3 * mib); } catch (error) {
            if (!(error instanceof RangeError)) throw error;
        }
    }
    if (ctx.input === "promises") {
        for (let i = 0; i < 5000; i++) Promise.resolve(i);
    }
    if (ctx.input === "output") return "a".repeat(65536);
    if (ctx.input === "heap") {
        const arrays = [];
        for (let i = 0; i < 96; i++) arrays.push(new Array(131072).fill(i + 0.5));
        return arrays.length;
    }
    if (ctx.input === "healthy") {
        for (const make of [
            () => new ArrayBuffer(8 * mib + 1),
            () => new ArrayBuffer(0, {maxByteLength: 8 * mib + 1})
        ]) {
            try { make(); return -1; } catch (error) {
                if (!(error instanceof RangeError)) throw error;
            }
        }
    }
    return kept[0][0] + kept[1][0];
}"#;

const CASES: [(&str, Option<Error>); 5] = [
    ("guard-buffers", Some(Error::BufferLimit)),
    ("guard-promises", Some(Error::PromiseLimit)),
    ("guard-output", Some(Error::InvalidResult)),
    ("guard-heap", Some(Error::HeapLimit)),
    ("guard-healthy", None),
];

pub(super) fn child(role: &str, container: bool) {
    let generation = CASES.iter().position(|(name, _)| *name == role).unwrap();
    let expected = CASES[generation].1;
    let case = role.strip_prefix("guard-").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let pool = resident::lookup_pool();
    let empty = pool.snapshot();
    let grant = Lookup::new(
        pool.clone(),
        0,
        0,
        deadline.into(),
        "demo",
        move |_| async move {
            let live = BUDGET.live.load(Relaxed);
            assert!((6 * 1024 * 1024..=LIMIT).contains(&live));
            if container {
                println!("ready");
            }
            Ok(41)
        },
    );
    let result = execute_with_buffer_guard(
        Trust::Reviewed,
        SOURCE,
        &serde_json::to_string(case).unwrap(),
        Some(grant),
        deadline,
        WorkerBuffers {
            // SAFETY: Static handle and callbacks, one worker per process.
            // Callbacks never enter V8 and can run on arbitrary threads.
            create: || unsafe { v8::new_rust_allocator(&BUDGET, &CALLBACKS) },
            denied: || BUDGET.denied.load(Relaxed),
        },
    );
    assert_eq!(pool.snapshot(), empty);
    assert_eq!(BUDGET.live.load(Relaxed), 0);
    assert_eq!(BUDGET.denied.load(Relaxed), case == "buffers");
    if let Some(error) = expected {
        assert_eq!(result, Err(error));
        std::process::exit(30 + generation as i32);
    }
    assert_eq!(result.unwrap(), "42");
    if container {
        println!("42");
    } else {
        emit([0, 12 + generation as u8, 1, 1, 1, 42]);
    }
}

pub(super) fn check_exit(role: &str, status: std::process::ExitStatus) {
    if let Some(i) = CASES.iter().position(|(name, _)| *name == role) {
        let expected = if CASES[i].1.is_some() {
            30 + i as i32
        } else {
            0
        };
        assert_eq!(status.code(), Some(expected), "{role}");
    }
}

pub(super) fn check(pool: &AdaptivePool, rt: &tokio::runtime::Runtime) {
    let empty = pool.snapshot();
    for (i, (role, error)) in CASES.into_iter().enumerate() {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut turn = Turn::new([0, 12 + i as u8, 1, 1, 1], deadline);
        let job = pool
            .try_start(0, 0, deadline.into(), || async {
                let (frame, ok) = turn.run(role, None);
                assert_eq!(frame.is_some(), error.is_none());
                Ok::<_, ()>(frame.and_then(|f| turn.accept(f, ok)))
            })
            .unwrap();
        assert_eq!(rt.block_on(job).unwrap(), error.is_none().then_some(42));
        assert!(turn.key.is_none());
        assert_eq!(pool.snapshot(), empty);
        println!("combined_fixture={role} rejection={error:?} released=all pool=restored");
    }
}
