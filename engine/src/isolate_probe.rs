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
type Job = (u64, Instant, watchdog::Guard);
type Worker = thread::JoinHandle<Result<u64, Error>>;

struct Slot {
    send: Option<mpsc::Sender<Job>>,
    worker: Option<Worker>,
    creation: Duration,
}

impl Slot {
    fn start(actor: PreparedActor) -> Result<Self, Error> {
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
                    ready.send(start.elapsed()).map_err(|_| Error::Worker)?;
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
                    serde_json::from_str(&output).map_err(|_| Error::InvalidResult)
                })
            })
            .map_err(|_| Error::Worker)?;
        let Ok(creation) = wait.recv() else {
            let _ = worker.join();
            return Err(Error::Worker);
        };
        Ok(Self {
            send: Some(send),
            worker: Some(worker),
            creation,
        })
    }

    fn consume(mut self, input: u64, deadline: Instant) -> Result<(u64, Duration), Error> {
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
        Ok((value, self.creation))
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

/// One owner thread, with either on-demand creation or four disposable slots.
pub struct Batch {
    actor: PreparedActor,
    width: usize,
    slots: VecDeque<Slot>,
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
            failed: false,
            owner: PhantomData,
        };
        if prefill {
            batch.fill(None)?;
        }
        Ok(batch)
    }

    fn fill(&mut self, deadline: Option<Instant>) -> Result<(), Error> {
        for _ in 0..self.width {
            self.slots.push_back(Slot::start(self.actor.clone())?);
            if deadline.is_some_and(|end| Instant::now() >= end) {
                return Err(Error::Deadline);
            }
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
        if result.is_err() {
            self.slots.clear();
        } else {
            self.failed = false;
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
        if self.slots.is_empty() {
            self.fill(Some(deadline))?;
        }
        self.slots.pop_front().unwrap().consume(input, deadline)
    }
}
