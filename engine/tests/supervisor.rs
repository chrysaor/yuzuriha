//! Fixed reviewed fixtures only. No script or command input from the caller.
use std::{
    io::{Read, Write},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use yuzuriha::{AdaptivePool, Tenant};
use yuzuriha_engine::{
    Error, Lookup, PreparedActor, Trust, WORKER_HEAP_BYTES, execute_until, execute_with_heap_guard,
};

// Fixed fixture identities only. Tenant, worker generation, actor generation,
// turn and operation, followed by one candidate byte.
const KEY_LEN: usize = 5;
type Frame = [u8; KEY_LEN + 1];
const FAILED: Frame = [0, 0, 1, 1, 1, 98];
const OLD: Frame = [0, 1, 1, 1, 1, 99];
const NEW: Frame = [0, 2, 1, 1, 1, 42];

fn emit(frame: Frame) {
    let mut pipe = std::io::stdout().lock();
    pipe.write_all(&frame).unwrap();
    pipe.flush().unwrap();
}

fn interrupted_lookup(role: &str) {
    let cpu = role == "cpu";
    let tenant = Tenant {
        base: 1,
        max: 1,
        queue: 1,
        weight: 1,
        routes: vec![1],
    };
    let pool = AdaptivePool::new(1, vec![1], vec![tenant]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(if cpu { 12 } else { 2 });
    let lost_ack = role == "lost-ack";
    let lookup = Lookup::new(pool, 0, 0, deadline.into(), "demo", move |_| async move {
        if lost_ack {
            // A separate pipe records the synthetic side effect even though
            // the worker exits before producing a completion on stdout.
            std::io::stderr().write_all(b"W").unwrap();
            std::process::exit(19);
        }
        if cpu {
            emit([0, 4, 1, 1, 1, 99]);
            return Ok(99);
        }
        // Only reached after real admission. Leave an uncommitted frame in
        // the pipe and outlive the isolate interrupt, even on a fast host.
        emit(OLD);
        thread::sleep(Duration::from_secs(30));
        Ok(99)
    });
    let source = if cpu {
        "export default async function run(ctx) { await ctx.tools.lookup('demo'); for (;;) {} }"
    } else {
        "export default async function run(ctx) { return await ctx.tools.lookup('demo'); }"
    };
    let _ = execute_until(Trust::Reviewed, source, "null", Some(lookup), deadline);
    panic!("stalled turn returned before parent termination");
}

fn heap_pressure(prepared: bool) {
    // Finite even without the guard. Keep ordinary JS arrays reachable.
    let source = r#"export default async function run(ctx) {
        await ctx.tools.lookup('demo');
        const keep = [];
        for (let i = 0; i < 96; i++) keep.push(new Array(131072).fill(i + 0.5));
        return keep.length;
    }"#;
    let tenant = Tenant {
        base: 1,
        max: 1,
        queue: 0,
        weight: 1,
        routes: vec![1],
    };
    let pool = AdaptivePool::new(1, vec![1], vec![tenant]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let grant = Lookup::new(pool, 0, 0, deadline.into(), "demo", |_| async {
        emit([0, 5, 1, 1, 1, 99]);
        Ok(99)
    });
    let result = if prepared {
        PreparedActor::prepare(Trust::Reviewed, source)
            .unwrap()
            .execute_with_heap_guard(Trust::Reviewed, "null", Some(grant), deadline)
    } else {
        execute_with_heap_guard(Trust::Reviewed, source, "null", Some(grant), deadline)
    };
    assert_eq!(result, Err(Error::HeapLimit));
    std::process::exit(18);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "supervisor/buffers.rs"]
mod buffers;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "supervisor/resident.rs"]
mod resident;

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
#[path = "supervisor/address_space.rs"]
mod address_space;

fn worker_command(role: &str) -> Command {
    let exe = std::env::current_exe().unwrap();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if role.starts_with("guard-") || matches!(role, "cpu" | "healthy" | "as-large" | "as-small") {
        // Install limits only in the disposable process. exec preserves its
        // PID so the parent observes the worker signal and owns the reap.
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                include_str!("supervisor/limits.sh"),
                "yuzuriha-worker-test",
                if matches!(role, "as-large" | "as-small") {
                    "address-space"
                } else {
                    "cpu"
                },
            ])
            .arg(exe)
            .arg(role);
        return command;
    }
    let mut command = Command::new(exe);
    command.arg(role);
    command
}

struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Turn {
    // Cancellation and delivery compete for the same one-shot right.
    closed: Arc<AtomicBool>,
    started: bool,
    key: Option<[u8; KEY_LEN]>,
    deadline: Instant,
}

impl Turn {
    fn new(key: [u8; KEY_LEN], deadline: Instant) -> Self {
        Self {
            closed: Arc::default(),
            started: false,
            key: Some(key),
            deadline,
        }
    }

    // Consume launch permission before spawning. The delivery key can
    // remain live after exit while the parent validates a buffered reply.
    fn claim_launch(&mut self) -> bool {
        if self.started || self.key.is_none() {
            return false;
        }
        if self.closed.load(Ordering::Acquire) || Instant::now() >= self.deadline {
            self.key = None;
            return false;
        }
        self.started = true;
        true
    }

    fn matches_live_turn(&self, frame: &Frame) -> bool {
        self.started
            && Instant::now() < self.deadline
            && self.key.is_some_and(|key| key == frame[..KEY_LEN])
    }

    fn accept(&mut self, frame: Frame, success: bool) -> Option<u8> {
        if !success || !self.matches_live_turn(&frame) {
            return None;
        }
        self.key.take();
        (!self.closed.swap(true, Ordering::AcqRel)).then_some(frame[KEY_LEN])
    }

    fn run(&mut self, role: &str, entered: Option<mpsc::Sender<()>>) -> (Option<Frame>, bool) {
        self.run_child(role, entered, Stdio::inherit())
    }

    fn run_child(
        &mut self,
        role: &str,
        entered: Option<mpsc::Sender<()>>,
        diagnostics: Stdio,
    ) -> (Option<Frame>, bool) {
        if !self.claim_launch() {
            return (None, false);
        }
        let mut worker = Worker(
            worker_command(role)
                .stderr(diagnostics)
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let child = &mut worker.0;
        // The deadline loop must keep running even if no frame arrives.
        let mut pipe = child.stdout.take().unwrap();
        let reader = thread::spawn(move || {
            let mut frame = Frame::default();
            pipe.read_exact(&mut frame).ok()?;
            if let Some(tx) = entered {
                assert_eq!(frame, OLD);
                tx.send(()).unwrap();
            }
            (pipe.read(&mut [0]).ok()? == 0).then_some(frame)
        });
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if self.closed.load(Ordering::Acquire) || Instant::now() >= self.deadline {
                self.key = None;
                child.kill().unwrap();
                let status = child.wait().unwrap();
                assert!(!status.success());
                break status;
            }
            thread::sleep(Duration::from_millis(10));
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if role == "cpu" {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(
                status.signal(),
                Some(libc::SIGXCPU),
                "expected CPU limit before wall cutoff"
            );
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        buffers::check_exit(role, status);
        if role == "as-large" {
            match status.code() {
                Some(24) => println!("address_space_rejection=RangeError"),
                Some(25) => println!("address_space_rejection=HeapLimit"),
                _ => panic!("expected allocation rejection before wall cutoff"),
            }
        }
        if role == "lost-ack" {
            assert_eq!(status.code(), Some(19));
        }
        if matches!(role, "heap" | "prepared-heap") {
            assert_eq!(
                status.code(),
                Some(18),
                "expected controlled heap rejection"
            );
        }
        let frame = reader.join().unwrap();
        // EOF ends this worker's only chance to return a valid frame.
        if self.closed.load(Ordering::Acquire)
            || !status.success()
            || frame.as_ref().is_none_or(|f| !self.matches_live_turn(f))
        {
            self.key = None;
        }
        (frame, status.success())
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
}

fn lost_ack(pool: &AdaptivePool, rt: &tokio::runtime::Runtime) {
    let empty = pool.snapshot();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut write = Turn::new([0, 8, 1, 1, 1], deadline);
    let attempt = |turn: &mut Turn| {
        let (mut records, sink) = std::io::pipe().unwrap();
        assert_eq!(turn.run_child("lost-ack", None, sink.into()), (None, false));
        let mut log = Vec::new();
        records.read_to_end(&mut log).unwrap();
        log
    };
    let mut expired = Turn::new([0, 9, 1, 1, 1], Instant::now());
    assert!(attempt(&mut expired).is_empty());
    assert!(expired.key.is_none());
    let job = pool
        .try_start(0, 0, deadline.into(), || async {
            Ok::<_, ()>(attempt(&mut write))
        })
        .unwrap();
    let next = pool
        .try_start(0, 0, deadline.into(), || async {
            let mut fresh = Turn::new([0, 2, 1, 1, 1], deadline);
            assert_eq!(fresh.accept(NEW, true), None, "reply before launch");
            let (frame, ok) = fresh.run("healthy", None);
            assert!(attempt(&mut fresh).is_empty());
            Ok::<_, ()>(fresh.accept(frame.unwrap(), ok))
        })
        .unwrap();
    assert_eq!(pool.snapshot().queued, [1, 0]);
    assert_eq!(rt.block_on(job).unwrap(), b"W");
    assert!(write.key.is_none());
    assert!(
        attempt(&mut write).is_empty(),
        "uncertain write was replayed"
    );
    assert_eq!(rt.block_on(next).unwrap(), Some(42));
    assert_eq!(pool.snapshot(), empty);
    println!("lost_ack_fixture=writes:1 retries:0 next:42 pool:restored");
}

#[cfg(unix)]
#[path = "supervisor/restart.rs"]
mod restart;

#[path = "supervisor/launch.rs"]
mod launch;

#[path = "supervisor/policy.rs"]
mod policy;

fn main() {
    match std::env::args().nth(1).as_deref() {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Some(role) if role.starts_with("guard-") => return buffers::child(role, false),
        #[cfg(target_os = "linux")]
        Some("cgroup-overlap") => {
            use std::os::unix::process::CommandExt;
            policy::require();
            // Preserve the verified process limits and the watchdog's PID.
            let error = Command::new("/overlap")
                .env_clear()
                .args([
                    "--exact",
                    "--test-threads=1",
                    "overlap::peer_finishes_while_lookup_is_held",
                    "overlap::mailbox::tests::panic_after_write_retires_worker_before_queued_retry",
                    "overlap::mailbox::tests::panic_during_cancellation_retires_before_queued_write",
                    "overlap::mailbox::tests::cancelling_a_pending_operation_keeps_the_worker_available",
                ])
                .exec();
            panic!("cannot start overlap fixture: {error}");
        }
        #[cfg(target_os = "linux")]
        Some(role) if role.starts_with("cgroup-guard-") => {
            policy::require();
            return buffers::child(role.strip_prefix("cgroup-").unwrap(), true);
        }
        #[cfg(target_os = "linux")]
        Some(role @ ("cgroup-128" | "cgroup-1")) => {
            policy::require();
            return resident::cgroup(role);
        }
        // A container request must never fall through to the default suite.
        Some(role) if role.starts_with("cgroup-") => std::process::exit(78),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Some(role @ ("rss-small" | "rss-large")) => return resident::child(role),
        #[cfg(unix)]
        Some("--restart") => return restart::check(),
        #[cfg(unix)]
        Some(
            role @ ("parent-first" | "parent-restart" | "parent-peer" | "parent-before"
            | "parent-next" | "parent-race"),
        ) => restart::parent(role),
        #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
        Some(role @ ("as-large" | "as-small")) => return address_space::child(role),
        Some("heap") => return heap_pressure(false),
        Some("prepared-heap") => return heap_pressure(true),
        Some(role @ ("blocked" | "cpu" | "lost-ack")) => return interrupted_lookup(role),
        Some("truncated") => {
            std::io::stdout().write_all(&FAILED[..3]).unwrap();
            std::io::stdout().flush().unwrap();
            std::process::exit(17);
        }
        Some("other-tenant") => {
            let mut foreign = NEW;
            foreign[0] = 1;
            return emit(foreign);
        }
        Some("missing-value") => {
            std::io::stdout().write_all(&NEW[..KEY_LEN]).unwrap();
            return;
        }
        Some("duplicate") => {
            emit(NEW);
            return emit(NEW);
        }
        Some("failed") => {
            emit(FAILED);
            std::process::exit(17);
        }
        Some(role @ ("healthy" | "peer")) => {
            let value = execute_with_heap_guard(
                Trust::Reviewed,
                include_str!("../examples/double.ts"),
                "21",
                None,
                Instant::now() + Duration::from_secs(5),
            )
            .unwrap();
            let generation = if role == "peer" { 3 } else { 2 };
            return emit([
                u8::from(role == "peer"),
                generation,
                1,
                1,
                1,
                value.parse().unwrap(),
            ]);
        }
        _ => {}
    }
    let tenant = Tenant {
        base: 1,
        max: 1,
        queue: 1,
        weight: 1,
        routes: vec![1],
    };
    let pool = AdaptivePool::new(2, vec![2], vec![tenant; 2]).unwrap();
    let empty = pool.snapshot();
    let rt = runtime();
    // Keep the admission deadline independent of previous test cases.
    let budget = || tokio::time::Instant::now() + Duration::from_secs(30);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if std::env::args().nth(1).as_deref() == Some("--resident") {
        return resident::check(&pool, &rt);
    }

    #[cfg(unix)]
    restart::check();
    policy::check();
    launch::check(&pool, &rt);
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    address_space::check(&pool, &rt);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    buffers::check(&pool, &rt);
    lost_ack(&pool, &rt);

    // These children exit successfully. None may complete tenant zero's turn.
    for role in ["other-tenant", "duplicate", "missing-value"] {
        let mut turn = Turn::new([0, 2, 1, 1, 1], Instant::now() + Duration::from_secs(5));
        let (frame, ok) = turn.run(role, None);
        assert!(ok);
        assert_eq!(frame.and_then(|f| turn.accept(f, ok)), None, "{role}");
        assert_eq!(turn.key, None, "{role} left a live turn");
        assert_eq!(turn.accept(NEW, true), None);
    }

    for (role, expected) in [("truncated", None), ("failed", Some(FAILED))] {
        let mut failed = Turn::new([0, 0, 1, 1, 1], Instant::now() + Duration::from_secs(5));
        let crash = pool
            .try_start(0, 0, budget(), || async {
                Ok::<_, ()>(failed.run(role, None))
            })
            .unwrap();
        let (candidate, ok) = rt.block_on(crash).unwrap();
        assert_eq!(candidate, expected);
        assert!(!ok);
        assert_eq!(failed.key, None);
        assert_eq!(
            failed.accept(FAILED, true),
            None,
            "failed worker still owns its turn"
        );
        assert_eq!(pool.snapshot(), empty);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let mut cpu = Turn::new([0, 4, 1, 1, 1], Instant::now() + Duration::from_secs(6));
        let job = pool
            .try_start(0, 0, budget(), || async {
                Ok::<_, ()>(cpu.run("cpu", None))
            })
            .unwrap();
        let (candidate, ok) = rt.block_on(job).unwrap();
        assert_eq!(candidate, Some([0, 4, 1, 1, 1, 99]));
        assert!(!ok);
        assert_eq!(cpu.key, None);
        assert_eq!(cpu.accept(candidate.unwrap(), true), None);
        assert_eq!(pool.snapshot(), empty);
        println!(
            "cpu_fixture=SIGXCPU soft_seconds=1 hard_seconds=3 stale_reply=denied pool=restored"
        );
    }

    for role in ["heap", "prepared-heap"] {
        let mut heap = Turn::new([0, 5, 1, 1, 1], Instant::now() + Duration::from_secs(8));
        let job = pool
            .try_start(0, 0, budget(), || async {
                Ok::<_, ()>(heap.run(role, None))
            })
            .unwrap();
        let (candidate, ok) = rt.block_on(job).unwrap();
        assert_eq!(candidate, Some([0, 5, 1, 1, 1, 99]));
        assert!(!ok);
        assert_eq!(heap.key, None);
        assert_eq!(heap.accept(candidate.unwrap(), true), None);
        assert_eq!(pool.snapshot(), empty);
    }
    println!(
        "heap_fixture=HeapLimit requested_bytes={WORKER_HEAP_BYTES} stale_reply=denied pool=restored"
    );
    let mut cancelled = Turn::new([0, 2, 1, 1, 1], Instant::now() + Duration::from_secs(5));
    cancelled.closed.store(true, Ordering::Release);
    assert_eq!(cancelled.run("healthy", None), (None, false));
    assert!(!cancelled.started);
    assert!(cancelled.key.is_none());

    let mut buffered = Turn::new([0, 2, 1, 1, 1], Instant::now() + Duration::from_secs(5));
    let (frame, ok) = buffered.run("healthy", None);
    assert!(ok);
    assert!(!buffered.closed.swap(true, Ordering::AcqRel));
    assert_eq!(buffered.accept(frame.unwrap(), ok), None);
    assert!(buffered.key.is_none());

    for cancel in [true, false] {
        recovery(&pool, &rt, cancel);
    }
}

fn recovery(pool: &AdaptivePool, rt: &tokio::runtime::Runtime, cancel: bool) {
    let empty = pool.snapshot();
    let budget = || tokio::time::Instant::now() + Duration::from_secs(30);
    let (tx, rx) = mpsc::channel();
    let mut turn = Turn::new([0, 1, 1, 1, 1], Instant::now() + Duration::from_secs(5));
    let closed = Arc::clone(&turn.closed);
    let cutoff = turn.deadline;
    let blocked = pool
        .try_start(0, 0, budget(), move || async move {
            let result = turn.run("blocked", Some(tx));
            Ok::<_, ()>((turn, result))
        })
        .unwrap();
    let (mut turn, (late, success), replacement) = thread::scope(|scope| {
        let worker = scope.spawn(|| runtime().block_on(blocked).unwrap());
        rx.recv_timeout(cutoff.saturating_duration_since(Instant::now()))
            .unwrap();

        // Tenant zero is at its cap. Its next job must wait while a separate
        // tenant can still finish a real actor under the same upstream cap.
        let replacement = pool
            .try_start(0, 0, budget(), || async {
                let mut next = Turn::new([0, 2, 1, 1, 1], Instant::now() + Duration::from_secs(10));
                let result = next.run("healthy", None);
                Ok::<_, ()>((next, result))
            })
            .unwrap();
        let peer = pool
            .try_start(1, 0, budget(), || async {
                let mut peer = Turn::new([1, 3, 1, 1, 1], cutoff);
                let (frame, ok) = peer.run("peer", None);
                Ok::<_, ()>(peer.accept(frame.unwrap(), ok))
            })
            .unwrap();
        assert_eq!(pool.snapshot().by_tenant, [1, 1]);
        assert_eq!(rt.block_on(peer).unwrap(), Some(42));
        assert!(Instant::now() < cutoff);
        assert_eq!(pool.snapshot().queued, [1, 0]);
        if cancel {
            assert!(!closed.swap(true, Ordering::AcqRel));
        }
        let (turn, result) = worker.join().unwrap();
        assert_eq!(Instant::now() < cutoff, cancel);
        (turn, result, replacement)
    });
    let late = late.unwrap();
    assert_eq!(late, OLD);
    assert!(!success);
    assert_eq!(turn.key, None);
    assert_eq!(turn.accept(late, true), None);
    assert_eq!(pool.snapshot().queued, [0, 0]);
    assert_eq!(pool.snapshot().by_tenant, [1, 0]);

    // Fresh work after reap, never replay the interrupted operation.
    let (mut turn, (fresh, success)) = rt.block_on(replacement).unwrap();
    assert_eq!(pool.snapshot(), empty);
    assert!(success);
    let fresh = fresh.unwrap();
    assert_eq!(fresh, NEW);
    assert_eq!(turn.accept(late, success), None);
    for index in 0..KEY_LEN {
        let mut stale = fresh;
        stale[index] += 1;
        assert_eq!(turn.accept(stale, success), None);
    }
    // A frame can expire after the child exits but before delivery.
    let mut expired = Turn {
        deadline: Instant::now(),
        closed: Arc::default(),
        ..turn
    };
    assert_eq!(expired.accept(fresh, success), None);
    assert_eq!(turn.accept(fresh, false), None);
    assert_eq!(turn.accept(fresh, success), Some(42));
    assert!(turn.closed.swap(true, Ordering::AcqRel));
    println!("recovery_fixture=cancel:{cancel} stale_reply=denied peer=42 next=42 pool=restored");
    assert_eq!(turn.accept(fresh, success), None);
}
