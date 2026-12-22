//! A single supervisor owns the launch history for two synthetic tenants.
use super::{NEW, Turn};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
use yuzuriha::AdaptivePool;

const WINDOW: Duration = Duration::from_secs(60);
#[derive(Default)]
struct Launches([VecDeque<Instant>; 2]);

impl Launches {
    fn allow(&mut self, tenant: usize, now: Instant) -> bool {
        let Some(history) = self.0.get_mut(tenant) else {
            return false;
        };
        while history
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= WINDOW)
        {
            history.pop_front();
        }
        if history.len() >= 2 {
            return false;
        }
        history.push_back(now);
        true
    }
}

pub(super) fn check(pool: &AdaptivePool, rt: &tokio::runtime::Runtime) {
    let empty = pool.snapshot();
    let mut limits = Launches::default();
    let start = Instant::now();
    let mut run = |tenant: usize, generation, role: &str| {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut turn = Turn::new([tenant as u8, generation, 1, 1, 1], deadline);
        let job = pool
            .try_start(tenant, 0, deadline.into(), || async {
                if !limits.allow(tenant, Instant::now()) {
                    turn.key = None;
                    return Ok::<_, ()>(None);
                }
                let (frame, success) = turn.run(role, None);
                Ok(frame.and_then(|f| turn.accept(f, success)))
            })
            .unwrap();
        let reply = rt.block_on(job).unwrap();
        assert!(turn.key.is_none());
        assert_eq!(pool.snapshot(), empty);
        (turn.started, reply)
    };
    assert_eq!(run(0, 0, "failed"), (true, None));
    assert_eq!(run(0, 1, "truncated"), (true, None));
    assert_eq!(run(0, NEW[1], "healthy"), (false, None));
    assert_eq!(run(1, 3, "peer"), (true, Some(42)));
    assert!(start.elapsed() < WINDOW);

    let mut clock = Launches::default();
    assert!(clock.allow(0, start));
    assert!(clock.allow(0, start + Duration::from_secs(2)));
    assert!(!clock.allow(0, start + WINDOW - Duration::from_nanos(1)));
    assert!(clock.allow(0, start + WINDOW));
    assert!(!clock.allow(0, start + WINDOW));
    assert!(clock.allow(0, start + WINDOW + Duration::from_secs(2)));
    assert!(!clock.allow(2, start));
    println!("launch_fixture=limited peer=42 pool=restored");
}
