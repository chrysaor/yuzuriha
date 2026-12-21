//! Fixed reviewed fixtures only. No script or command input from the caller.
use std::{
    io::{Read, Write},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use yuzuriha::{AdaptivePool, Tenant};
use yuzuriha_engine::{Lookup, Trust, execute, execute_until};

// Worker generation, actor generation, turn, operation, candidate value.
type Frame = [u8; 5];
const OLD: Frame = [1, 1, 1, 1, 99];
const NEW: Frame = [2, 1, 1, 1, 42];

fn emit(frame: Frame) {
    let mut pipe = std::io::stdout().lock();
    pipe.write_all(&frame).unwrap();
    pipe.flush().unwrap();
}

fn block_in_native_code() {
    let tenant = Tenant {
        base: 1,
        max: 1,
        queue: 1,
        weight: 1,
        routes: vec![1],
    };
    let pool = AdaptivePool::new(1, vec![1], vec![tenant]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let lookup = Lookup::new(pool, 0, 0, deadline.into(), "demo", |_| async {
        // Only reached after real admission. Leave an uncommitted frame in
        // the pipe and outlive the isolate interrupt, even on a fast host.
        emit(OLD);
        thread::sleep(Duration::from_secs(30));
        Ok(99)
    });
    let source =
        "export default async function run(ctx) { return await ctx.tools.lookup('demo'); }";
    let _ = execute_until(Trust::Reviewed, source, "null", Some(lookup), deadline);
    panic!("native block returned before parent termination");
}

struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Turn {
    key: Option<[u8; 4]>,
    deadline: Instant,
}

impl Turn {
    fn accept(&mut self, frame: Frame, success: bool) -> Option<u8> {
        if !success
            || Instant::now() >= self.deadline
            || self.key.as_ref()?.as_slice() != &frame[..4]
        {
            return None;
        }
        self.key.take();
        Some(frame[4])
    }

    fn run(&mut self, role: &str) -> (Frame, bool) {
        let mut worker = Worker(
            Command::new(std::env::current_exe().unwrap())
                .arg(role)
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let child = &mut worker.0;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= self.deadline {
                self.key = None;
                child.kill().unwrap();
                let status = child.wait().unwrap();
                assert!(!status.success());
                break status;
            }
            thread::sleep(Duration::from_millis(10));
        };
        // Both fixtures write at most five bytes and never spawn descendants.
        let mut bytes = vec![];
        child
            .stdout
            .take()
            .unwrap()
            .take(6)
            .read_to_end(&mut bytes)
            .unwrap();
        (bytes.try_into().unwrap(), status.success())
    }
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("blocked") => return block_in_native_code(),
        Some("healthy") => {
            let value =
                execute(Trust::Reviewed, include_str!("../examples/double.ts"), "21").unwrap();
            return emit([2, 1, 1, 1, value.parse().unwrap()]);
        }
        _ => {}
    }
    let mut turn = Turn {
        key: Some([1, 1, 1, 1]),
        deadline: Instant::now() + Duration::from_secs(4),
    };
    let (late, success) = turn.run("blocked");
    assert_eq!(late, OLD);
    assert!(!success);
    assert_eq!(turn.key, None);
    assert_eq!(turn.accept(late, success), None);

    // Fresh work after reap, never replay the interrupted operation.
    turn.key = Some([2, 1, 1, 1]);
    turn.deadline = Instant::now() + Duration::from_secs(10);
    let (fresh, success) = turn.run("healthy");
    assert!(success);
    assert_eq!(fresh, NEW);
    assert_eq!(turn.accept(late, success), None);
    for index in 1..4 {
        let mut stale = fresh;
        stale[index] += 1;
        assert_eq!(turn.accept(stale, success), None);
    }
    assert_eq!(turn.accept(fresh, false), None);
    assert_eq!(turn.accept(fresh, success), Some(42));
    assert_eq!(turn.accept(fresh, success), None);
}
