//! Experimental synchronous V8 runner for reviewed, terminating fixtures only.
//! Never accept arbitrary uploads. No hard CPU or heap limit or OS sandbox.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(feature = "isolate-probe")]
pub mod isolate_probe;
mod lookup;
mod promises;
mod watchdog;
use deno_core::{Extension, JsRuntime, ModuleSpecifier, RuntimeOptions, v8};
pub use lookup::Lookup;
use std::time::{Duration, Instant};
use std::{cell::Cell, rc::Rc};
use std::{
    fmt,
    sync::{Arc, OnceLock},
    thread,
};

/// Requested V8 heap size for the disposable worker experiment.
pub const WORKER_HEAP_BYTES: usize = 32 * 1024 * 1024;
const TEARDOWN_BYTES: usize = 8 * 1024 * 1024;

/// Maximum cumulative V8 promise initializations during invocation, including host glue.
pub const PROMISE_LIMIT: usize = 4096;

/// Maximum UTF-8 bytes in either the input or serialized output.
pub const JSON_LIMIT: usize = 64 * 1024;

/// Determined by the host, never by a script or remote request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Trust {
    /// No untrusted mode is supported.
    #[default]
    Untrusted,
    /// A maintainer has reviewed this local fixture and its termination.
    Reviewed,
}

/// Redacted error categories. No source, exception text or payload is returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The requested execution mode is unavailable.
    UnsupportedTrust,
    /// Input is too large or invalid JSON.
    InvalidInput,
    /// The TypeScript preparation step failed.
    Prepare(yuzuriha_typescript::Error),
    /// Calls must originate on the thread that initialized the platform.
    WrongOwner,
    /// A worker or engine could not start or terminated unexpectedly.
    Worker,
    /// The wall deadline expired before a result was accepted.
    Deadline,
    /// The invocation exceeded its cumulative promise budget.
    PromiseLimit,
    /// V8 reported heap pressure in a disposable worker.
    HeapLimit,
    /// The disposable worker denied a backing-store allocation.
    BufferLimit,
    /// Module evaluation failed.
    Module,
    /// The promise rejected or could not make progress.
    Execution,
    /// The return value has no JSON representation or exceeds the byte limit.
    InvalidResult,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "actor execution failed ({self:?})")
    }
}
impl std::error::Error for Error {}

fn transform(source: &str) -> Result<String, Error> {
    yuzuriha_typescript::prepare(source, Default::default()).map_err(Error::Prepare)
}

/// An immutable, validated module for repeated reviewed turns.
///
/// Only generated JavaScript is shared. Each call creates its own thread,
/// isolate, globals, deadline and optional grant. The host must bound the
/// number of retained modules and authorize every invocation.
#[derive(Clone)]
pub struct PreparedActor(Arc<str>);

impl PreparedActor {
    /// Validate and transform reviewed TypeScript once, without starting V8.
    pub fn prepare(trust: Trust, source: &str) -> Result<Self, Error> {
        if trust != Trust::Reviewed {
            return Err(Error::UnsupportedTrust);
        }
        Ok(Self(transform(source)?.into()))
    }

    /// Invoke under the same trust and owner rules as [`execute_until`].
    /// The registration cost is outside this turn's deadline.
    pub fn execute_until(
        &self,
        trust: Trust,
        input: &str,
        lookup: Option<Lookup>,
        deadline: Instant,
    ) -> Result<String, Error> {
        dispatch(
            trust,
            || Ok(self.0.clone()),
            input,
            lookup,
            deadline,
            Policy::Default,
        )
    }

    /// Use the [disposable worker heap guard](execute_with_heap_guard).
    /// Call only inside an externally supervised child process.
    pub fn execute_with_heap_guard(
        &self,
        trust: Trust,
        input: &str,
        lookup: Option<Lookup>,
        deadline: Instant,
    ) -> Result<String, Error> {
        dispatch(
            trust,
            || Ok(self.0.clone()),
            input,
            lookup,
            deadline,
            Policy::Heap,
        )
    }
}

/// Prepare and run one reviewed actor in a fresh runtime. Pass only JSON data.
///
/// Call synchronously from the same parent thread for the life of the process.
/// This joins an OS thread and must not run on a Tokio worker. The default
/// wall budget is five seconds. The caller owns trust, CPU and memory policy.
pub fn execute(trust: Trust, source: &str, input: &str) -> Result<String, Error> {
    execute_until(
        trust,
        source,
        input,
        None,
        Instant::now() + Duration::from_secs(5),
    )
}

/// Execute a reviewed fixture with one host-selected asynchronous lookup.
/// This has the same owner-thread and trust requirements as [`execute`].
pub fn execute_with_lookup(
    trust: Trust,
    source: &str,
    input: &str,
    lookup: Lookup,
) -> Result<String, Error> {
    execute_until(
        trust,
        source,
        input,
        Some(lookup),
        Instant::now() + Duration::from_secs(5),
    )
}

/// Run one reviewed invocation with a shared wall deadline.
///
/// The watchdog can interrupt JavaScript. Compilation and blocking Rust
/// code are not preemptible. Never rely on this as an OS resource limit.
pub fn execute_until(
    trust: Trust,
    source: &str,
    input: &str,
    lookup: Option<Lookup>,
    deadline: Instant,
) -> Result<String, Error> {
    dispatch(
        trust,
        || transform(source),
        input,
        lookup,
        deadline,
        Policy::Default,
    )
}

/// Run a reviewed turn with a V8 heap guard in a disposable process.
///
/// The caller must already be in a dedicated child process and supervise
/// it externally. This function does not spawn a process. V8 may abort the
/// process on allocation failure even with the near-limit callback.
/// Discard the worker after pressure. External buffers, compiler memory
/// and total process memory are outside this guard. See [`execute_until`].
pub fn execute_with_heap_guard(
    trust: Trust,
    source: &str,
    input: &str,
    lookup: Option<Lookup>,
    deadline: Instant,
) -> Result<String, Error> {
    dispatch(
        trust,
        || transform(source),
        input,
        lookup,
        deadline,
        Policy::Heap,
    )
}

/// Host callbacks for one disposable worker. Never share the denial flag
/// across turns. The allocator and its accounting must outlive all stores.
pub struct WorkerBuffers {
    /// Construct the allocator on the isolate thread after trust checks.
    pub create: fn() -> v8::UniqueRef<v8::Allocator>,
    /// Report any denied allocation, including errors caught by the actor.
    pub denied: fn() -> bool,
}

enum Policy {
    Default,
    Heap,
    Buffered(WorkerBuffers),
}

/// Run a reviewed actor with the [heap guard](execute_with_heap_guard)
/// and a host-supplied buffer allocator. Use only in a supervised, single-use
/// process. The host must also bound memory outside the allocator.
pub fn execute_with_buffer_guard(
    trust: Trust,
    source: &str,
    input: &str,
    lookup: Option<Lookup>,
    deadline: Instant,
    buffers: WorkerBuffers,
) -> Result<String, Error> {
    dispatch(
        trust,
        || transform(source),
        input,
        lookup,
        deadline,
        Policy::Buffered(buffers),
    )
}

struct HeapGuard {
    pressure: Rc<Cell<bool>>,
    allocator: Option<fn() -> v8::UniqueRef<v8::Allocator>>,
}

fn ensure_owner() -> Result<(), Error> {
    static OWNER: OnceLock<thread::ThreadId> = OnceLock::new();
    let here = thread::current().id();
    if *OWNER.get_or_init(|| {
        JsRuntime::init_platform(None);
        here
    }) != here
    {
        return Err(Error::WrongOwner);
    }
    Ok(())
}

fn dispatch<M: Into<deno_core::ModuleCodeString> + Send>(
    trust: Trust,
    module: impl FnOnce() -> Result<M, Error>,
    input: &str,
    mut lookup: Option<Lookup>,
    deadline: Instant,
    policy: Policy,
) -> Result<String, Error> {
    if trust != Trust::Reviewed {
        return Err(Error::UnsupportedTrust);
    }
    if Instant::now() >= deadline {
        return Err(Error::Deadline);
    }
    if let Some(grant) = &mut lookup {
        grant.clamp(deadline.into());
    }
    if input.len() > JSON_LIMIT || serde_json::from_str::<serde_json::Value>(input).is_err() {
        return Err(Error::InvalidInput);
    }
    let module = module()?;
    if Instant::now() >= deadline {
        return Err(Error::Deadline);
    }
    ensure_owner()?;
    thread::scope(|scope| {
        let (watchdog, guard) = watchdog::pair();
        let worker = thread::Builder::new()
            .name("yuzuriha-v8".into())
            .stack_size(8 * 1024 * 1024)
            .spawn_scoped(scope, move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| Error::Worker)?;
                if Instant::now() >= deadline {
                    return Err(Error::Deadline);
                }
                let heap = match &policy {
                    Policy::Default => None,
                    Policy::Heap => Some(HeapGuard {
                        pressure: Rc::default(),
                        allocator: None,
                    }),
                    Policy::Buffered(buffers) => Some(HeapGuard {
                        pressure: Rc::default(),
                        allocator: Some(buffers.create),
                    }),
                };
                let result = runtime.block_on(run(
                    module.into(),
                    input,
                    lookup,
                    deadline,
                    guard,
                    heap.as_ref(),
                ));
                if let Policy::Buffered(buffers) = policy
                    && (buffers.denied)()
                {
                    return Err(Error::BufferLimit);
                }
                if heap.is_some_and(|guard| guard.pressure.get()) {
                    return Err(Error::HeapLimit);
                }
                result
            })
            .map_err(|_| Error::Worker)?;
        watchdog.supervise(deadline);
        let result = worker.join().map_err(|_| Error::Worker)?;
        if Instant::now() >= deadline {
            Err(Error::Deadline)
        } else {
            result
        }
    })
}

// Host text is constant. Neither the actor nor input is interpolated here.
// Capture JSON functions before calling the actor.
const INVOKE: &str = r#"(async (entry, json) => {
    const {parse, stringify} = JSON;
    const ctx = {input: parse(json)};
    const lookup = Deno.core.ops.op_yuzuriha_lookup;
    if (lookup) ctx.tools = Object.freeze({lookup: async id => lookup(id)});
    const value = await entry(ctx);
    try { return stringify(value); } catch { return undefined; }
})"#;

async fn run(
    module: deno_core::ModuleCodeString,
    input: &str,
    lookup: Option<Lookup>,
    deadline: Instant,
    guard: watchdog::Guard,
    heap: Option<&HeapGuard>,
) -> Result<String, Error> {
    let js = new_runtime(lookup.is_some(), heap)?;
    invoke(js, module, input, lookup, deadline, guard).await
}

fn new_runtime(with_lookup: bool, heap: Option<&HeapGuard>) -> Result<JsRuntime, Error> {
    let filter = Extension {
        name: "yuzuriha_fixture",
        middleware_fn: Some(Box::new(|op| match op.name {
            "op_print" | "op_panic" => op.disable(),
            _ => op,
        })),
        ..Default::default()
    };
    let mut extensions = vec![filter];
    if with_lookup {
        extensions.push(lookup::lookup_bridge::init());
    }
    let mut js = JsRuntime::try_new(RuntimeOptions {
        extensions,
        create_params: heap.map(|config| {
            let params = v8::Isolate::create_params().heap_limits(0, WORKER_HEAP_BYTES);
            match config.allocator {
                Some(create) => params.array_buffer_allocator(create()),
                None => params,
            }
        }),
        ..Default::default()
    })
    .map_err(|_| Error::Worker)?;
    if let Some(config) = heap {
        let flag = config.pressure.clone();
        let handle = js.v8_isolate().thread_safe_handle();
        js.add_near_heap_limit_callback(move |current, _| {
            // One bounded allowance for termination, never compound it.
            if flag.replace(true) {
                return current;
            }
            handle.terminate_execution();
            current.saturating_add(TEARDOWN_BYTES)
        });
    }
    Ok(js)
}

async fn invoke(
    runtime: JsRuntime,
    module: deno_core::ModuleCodeString,
    input: &str,
    lookup: Option<Lookup>,
    deadline: Instant,
    guard: watchdog::Guard,
) -> Result<String, Error> {
    // Declare the scope before the runtime so the isolate is disposed
    // before restoring an outer turn's hook, even on cancellation.
    let _promise_scope;
    let mut js = runtime;
    if let Some(lookup) = lookup {
        js.op_state().borrow_mut().put(lookup);
    }
    let url = ModuleSpecifier::parse("file:///actor.mjs").map_err(|_| Error::Module)?;
    let id = js
        .load_main_es_module_from_code(&url, module)
        .await
        .map_err(|_| Error::Module)?;
    let evaluation = js.mod_evaluate(id);
    js.run_event_loop(Default::default())
        .await
        .map_err(|_| Error::Module)?;
    evaluation.await.map_err(|_| Error::Module)?;
    let ns = js.get_module_namespace(id).map_err(|_| Error::Module)?;
    let wrapper = js
        .execute_script("invoke.js", INVOKE)
        .map_err(|_| Error::Module)?;
    let (invoke, args) = {
        deno_core::scope!(scope, js);
        let ns = v8::Local::new(scope, ns);
        let key = v8::String::new(scope, "default").ok_or(Error::Module)?;
        let entry = ns
            .get(scope, key.into())
            .filter(|v| v.is_function())
            .ok_or(Error::Module)?;
        let f = v8::Local::<v8::Function>::try_from(v8::Local::new(scope, wrapper))
            .map_err(|_| Error::Module)?;
        let data: v8::Local<v8::Value> = v8::String::new(scope, input)
            .ok_or(Error::InvalidInput)?
            .into();
        (
            v8::Global::new(scope, f),
            [v8::Global::new(scope, entry), v8::Global::new(scope, data)],
        )
    };
    if Instant::now() >= deadline {
        return Err(Error::Deadline);
    }
    _promise_scope = promises::arm(js.v8_isolate())?;
    guard.arm(js.v8_isolate().thread_safe_handle())?;
    let outcome = tokio::time::timeout_at(deadline.into(), async {
        if Instant::now() >= deadline {
            return Err(Error::Deadline);
        }
        let call = js.call_with_args(&invoke, &args);
        let value = js
            .with_event_loop_promise(call, Default::default())
            .await
            .map_err(|_| Error::Execution)?;
        deno_core::scope!(scope, js);
        let text = v8::Local::<v8::String>::try_from(v8::Local::new(scope, value))
            .map_err(|_| Error::InvalidResult)?;
        if text.utf8_length(scope) > JSON_LIMIT {
            return Err(Error::InvalidResult);
        }
        Ok(text.to_rust_string_lossy(scope))
    })
    .await;
    drop(guard);
    if Instant::now() >= deadline {
        return Err(Error::Deadline);
    }
    if promises::exceeded() {
        return Err(Error::PromiseLimit);
    }
    outcome.map_err(|_| Error::Deadline)?
}

#[cfg(test)]
mod overlap;
