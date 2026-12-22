//! Admission for the reviewed overlap experiment. The driver owns polling
//! order and must dispose nested V8 futures before resuming their parents.
use crate::{Error, JSON_LIMIT};
use deno_core::futures::future::{Either, select};
use std::{
    sync::{Arc, Weak},
    time::Instant,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use yuzuriha::{AdaptivePool, AdmissionError, Failure};

pub(super) struct Mailbox {
    actors: AdaptivePool,
    inputs: Arc<Semaphore>,
    replies: Arc<Semaphore>,
    stop: Arc<watch::Sender<bool>>,
}

// Live inside the admitted operation so unwinding signals shutdown before
// the scheduler releases the actor. Ordinary cancellation stays local.
struct RetireOnPanic(Weak<watch::Sender<bool>>);

impl RetireOnPanic {
    fn retire(&self) {
        if let Some(sender) = self.0.upgrade() {
            sender.send_replace(true);
        }
    }
}

impl Drop for RetireOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.retire();
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Reject {
    Closed,
    Input,
    Full,
    Admission(AdmissionError),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum TurnError {
    Shutdown,
    UnexpectedReply,
    Failed(Failure<Error>),
}

pub(super) struct Reply {
    text: Box<str>,
    _permit: OwnedSemaphorePermit,
}

impl Reply {
    pub(super) fn text(&self) -> &str {
        &self.text
    }
}

// One fixed tenant/actor per slot and one final result per turn. A fresh
// allocation cannot alias a previous turn while either endpoint exists.
struct Turn {
    generation: watch::Receiver<bool>,
    slot: usize,
    deadline: Instant,
}

struct Completion {
    turn: Arc<Turn>,
    reply: Reply,
}

struct Receipt(Option<Arc<Turn>>);

impl Receipt {
    fn accept(&mut self, completion: Completion, now: Instant) -> Result<Reply, TurnError> {
        let expected = self.0.as_ref().ok_or(TurnError::UnexpectedReply)?;
        if !Arc::ptr_eq(expected, &completion.turn) {
            return Err(TurnError::UnexpectedReply);
        }
        if expected.generation.has_changed().unwrap_or(true) {
            return Err(TurnError::Shutdown);
        }
        if expected.deadline <= now {
            return Err(TurnError::Failed(Failure::Deadline));
        }
        self.0.take();
        Ok(completion.reply)
    }
}

impl Mailbox {
    pub(super) fn new(actors: AdaptivePool, input_bytes: usize, replies: usize) -> Self {
        Self {
            actors,
            inputs: Arc::new(Semaphore::new(input_bytes)),
            replies: Arc::new(Semaphore::new(replies)),
            stop: Arc::new(watch::channel(false).0),
        }
    }

    pub(super) fn available(&self) -> (usize, usize) {
        (
            self.inputs.available_permits(),
            self.replies.available_permits(),
        )
    }

    pub(super) fn shutdown(&self) {
        self.stop.send_replace(true);
    }

    pub(super) fn submit<F, Fut>(
        &self,
        actor: usize,
        input: &str,
        deadline: Instant,
        work: F,
    ) -> Result<impl Future<Output = Result<Reply, TurnError>> + use<F, Fut>, Reject>
    where
        F: FnOnce(Box<str>) -> Fut,
        Fut: Future<Output = Result<String, Error>>,
    {
        let (mut receipt, job) = self.dispatch(actor, input, deadline, work)?;
        Ok(async move { receipt.accept(job.await?, Instant::now()) })
    }

    fn dispatch<F, Fut>(
        &self,
        actor: usize,
        input: &str,
        deadline: Instant,
        work: F,
    ) -> Result<
        (
            Receipt,
            impl Future<Output = Result<Completion, TurnError>> + use<F, Fut>,
        ),
        Reject,
    >
    where
        F: FnOnce(Box<str>) -> Fut,
        Fut: Future<Output = Result<String, Error>>,
    {
        let mut stop = self.stop.subscribe();
        if *stop.borrow_and_update() {
            return Err(Reject::Closed);
        }
        if deadline <= Instant::now() {
            return Err(Reject::Admission(AdmissionError::Expired));
        }
        if input.len() > JSON_LIMIT {
            return Err(Reject::Input);
        }
        let input_bytes = self
            .inputs
            .clone()
            .try_acquire_many_owned(input.len() as u32)
            .map_err(|_| Reject::Full)?;
        // Reserve one complete JSON_LIMIT-sized output before copying any
        // input. A stalled consumer can hold capacity but cannot grow it.
        let permit = self
            .replies
            .clone()
            .try_acquire_owned()
            .map_err(|_| Reject::Full)?;
        // Match the public runner even when the nested driver calls run directly.
        // Bound concurrent parsing before admitting work to the actor queue.
        if serde_json::from_str::<serde_json::Value>(input).is_err() {
            return Err(Reject::Input);
        }
        let data = Box::<str>::from(input);
        let retire = Arc::downgrade(&self.stop);
        let turn = Arc::new(Turn {
            generation: stop.clone(),
            slot: actor,
            deadline,
        });
        let receipt = Receipt(Some(turn.clone()));
        let job = self
            .actors
            .try_start(turn.slot, 0, deadline.into(), move || async move {
                let _input_bytes = input_bytes;
                let guard = RetireOnPanic(retire);
                let result = work(data).await;
                // Signal before releasing the actor reservation can promote a waiter.
                if matches!(
                    result,
                    Err(Error::Worker | Error::HeapLimit | Error::BufferLimit)
                ) {
                    guard.retire();
                }
                let result = result?;
                if result.len() > JSON_LIMIT {
                    return Err(Error::InvalidResult);
                }
                Ok(Reply {
                    text: result.into_boxed_str(),
                    _permit: permit,
                })
            })
            .map_err(Reject::Admission)?;
        Ok((receipt, async move {
            if stop.has_changed().unwrap_or(true) {
                return Err(TurnError::Shutdown);
            }
            let result = {
                let stopped = stop.changed();
                deno_core::futures::pin_mut!(stopped, job);
                match select(stopped, job).await {
                    Either::Left(_) => return Err(TurnError::Shutdown),
                    Either::Right((result, _)) => result,
                }
            };
            result
                .map(|reply| Completion { turn, reply })
                .map_err(TurnError::Failed)
        }))
    }
}

#[cfg(test)]
mod tests;
