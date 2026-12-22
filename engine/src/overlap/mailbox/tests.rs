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
