//! Private to this fixture. No source, input strings or tools from the network.
use deno_core::{Extension, JsRuntime, ModuleSpecifier, RuntimeOptions, v8};
use std::{
    cell::Cell,
    sync::{Arc, Condvar, Mutex},
    thread,
    time::Instant,
};

thread_local! {
    static BALANCE: Cell<i64> = const {Cell::new(0)};
}

// A diagnostic for the reviewed pure function, not a general async resource census.
extern "C" fn observe(
    kind: v8::PromiseHookType,
    _: v8::Local<v8::Promise>,
    _: v8::Local<v8::Value>,
) {
    let _ = BALANCE.try_with(|n| match kind {
        v8::PromiseHookType::Init => n.set(n.get().saturating_add(1)),
        v8::PromiseHookType::Resolve => n.set(n.get().saturating_sub(1)),
        _ => {}
    });
}

#[derive(Default)]
struct Timer {
    armed: Option<(Instant, v8::IsolateHandle)>,
    fired: bool,
    stop: bool,
}

pub struct Watch {
    shared: Arc<(Mutex<Timer>, Condvar)>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Watch {
    pub fn new() -> Self {
        let shared = Arc::new((Mutex::new(Timer::default()), Condvar::new()));
        let timer = shared.clone();
        let thread = thread::spawn(move || {
            let (lock, wake) = &*timer;
            let mut state = lock.lock().unwrap();
            while !state.stop {
                if let Some((deadline, handle)) = &state.armed {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        // Serialize termination with disarm so no old timer can
                        // interrupt the next turn, even in the same isolate.
                        handle.terminate_execution();
                        state.fired = true;
                        state.armed = None;
                    } else {
                        state = wake.wait_timeout(state, remaining).unwrap().0;
                    }
                } else {
                    state = wake.wait(state).unwrap();
                }
            }
        });
        Self {
            shared,
            thread: Some(thread),
        }
    }
    fn arm(&self, deadline: Instant, handle: v8::IsolateHandle) {
        let (lock, wake) = &*self.shared;
        let mut state = lock.lock().unwrap();
        assert!(state.armed.is_none());
        state.fired = false;
        state.armed = Some((deadline, handle));
        wake.notify_one();
    }
    fn finish(&self) -> bool {
        let mut state = self.shared.0.lock().unwrap();
        state.armed = None;
        state.fired
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        lock.lock().unwrap().stop = true;
        wake.notify_one();
        self.thread.take().unwrap().join().unwrap();
    }
}

pub struct Instance {
    // Drop handles before disposing their isolate.
    invoke: v8::Global<v8::Function>,
    entry: v8::Global<v8::Value>,
    js: JsRuntime,
    pub turns: usize,
}

impl Instance {
    pub async fn new(module: &str) -> Self {
        let filter = Extension {
            name: "reviewed_compute",
            middleware_fn: Some(Box::new(|op| match op.name {
                "op_print" | "op_panic" => op.disable(),
                _ => op,
            })),
            ..Default::default()
        };
        let mut js = JsRuntime::new(RuntimeOptions {
            extensions: vec![filter],
            create_params: Some(
                v8::Isolate::create_params().heap_limits(0, yuzuriha_engine::WORKER_HEAP_BYTES),
            ),
            ..Default::default()
        });
        let url = ModuleSpecifier::parse("file:///compute.mjs").unwrap();
        let id = js
            .load_main_es_module_from_code(&url, module.to_owned())
            .await
            .unwrap();
        let evaluation = js.mod_evaluate(id);
        js.run_event_loop(Default::default()).await.unwrap();
        evaluation.await.unwrap();
        let ns = js.get_module_namespace(id).unwrap();
        let wrapper = js
            .execute_script(
                "reviewed.js",
                "(async (fn, json) => JSON.stringify(await fn({input:JSON.parse(json)})))",
            )
            .unwrap();
        let (invoke, entry) = {
            deno_core::scope!(scope, js);
            let ns = v8::Local::new(scope, ns);
            let key = v8::String::new(scope, "default").unwrap();
            let entry = ns.get(scope, key.into()).unwrap();
            let f = v8::Local::<v8::Function>::try_from(v8::Local::new(scope, wrapper)).unwrap();
            (v8::Global::new(scope, f), v8::Global::new(scope, entry))
        };
        js.v8_isolate().set_promise_hook(observe);
        Self {
            invoke,
            entry,
            js,
            turns: 0,
        }
    }

    pub fn heap(&mut self) -> usize {
        self.js.v8_isolate().get_heap_statistics().used_heap_size()
    }

    async fn run(&mut self, value: u32) -> Option<u32> {
        let js = &mut self.js;
        let args = {
            deno_core::scope!(scope, js);
            let data: v8::Local<v8::Value> = v8::String::new(scope, &format!("[{value}]"))?.into();
            [self.entry.clone(), v8::Global::new(scope, data)]
        };
        let call = js.call_with_args(&self.invoke, &args);
        let result = js
            .with_event_loop_promise(call, Default::default())
            .await
            .ok()?;
        js.run_event_loop(Default::default()).await.ok()?;
        js.v8_isolate().perform_microtask_checkpoint();
        deno_core::scope!(scope, js);
        let text = v8::Local::<v8::String>::try_from(v8::Local::new(scope, result)).ok()?;
        if text.utf8_length(scope) > 32 {
            return None;
        }
        let [n]: [u32; 1] = serde_json::from_str(&text.to_rust_string_lossy(scope)).ok()?;
        Some(n)
    }

    pub async fn turn(&mut self, watch: &Watch, value: u32, deadline: Instant) -> Option<u32> {
        if Instant::now() >= deadline {
            return None;
        }
        self.turns += 1;
        BALANCE.set(0);
        watch.arm(deadline, self.js.v8_isolate().thread_safe_handle());
        let result = tokio::time::timeout_at(deadline.into(), self.run(value)).await;
        if watch.finish() || Instant::now() >= deadline || BALANCE.get() != 0 {
            return None;
        }
        result.ok().flatten()
    }
}
