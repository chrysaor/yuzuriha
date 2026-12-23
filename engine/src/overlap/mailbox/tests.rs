use super::*;
use std::{
    future::{pending, ready},
    time::Duration,
};
use yuzuriha::Tenant;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn queued() -> AdaptivePool {
    let config = Tenant {
        base: 1,
        max: 1,
        weight: 1,
        queue: 1,
        routes: vec![1],
    };
    AdaptivePool::new(1, vec![1], vec![config]).unwrap()
}

fn echo(input: Box<str>) -> impl Future<Output = Result<String, Error>> {
    ready(Ok(input.into_string()))
}

#[test]
fn retained_reply_applies_backpressure_before_dispatch() {
    runtime().block_on(async {
        let pool = super::super::pool();
        let mailbox = Mailbox::new(pool.clone(), JSON_LIMIT, 1);
        let at = deadline();
        let reply = mailbox.submit(0, "42", at, echo).unwrap().await.unwrap();
        assert_eq!(reply.text(), "42");
        assert_eq!(pool.snapshot().active, 0);
        assert_eq!(mailbox.inputs.available_permits(), JSON_LIMIT);
        assert_eq!(mailbox.submit(1, "41", at, echo).err(), Some(Reject::Full));
        drop(reply);
        assert!(mailbox.submit(1, "41", at, echo).is_ok());
    });
}

#[test]
fn input_bytes_and_actor_admission_roll_back_together() {
    let pool = queued();
    let empty = pool.snapshot();
    let mailbox = Mailbox::new(pool.clone(), 6, 3);
    let submit = |text: &str| mailbox.submit(0, text, deadline(), echo);
    let first = submit("\"é\"").unwrap();
    assert_eq!(mailbox.inputs.available_permits(), 2);
    assert_eq!(submit("123").err(), Some(Reject::Full));
    let waiting = submit("2").unwrap();
    assert_eq!(
        submit("3").err(),
        Some(Reject::Admission(AdmissionError::QueueFull))
    );
    assert_eq!(mailbox.inputs.available_permits(), 1);
    assert_eq!(mailbox.replies.available_permits(), 1);
    drop(waiting);
    assert_eq!(pool.snapshot().queued, [0]);
    let promoted = submit("23").unwrap();
    drop(first);
    assert_eq!(pool.snapshot().active, 1);
    assert_eq!(pool.snapshot().queued, [0]);
    drop(promoted);
    assert_eq!(mailbox.inputs.available_permits(), 6);
    assert_eq!(mailbox.replies.available_permits(), 3);
    assert_eq!(pool.snapshot(), empty);
}

#[test]
fn shutdown_wakes_a_held_turn_and_skips_promoted_work() {
    runtime().block_on(async {
        let pool = queued();
        let empty = pool.snapshot();
        let mailbox = Mailbox::new(pool.clone(), 2, 2);
        let mut active = Box::pin(mailbox.submit(0, "1", deadline(), |_| pending()).unwrap());
        assert!(deno_core::futures::poll!(&mut active).is_pending());
        let waiting = mailbox
            .submit(
                0,
                "2",
                deadline(),
                |_| -> std::future::Ready<Result<String, Error>> {
                    panic!("shutdown dispatched a queued turn")
                },
            )
            .unwrap();
        mailbox.shutdown();
        assert_eq!(
            mailbox.submit(0, "3", deadline(), echo).err(),
            Some(Reject::Closed)
        );
        assert_eq!(active.await.err(), Some(TurnError::Shutdown));
        assert_eq!(pool.snapshot().queued, [0]);
        assert_eq!(waiting.await.err(), Some(TurnError::Shutdown));
        assert_eq!(pool.snapshot(), empty);
        assert_eq!(mailbox.inputs.available_permits(), 2);
        assert_eq!(mailbox.replies.available_permits(), 2);
    });
}

#[test]
fn boundary_and_failure_do_not_leak_bytes() {
    runtime().block_on(async {
        let mailbox = Mailbox::new(queued(), JSON_LIMIT, 1);
        let at = deadline();
        let exact = format!("\"{}\"", "x".repeat(JSON_LIMIT - 2));
        assert_eq!(
            mailbox
                .submit(0, &exact, at, echo)
                .unwrap()
                .await
                .unwrap()
                .text(),
            exact
        );
        assert_eq!(
            mailbox
                .submit(0, &"x".repeat(JSON_LIMIT + 1), at, echo)
                .err(),
            Some(Reject::Input)
        );
        let result = mailbox
            .submit(0, "1", at, |_| ready(Ok("x".repeat(JSON_LIMIT + 1))))
            .unwrap()
            .await;
        assert_eq!(
            result.err(),
            Some(TurnError::Failed(Failure::Upstream(Error::InvalidResult)))
        );
        assert_eq!(mailbox.inputs.available_permits(), JSON_LIMIT);
        assert_eq!(mailbox.replies.available_permits(), 1);
    });
}

#[test]
fn shutdown_during_final_poll_discards_the_reply() {
    runtime().block_on(async {
        let mailbox = Mailbox::new(queued(), 1, 1);
        let result = mailbox
            .submit(0, "1", deadline(), |_| async {
                mailbox.shutdown();
                Ok("2".to_owned())
            })
            .unwrap()
            .await;
        assert_eq!(result.err(), Some(TurnError::Shutdown));
        assert_eq!(mailbox.inputs.available_permits(), 1);
        assert_eq!(mailbox.replies.available_permits(), 1);
    });
}

#[test]
fn invalid_json_cannot_hold_a_queue_position() {
    let pool = queued();
    let empty = pool.snapshot();
    let mailbox = Mailbox::new(pool.clone(), JSON_LIMIT, 2);
    let first = mailbox.submit(0, "1", deadline(), echo).unwrap();
    let active = pool.snapshot();
    for input in ["", "not json", "1 2", "[", "1e999"] {
        assert_eq!(
            mailbox.submit(0, input, deadline(), echo).err(),
            Some(Reject::Input)
        );
        assert_eq!(pool.snapshot(), active);
        assert_eq!(mailbox.inputs.available_permits(), JSON_LIMIT - 1);
        assert_eq!(mailbox.replies.available_permits(), 1);
    }
    let next = mailbox.submit(0, "2", deadline(), echo).unwrap();
    assert_eq!(pool.snapshot().queued, [1]);
    drop(first);
    drop(next);
    assert_eq!(pool.snapshot(), empty);
    assert_eq!(mailbox.inputs.available_permits(), JSON_LIMIT);
    assert_eq!(mailbox.replies.available_permits(), 2);
}

#[test]
fn poisoned_worker_stops_queued_and_new_turns() {
    runtime().block_on(async {
        let pool = queued();
        let empty = pool.snapshot();
        for error in [Error::Worker, Error::HeapLimit, Error::BufferLimit] {
            let mailbox = Mailbox::new(pool.clone(), 2, 2);
            let active = mailbox
                .submit(0, "1", deadline(), |_| ready(Err(error)))
                .unwrap();
            let waiting = mailbox.submit(0, "2", deadline(), echo).unwrap();
            assert_eq!(
                active.await.err(),
                Some(TurnError::Failed(Failure::Upstream(error)))
            );
            assert_eq!(waiting.await.err(), Some(TurnError::Shutdown));
            assert_eq!(
                mailbox.submit(0, "3", deadline(), echo).err(),
                Some(Reject::Closed)
            );
            assert_eq!(mailbox.available(), (2, 2));
            assert_eq!(pool.snapshot(), empty);
        }
    });
}

#[test]
fn replacement_rejects_stale_misrouted_and_duplicate_replies() {
    runtime().block_on(async {
        let pool = super::super::pool();
        let old = Mailbox::new(pool.clone(), 2, 2);
        let at = deadline();
        let (mut retired, first) = old.dispatch(0, "1", at, echo).unwrap();
        let first = first.await.unwrap();
        let (_, late) = old.dispatch(0, "2", at, echo).unwrap();
        let late = late.await.unwrap();
        old.shutdown();
        assert_eq!(
            retired.accept(first, Instant::now()).err(),
            Some(TurnError::Shutdown)
        );

        let new = Mailbox::new(pool, 4, 4);
        let (mut receipt, current) = new.dispatch(0, "3", at, echo).unwrap();
        let current = current.await.unwrap();
        assert_eq!(
            receipt.accept(late, Instant::now()).err(),
            Some(TurnError::UnexpectedReply)
        );
        assert_eq!(old.available(), (2, 2));
        for slot in [1, 0] {
            let (_, other) = new.dispatch(slot, "4", at, echo).unwrap();
            assert_eq!(
                receipt.accept(other.await.unwrap(), Instant::now()).err(),
                Some(TurnError::UnexpectedReply)
            );
        }
        // Simulate a second delivery with the same token and its own slot.
        let (_, extra) = new.dispatch(0, "5", at, echo).unwrap();
        let duplicate = Completion {
            turn: current.turn.clone(),
            reply: extra.await.unwrap().reply,
        };
        assert_eq!(receipt.accept(current, Instant::now()).unwrap().text(), "3");
        assert_eq!(
            receipt.accept(duplicate, Instant::now()).err(),
            Some(TurnError::UnexpectedReply)
        );
        let (mut expired, buffered) = new.dispatch(0, "6", at, echo).unwrap();
        assert_eq!(
            expired.accept(buffered.await.unwrap(), at).err(),
            Some(TurnError::Failed(Failure::Deadline))
        );
        assert_eq!(new.available(), (4, 4));
    });
}

#[cfg(panic = "unwind")]
#[test]
fn panic_after_write_retires_worker_before_queued_retry() {
    use deno_core::futures::FutureExt;
    use std::{cell::Cell, panic::AssertUnwindSafe};

    runtime().block_on(async {
        let pool = queued();
        let empty = pool.snapshot();
        let mailbox = Mailbox::new(pool.clone(), 3, 3);
        let writes = Cell::new(0);
        let (mut receipt, prior) = mailbox.dispatch(0, "0", deadline(), echo).unwrap();
        let buffered = prior.await.unwrap();
        let active = mailbox
            .submit(0, "1", deadline(), |_| async {
                tokio::task::yield_now().await;
                writes.set(writes.get() + 1);
                panic!("lost acknowledgement")
            })
            .unwrap();
        let mut retry = Box::pin(
            mailbox
                .submit(0, "1", deadline(), |_| async {
                    writes.set(writes.get() + 1);
                    Ok("1".into())
                })
                .unwrap(),
        );
        assert!(deno_core::futures::poll!(&mut retry).is_pending());
        let panic = AssertUnwindSafe(active).catch_unwind().await.err().unwrap();
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"lost acknowledgement"));
        let result = retry.await;
        assert_eq!(writes.get(), 1);
        assert_eq!(result.err(), Some(TurnError::Shutdown));
        assert_eq!(
            receipt.accept(buffered, Instant::now()).err(),
            Some(TurnError::Shutdown)
        );
        assert_eq!(
            mailbox.submit(0, "2", deadline(), echo).err(),
            Some(Reject::Closed)
        );
        assert_eq!(mailbox.available(), (3, 3));
        assert_eq!(pool.snapshot(), empty);
        let fresh = Mailbox::new(pool, 1, 1);
        assert_eq!(
            fresh
                .submit(0, "2", deadline(), echo)
                .unwrap()
                .await
                .unwrap()
                .text(),
            "2"
        );
        assert_eq!(writes.get(), 1);
    });
}

#[test]
fn cancelling_a_pending_operation_keeps_the_worker_available() {
    runtime().block_on(async {
        let pool = queued();
        let empty = pool.snapshot();
        let mailbox = Mailbox::new(pool.clone(), 2, 2);
        let mut active = Box::pin(mailbox.submit(0, "1", deadline(), |_| pending()).unwrap());
        assert!(deno_core::futures::poll!(&mut active).is_pending());
        let waiting = mailbox.submit(0, "2", deadline(), echo).unwrap();
        drop(active);
        assert_eq!(waiting.await.unwrap().text(), "2");
        assert_eq!(mailbox.available(), (2, 2));
        assert_eq!(pool.snapshot(), empty);
    });
}

#[cfg(panic = "unwind")]
#[test]
fn panic_during_cancellation_retires_before_queued_write() {
    use std::{
        cell::Cell,
        panic::{AssertUnwindSafe, catch_unwind},
        sync::OnceLock,
        task::{Context, Wake, Waker},
    };

    // A post-drop check alone could miss promotion before shutdown.
    struct FirstWake {
        stop: watch::Receiver<bool>,
        retired: OnceLock<bool>,
    }
    impl Wake for FirstWake {
        fn wake(self: Arc<Self>) {
            self.retired
                .get_or_init(|| self.stop.has_changed().unwrap());
        }
    }

    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            panic!("cleanup after write");
        }
    }

    runtime().block_on(async {
        let pool = queued();
        let empty = pool.snapshot();
        let mailbox = Mailbox::new(pool.clone(), 2, 2);
        let writes = Cell::new(0);
        let mut active = Box::pin(
            mailbox
                .submit(0, "1", deadline(), |_| async {
                    let _cleanup = Cleanup;
                    writes.set(writes.get() + 1);
                    pending().await
                })
                .unwrap(),
        );
        assert!(deno_core::futures::poll!(&mut active).is_pending());
        let mut retry = Box::pin(
            mailbox
                .submit(0, "1", deadline(), |_| async {
                    writes.set(writes.get() + 1);
                    Ok("1".into())
                })
                .unwrap(),
        );
        let probe = Arc::new(FirstWake {
            stop: mailbox.stop.subscribe(),
            retired: OnceLock::new(),
        });
        let waker = Waker::from(probe.clone());
        assert!(
            retry
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        assert_eq!(pool.snapshot().queued, [1]);
        assert_eq!(probe.retired.get(), None);
        let panic = catch_unwind(AssertUnwindSafe(|| drop(active))).unwrap_err();
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"cleanup after write"));
        assert_eq!(probe.retired.get(), Some(&true));
        let result = retry.await;
        assert_eq!(writes.get(), 1);
        assert_eq!(result.err(), Some(TurnError::Shutdown));
        assert_eq!(
            mailbox.submit(0, "2", deadline(), echo).err(),
            Some(Reject::Closed)
        );
        assert_eq!(mailbox.available(), (2, 2));
        assert_eq!(pool.snapshot(), empty);
    });
}
