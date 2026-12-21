//! Experimental synchronous V8 runner for reviewed, terminating fixtures only.
//! Never accept arbitrary uploads. No watchdog, heap limit or OS sandbox.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod lookup;
use deno_core::{Extension, JsRuntime, ModuleSpecifier, RuntimeOptions, v8};
pub use lookup::Lookup;
use std::{fmt, sync::OnceLock, thread};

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

/// Prepare and run one reviewed actor in a fresh runtime. Pass only JSON data.
///
/// Call synchronously from the same parent thread for the life of the process.
/// This joins an OS thread and must not run on a Tokio worker. Synchronous JS
/// can block forever. The caller owns trust, CPU and memory policy.
pub fn execute(trust: Trust, source: &str, input: &str) -> Result<String, Error> {
    execute_inner(trust, source, input, None)
}

/// Execute a reviewed fixture with one host-selected asynchronous lookup.
/// This has the same owner-thread and trust requirements as [`execute`].
pub fn execute_with_lookup(
    trust: Trust,
    source: &str,
    input: &str,
    lookup: Lookup,
) -> Result<String, Error> {
    execute_inner(trust, source, input, Some(lookup))
}

fn execute_inner(
    trust: Trust,
    source: &str,
    input: &str,
    lookup: Option<Lookup>,
) -> Result<String, Error> {
    if trust != Trust::Reviewed {
        return Err(Error::UnsupportedTrust);
    }
    if input.len() > JSON_LIMIT || serde_json::from_str::<serde_json::Value>(input).is_err() {
        return Err(Error::InvalidInput);
    }
    let module =
        yuzuriha_typescript::prepare(source, Default::default()).map_err(Error::Prepare)?;
    static OWNER: OnceLock<thread::ThreadId> = OnceLock::new();
    let here = thread::current().id();
    if *OWNER.get_or_init(|| {
        JsRuntime::init_platform(None);
        here
    }) != here
    {
        return Err(Error::WrongOwner);
    }
    thread::scope(|scope| {
        thread::Builder::new()
            .name("yuzuriha-v8".into())
            .stack_size(8 * 1024 * 1024)
            .spawn_scoped(scope, move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| Error::Worker)?;
                runtime.block_on(run(module, input, lookup))
            })
            .map_err(|_| Error::Worker)?
            .join()
            .map_err(|_| Error::Worker)?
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

async fn run(module: String, input: &str, lookup: Option<Lookup>) -> Result<String, Error> {
    let filter = Extension {
        name: "yuzuriha_fixture",
        middleware_fn: Some(Box::new(|op| match op.name {
            "op_print" | "op_panic" => op.disable(),
            _ => op,
        })),
        ..Default::default()
    };
    let mut extensions = vec![filter];
    if lookup.is_some() {
        extensions.push(lookup::lookup_bridge::init());
    }
    let mut js = JsRuntime::try_new(RuntimeOptions {
        extensions,
        ..Default::default()
    })
    .map_err(|_| Error::Worker)?;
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
}
