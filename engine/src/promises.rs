//! Each worker thread owns exactly one fresh isolate for one invocation.
use crate::{Error, PROMISE_LIMIT};
use deno_core::v8;
use std::cell::{Cell, OnceCell};

struct Budget {
    count: Cell<usize>,
    handle: v8::IsolateHandle,
}

thread_local! {
    static BUDGET: OnceCell<Budget> = const { OnceCell::new() };
}

pub(crate) fn arm(isolate: &mut v8::Isolate) -> Result<(), Error> {
    BUDGET.with(|slot| {
        slot.set(Budget {
            count: Cell::new(0),
            handle: isolate.thread_safe_handle(),
        })
        .map_err(|_| Error::Worker)
    })?;
    isolate.set_promise_hook(on_promise);
    Ok(())
}

// Do not enter JS, allocate, borrow mutably or panic in this V8 callback.
extern "C" fn on_promise(
    kind: v8::PromiseHookType,
    _: v8::Local<v8::Promise>,
    _: v8::Local<v8::Value>,
) {
    if kind != v8::PromiseHookType::Init {
        return;
    }
    let _ = BUDGET.try_with(|slot| {
        if let Some(budget) = slot.get()
            && first_excess(&budget.count)
        {
            budget.handle.terminate_execution();
        }
    });
}

pub(crate) fn exceeded() -> bool {
    BUDGET.with(|slot| slot.get().is_some_and(|b| b.count.get() > PROMISE_LIMIT))
}

// Latch the first overrun even if the engine produces additional events
// before the termination request takes effect.
fn first_excess(count: &Cell<usize>) -> bool {
    let previous = count.get();
    if previous <= PROMISE_LIMIT {
        count.set(previous + 1);
    }
    previous == PROMISE_LIMIT
}

#[test]
fn interrupt_once_on_the_first_excess_initialization() {
    let count = Cell::new(0);
    for _ in 0..PROMISE_LIMIT {
        assert!(!first_excess(&count));
    }
    assert_eq!(count.get(), PROMISE_LIMIT);
    assert!(first_excess(&count));
    assert!(!first_excess(&count));
    assert_eq!(count.get(), PROMISE_LIMIT + 1);
}
