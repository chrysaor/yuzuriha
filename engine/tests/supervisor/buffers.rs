//! Fixed scripts in a disposable isolate. No caller-supplied code.
use super::{Turn, emit};
use deno_core::{JsRuntime, RuntimeOptions, v8};
use std::time::{Duration, Instant};
use std::{
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
};
use yuzuriha::AdaptivePool;
use yuzuriha_engine::WORKER_HEAP_BYTES;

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

pub(super) fn child() {
    let rt = super::runtime();
    let _entered = rt.enter();
    // SAFETY: Both references are static, callbacks are thread-safe and
    // neither unwind nor call V8. This fixture uses the pinned non-sandbox build.
    let allocator = unsafe { v8::new_rust_allocator(&BUDGET, &CALLBACKS) };
    let params = v8::Isolate::create_params()
        .heap_limits(0, WORKER_HEAP_BYTES)
        .array_buffer_allocator(allocator);
    let mut js = JsRuntime::new(RuntimeOptions {
        create_params: Some(params),
        ..Default::default()
    });
    js.execute_script(
        "buffer-budget.js",
        r#"
        const mib = 1024 * 1024;
        const kept = [new Uint8Array(3 * mib), new Uint8Array(3 * mib)];
        function rejected(make) {
            try { make(); } catch (err) {
                if (err instanceof RangeError) return;
                throw err;
            }
            throw Error("allocation succeeded past budget");
        }
        rejected(() => new Uint8Array(3 * mib));
        rejected(() => new ArrayBuffer(8 * mib + 1));
        rejected(() => new ArrayBuffer(0, {maxByteLength: 8 * mib + 1}));
        if (kept[0].byteLength + kept[1].byteLength !== 6 * mib) throw Error("lost buffer");
    "#,
    )
    .unwrap();
    assert!(BUDGET.denied.load(Relaxed));
    assert!((6 * 1024 * 1024..=LIMIT).contains(&BUDGET.live.load(Relaxed)));
    drop(js);
    assert_eq!(BUDGET.live.load(Relaxed), 0);
    emit([0, 12, 1, 1, 1, 42]);
}

pub(super) fn check(pool: &AdaptivePool, rt: &tokio::runtime::Runtime) {
    let empty = pool.snapshot();
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut turn = Turn::new([0, 12, 1, 1, 1], deadline);
    let job = pool
        .try_start(0, 0, deadline.into(), || async {
            let (frame, ok) = turn.run("buffers", None);
            Ok::<_, ()>(frame.and_then(|f| turn.accept(f, ok)))
        })
        .unwrap();
    assert_eq!(rt.block_on(job).unwrap(), Some(42));
    assert_eq!(pool.snapshot(), empty);
    println!("buffer_fixture=limit_8MiB live_6MiB denied_3MiB released=all pool=restored");
}
