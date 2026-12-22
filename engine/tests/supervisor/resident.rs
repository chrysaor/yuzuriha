//! Fixed, cooperative checkpoints in disposable child processes.
use super::{Frame, KEY_LEN, Turn, Worker, emit, worker_command};
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use yuzuriha::{AdaptivePool, Tenant};
use yuzuriha_engine::{Lookup, Trust, execute_with_heap_guard};

pub(super) fn lookup_pool() -> AdaptivePool {
    let tenant = Tenant {
        base: 1,
        max: 1,
        weight: 1,
        queue: 0,
        routes: vec![1],
    };
    AdaptivePool::new(1, vec![1], vec![tenant]).unwrap()
}

pub(super) fn child(role: &str) {
    let (generation, input) = if role == "rss-large" {
        (6, "128")
    } else {
        (7, "1")
    };
    // Touch every page and keep the backing store alive across the lookup.
    let source = r#"export default async function run(ctx) {
        const bytes = new Uint8Array(ctx.input * 1024 * 1024);
        bytes.fill(1);
        return (await ctx.tools.lookup('demo')) + bytes[bytes.length - 1];
    }"#;
    let pool = lookup_pool();
    let deadline = Instant::now() + Duration::from_secs(10);
    let grant = Lookup::new(pool, 0, 0, deadline.into(), "demo", move |_| async move {
        emit([0, generation, 1, 1, 1, 41]);
        let mut ack = [0];
        std::io::stdin().read_exact(&mut ack).map_err(|_| ())?;
        if ack != [1] {
            return Err(());
        }
        Ok(41)
    });
    let result = execute_with_heap_guard(Trust::Reviewed, source, input, Some(grant), deadline);
    assert_eq!(result.unwrap(), "42");
}

const RSS_LIMIT_KIB: u64 = 96 * 1024;

// Query only the child held at the lookup. Keep the same absolute deadline
// for both processes. Missing or malformed observations fail the check.
fn resident_kib(pid: u32, deadline: Instant) -> u64 {
    let mut probe = Worker(
        Command::new("/bin/ps")
            .args(["-o", "rss=", "-p"])
            .arg(pid.to_string())
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    loop {
        assert!(Instant::now() < deadline, "RSS probe timed out");
        if let Some(status) = probe.0.try_wait().unwrap() {
            assert!(status.success(), "RSS probe failed");
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let mut output = String::new();
    probe
        .0
        .stdout
        .take()
        .unwrap()
        .take(64)
        .read_to_string(&mut output)
        .unwrap();
    assert!(output.len() < 64);
    let kib = output.trim().parse::<u64>().unwrap();
    assert!(kib > 0, "RSS unavailable");
    kib
}

fn supervise(turn: &mut Turn, role: &str) -> bool {
    assert!(turn.claim_launch());
    let mut worker = Worker(
        worker_command(role)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let child = &mut worker.0;
    let mut pipe = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut frame = Frame::default();
        pipe.read_exact(&mut frame).unwrap();
        tx.send(frame).unwrap();
        assert_eq!(pipe.read(&mut [0]).unwrap(), 0);
    });
    let frame = rx
        .recv_timeout(turn.deadline.saturating_duration_since(Instant::now()))
        .unwrap();
    assert_eq!(frame[..KEY_LEN], turn.key.unwrap());
    let rss = resident_kib(child.id(), turn.deadline);
    assert!(Instant::now() < turn.deadline);
    println!("fixture={role} rss_kib={rss} limit_kib={RSS_LIMIT_KIB}");
    if rss > RSS_LIMIT_KIB {
        turn.key = None;
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
        reader.join().unwrap();
        assert_eq!(turn.accept(frame, true), None);
        return false;
    }
    child.stdin.take().unwrap().write_all(&[1]).unwrap();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < turn.deadline, "worker stalled");
        thread::sleep(Duration::from_millis(10));
    };
    reader.join().unwrap();
    assert!(status.success());
    assert_eq!(turn.accept(frame, true), Some(41));
    true
}

pub(super) fn check(pool: &AdaptivePool, rt: &tokio::runtime::Runtime) {
    let empty = pool.snapshot();
    for (generation, role, allowed) in [(6, "rss-large", false), (7, "rss-small", true)] {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut turn = Turn::new([0, generation, 1, 1, 1], deadline);
        let job = pool
            .try_start(0, 0, deadline.into(), || async {
                Ok::<_, ()>(supervise(&mut turn, role))
            })
            .unwrap();
        assert_eq!(rt.block_on(job).unwrap(), allowed, "{role}");
        assert_eq!(turn.key, None);
        assert_eq!(pool.snapshot(), empty);
    }
}

#[cfg(target_os = "linux")]
pub(super) fn check_cgroup() {
    let mut cpu = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: cpu is writable throughout the call.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_CPU, &mut cpu) }, 0);
    assert_eq!((cpu.rlim_cur, cpu.rlim_max), (1, 3));
    for (file, expected) in [("memory.max", "100663296"), ("memory.swap.max", "0")] {
        let value = std::fs::read_to_string(format!("/sys/fs/cgroup/{file}")).unwrap();
        assert_eq!(value.trim(), expected);
    }
}

#[cfg(target_os = "linux")]
pub(super) fn cgroup(role: &str) {
    check_cgroup();
    let input = if role == "cgroup-128" { "128" } else { "1" };
    let source = r#"export default async function run(ctx) {
        const base = await ctx.tools.lookup("demo");
        const bytes = new Uint8Array(ctx.input * 1024 * 1024);
        bytes.fill(1);
        return base + bytes[bytes.length - 1];
    }"#;
    let deadline = Instant::now() + Duration::from_secs(6);
    let grant = Lookup::new(lookup_pool(), 0, 0, deadline.into(), "demo", |_| async {
        println!("ready");
        std::io::stdout().flush().unwrap();
        Ok(41)
    });
    let result =
        yuzuriha_engine::execute_until(Trust::Reviewed, source, input, Some(grant), deadline)
            .unwrap();
    assert_eq!(result, "42");
    println!("{result}");
}
