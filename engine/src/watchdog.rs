//! The synchronous owner already waits for the worker, so use that thread
//! for the wall timer. Each fresh isolate has a private, single-use channel.
use deno_core::v8::IsolateHandle;
use std::{
    sync::mpsc::{self, RecvTimeoutError},
    time::Instant,
};

pub(crate) struct Watchdog(mpsc::Receiver<IsolateHandle>);
pub(crate) struct Guard(mpsc::Sender<IsolateHandle>);

pub(crate) fn pair() -> (Watchdog, Guard) {
    let (tx, rx) = mpsc::channel();
    (Watchdog(rx), Guard(tx))
}

impl Guard {
    pub(crate) fn arm(&self, handle: IsolateHandle) -> Result<(), crate::Error> {
        self.0.send(handle).map_err(|_| crate::Error::Worker)
    }
}

impl Watchdog {
    pub(crate) fn supervise(self, deadline: Instant) {
        // Before this message only trusted compiler and runtime setup run.
        // A setup failure drops the sender without arming the watchdog.
        let Ok(handle) = self.0.recv() else { return };
        // The sender is dropped on completion, error or unwind. No other
        // invocation can receive an interrupt through this handle.
        let budget = deadline.saturating_duration_since(Instant::now());
        if matches!(self.0.recv_timeout(budget), Err(RecvTimeoutError::Timeout)) {
            handle.terminate_execution();
        }
    }
}
