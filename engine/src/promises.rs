//! Match the budget to the currently entered isolate. On a single thread
//! nested turns must unwind in reverse order before the parent resumes.
use crate::{Error, PROMISE_LIMIT};
use deno_core::v8;
use std::{
    cell::{Cell, RefCell},
    marker::PhantomData,
    rc::Rc,
};

struct Budget {
    count: Cell<usize>,
    handle: v8::IsolateHandle,
}

thread_local! {
    static BUDGET: RefCell<Option<Budget>> = const { RefCell::new(None) };
}

// Keep restoration on the owning thread without allocating per turn.
#[must_use]
pub(crate) struct Scope(Option<Budget>, PhantomData<Rc<()>>);

impl Drop for Scope {
    fn drop(&mut self) {
        BUDGET.replace(self.0.take());
    }
}

pub(crate) fn arm(isolate: &mut v8::Isolate) -> Result<Scope, Error> {
    let budget = Budget {
        count: Cell::new(0),
        handle: isolate.thread_safe_handle(),
    };
    let outer = BUDGET.with(|slot| {
        let mut slot = slot.try_borrow_mut().map_err(|_| Error::Worker)?;
        Ok::<_, Error>(Scope(slot.replace(budget), PhantomData))
    })?;
    isolate.set_promise_hook(on_promise);
    Ok(outer)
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
        if let Ok(active) = slot.try_borrow()
            && let Some(budget) = active.as_ref()
            && first_excess(&budget.count)
        {
            budget.handle.terminate_execution();
        }
    });
}

pub(crate) fn exceeded() -> bool {
    BUDGET.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|b| b.count.get() > PROMISE_LIMIT)
    })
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
