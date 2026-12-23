//! Disposable Firecracker experiment for the embedded, reviewed warm fixture.
//! Only the fixed protocol can supply data. No tool grants or caller modules.
use super::{Error, PreparedActor, Trust, ensure_owner, invoke, new_runtime, watchdog};
use std::{
    collections::VecDeque,
    marker::PhantomData,
    rc::Rc,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const WIDTH: usize = 4;

// Experimental headroom, not an allocator guarantee. Count even slots
// whose initialization hasn't touched their pages yet.
fn capacity(available_kib: u64) -> usize {
    const RESERVE: u64 = 96 * 1024;
    const SLOT: u64 = 64 * 1024;
    (available_kib.saturating_sub(RESERVE) / SLOT).min(WIDTH as u64) as usize
}

struct Background {
    max_starting: usize,
    remaining: usize,
    memory: Option<Box<dyn FnMut() -> Option<u64>>>,
}

impl Background {
    fn budget(&mut self) -> Result<(usize, Option<u64>), Error> {
        let Some(read) = &mut self.memory else {
            return Ok((WIDTH, None));
        };
        let available = read().ok_or(Error::Worker)?;
        let target = capacity(available);
        if target == 0 {
            return Err(Error::Worker);
        }
        Ok((target, Some(available)))
    }
}

type Job = (u64, Instant, watchdog::Guard);
type Worker = thread::JoinHandle<Result<(u64, Duration), Error>>;

struct Slot {
    send: Option<mpsc::Sender<Job>>,
    worker: Option<Worker>,
    ready: Option<mpsc::Receiver<()>>,
}

impl Slot {
    fn spawn(actor: PreparedActor) -> Result<Self, Error> {
        let (send, job) = mpsc::channel::<Job>();
        let (ready, wait) = mpsc::channel();
        let worker = thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| Error::Worker)?;
                rt.block_on(async {
                    let start = Instant::now();
                    let js = new_runtime(false, None)?;
                    let creation = start.elapsed();
                    ready.send(()).map_err(|_| Error::Worker)?;
                    // A single receive keeps the isolate on its original thread.
                    let (input, deadline, guard) = job.recv().map_err(|_| Error::Worker)?;
                    if Instant::now() >= deadline {
                        return Err(Error::Deadline);
                    }
                    let output = invoke(
                        js,
                        actor.0.into(),
                        &input.to_string(),
                        None,
                        deadline,
                        guard,
                    )
                    .await?;
                    let value = serde_json::from_str(&output).map_err(|_| Error::InvalidResult)?;
                    Ok((value, creation))
                })
            })
            .map_err(|_| Error::Worker)?;
        Ok(Self {
            send: Some(send),
            worker: Some(worker),
            ready: Some(wait),
        })
    }

    fn is_ready(&mut self) -> Result<bool, Error> {
        let Some(signal) = &self.ready else {
            return Ok(true);
        };
        match signal.try_recv() {
            Ok(()) => {
                self.ready = None;
                Ok(true)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(false),
            Err(mpsc::TryRecvError::Disconnected) => Err(Error::Worker),
        }
    }

    fn wait(&mut self, deadline: Option<Instant>) -> Result<(), Error> {
        if let Some(ready) = self.ready.take() {
            match deadline {
                None => ready.recv().map_err(|_| Error::Worker)?,
                Some(end) => ready
                    .recv_timeout(end.saturating_duration_since(Instant::now()))
                    .map_err(|err| match err {
                        mpsc::RecvTimeoutError::Timeout => Error::Deadline,
                        mpsc::RecvTimeoutError::Disconnected => Error::Worker,
                    })?,
            }
        }
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return Err(Error::Deadline);
        }
        Ok(())
    }

    fn consume(mut self, input: u64, deadline: Instant) -> Result<(u64, Duration), Error> {
        self.wait(Some(deadline))?;
        let (timer, guard) = watchdog::pair();
        self.send
            .take()
            .unwrap()
            .send((input, deadline, guard))
            .map_err(|_| Error::Worker)?;
        timer.supervise(deadline);
        let value = self
            .worker
            .take()
            .unwrap()
            .join()
            .map_err(|_| Error::Worker)??;
        if Instant::now() >= deadline {
            return Err(Error::Deadline);
        }
        Ok(value)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        // Disconnect before joining a worker still waiting for its only input.
        drop(self.send.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

// Completions may arrive out of order. Poll every starting slot without
// moving it in the FIFO. A signal arriving after the poll only defers work.
fn refill_count(slots: &mut VecDeque<Slot>, target: usize, limit: usize) -> Result<usize, Error> {
    let missing = target.saturating_sub(slots.len());
    if missing == 0 || limit == WIDTH {
        return Ok(missing);
    }
    let mut starting = 0;
    for slot in slots {
        if !slot.is_ready()? {
            starting += 1;
        }
    }
    Ok(missing.min(limit.saturating_sub(starting)))
}

/// One owner thread with at most four disposable slots, including pending starts.
pub struct Batch {
    actor: PreparedActor,
    width: usize,
    slots: VecDeque<Slot>,
    background: Option<Background>,
    budget: (usize, Option<u64>),
    failed: bool,
    owner: PhantomData<Rc<()>>,
}

impl Batch {
    /// Prepare the fixed reviewed module. Fill the initial stock before connection.
    pub fn new(prefill: bool) -> Result<Self, Error> {
        ensure_owner()?;
        let mut batch = Self {
            actor: PreparedActor::prepare(Trust::Reviewed, include_str!("../examples/warm.ts"))?,
            width: if prefill { WIDTH } else { 1 },
            slots: VecDeque::with_capacity(WIDTH),
            background: None,
            budget: (if prefill { WIDTH } else { 1 }, None),
            failed: false,
            owner: PhantomData,
        };
        if prefill {
            batch.fill(None)?;
        }
        Ok(batch)
    }

    /// Prefill once, then launch replacements after each worker joins.
    /// The optional trusted sampler reports guest MemAvailable in KiB.
    pub fn background(
        turns: usize,
        memory: Option<Box<dyn FnMut() -> Option<u64>>>,
    ) -> Result<Self, Error> {
        if turns == 0 {
            return Err(Error::InvalidInput);
        }
        let mut batch = Self::new(false)?;
        let mut policy = Background {
            max_starting: WIDTH,
            remaining: turns,
            memory,
        };
        batch.budget = policy.budget()?;
        batch.width = batch.budget.0.min(turns);
        batch.background = Some(policy);
        batch.fill(None)?;
        Ok(batch)
    }

    /// Allow only one unfinished replacement on the single-vCPU guest.
    pub fn serial(turns: usize) -> Result<Self, Error> {
        Self::limited(turns, 1)
    }

    /// Fixed four-slot stock with a separate limit on unfinished replacements.
    pub fn limited(turns: usize, max_starting: usize) -> Result<Self, Error> {
        if !(1..=WIDTH).contains(&max_starting) {
            return Err(Error::InvalidInput);
        }
        let mut batch = Self::background(turns, None)?;
        batch.background.as_mut().unwrap().max_starting = max_starting;
        Ok(batch)
    }

    /// Last dispatch target and guest headroom sample, before the session tail cap.
    pub fn budget(&self) -> (usize, Option<u64>) {
        self.budget
    }

    fn fill(&mut self, deadline: Option<Instant>) -> Result<(), Error> {
        for _ in 0..self.width {
            let mut slot = Slot::spawn(self.actor.clone())?;
            slot.wait(deadline)?;
            self.slots.push_back(slot);
        }
        Ok(())
    }

    fn replenish(&mut self, deadline: Instant) -> Result<(), Error> {
        let Some(policy) = &mut self.background else {
            return Ok(());
        };
        policy.remaining -= 1;
        if policy.remaining == 0 {
            return Ok(());
        }
        let target = policy.budget()?.0.min(policy.remaining);
        self.slots.truncate(target);
        let starts = refill_count(&mut self.slots, target, policy.max_starting)?;
        for _ in 0..starts {
            if Instant::now() >= deadline {
                return Err(Error::Deadline);
            }
            self.slots.push_back(Slot::spawn(self.actor.clone())?);
        }
        Ok(())
    }

    /// Consume one isolate, returning the doubled value and runtime construction time.
    /// A failed turn permanently closes the batch and joins all remaining workers.
    pub fn turn(&mut self, input: u64, deadline: Instant) -> Result<(u64, Duration), Error> {
        if self.failed {
            return Err(Error::Worker);
        }
        self.failed = true;
        let result = self.try_turn(input, deadline);
        // A refill error retires the batch without invalidating or retrying
        // an already completed turn.
        if result.is_err() || self.replenish(deadline).is_err() {
            self.slots.clear();
        } else {
            self.failed = false;
        }
        if result.is_ok() && Instant::now() >= deadline {
            self.failed = true;
            self.slots.clear();
            return Err(Error::Deadline);
        }
        result
    }

    fn try_turn(&mut self, input: u64, deadline: Instant) -> Result<(u64, Duration), Error> {
        if input >= 1 << 52 {
            return Err(Error::InvalidInput);
        }
        if Instant::now() >= deadline {
            return Err(Error::Deadline);
        }
        if let Some(policy) = &mut self.background {
            if policy.remaining == 0 {
                return Err(Error::Worker);
            }
            self.budget = policy.budget()?;
            self.slots.truncate(self.budget.0);
        } else if self.slots.is_empty() {
            self.fill(Some(deadline))?;
        }
        self.slots
            .pop_front()
            .ok_or(Error::Worker)?
            .consume(input, deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unfinished_slots_count_even_when_the_tail_finishes_first() {
        let pending = || {
            let (tx, rx) = mpsc::channel();
            (
                tx,
                Slot {
                    ready: Some(rx),
                    send: None,
                    worker: None,
                },
            )
        };
        let (first, a) = pending();
        let (second, b) = pending();
        let mut slots = VecDeque::from([a, b]);
        assert_eq!(refill_count(&mut slots, 4, 2), Ok(0));
        second.send(()).unwrap();
        assert_eq!(refill_count(&mut slots, 4, 2), Ok(1));
        assert!(!slots[0].is_ready().unwrap());
        assert!(slots[1].is_ready().unwrap());
        drop(first);
        assert_eq!(refill_count(&mut slots, 4, 2), Err(Error::Worker));
        slots.pop_front();
        assert_eq!(refill_count(&mut slots, 4, 2), Ok(2));
        assert_eq!(refill_count(&mut slots, 2, 2), Ok(1));
        assert_eq!(refill_count(&mut slots, 1, 2), Ok(0));
    }

    #[test]
    fn polling_preserves_readiness_and_detects_failed_construction() {
        let (tx, rx) = mpsc::channel();
        let mut slot = Slot {
            ready: Some(rx),
            send: None,
            worker: None,
        };
        assert_eq!(slot.is_ready(), Ok(false));
        tx.send(()).unwrap();
        drop(tx);
        assert_eq!(slot.is_ready(), Ok(true));
        slot.wait(Some(Instant::now() + Duration::from_secs(1)))
            .unwrap();
        let (tx, rx) = mpsc::channel();
        slot.ready = Some(rx);
        drop(tx);
        assert_eq!(slot.is_ready(), Err(Error::Worker));
    }
}
