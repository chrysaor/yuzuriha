//! Process restart experiment. The test driver owns the synthetic write sink.
use super::{Turn, Worker, worker_command};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    process::Stdio,
    thread,
    time::{Duration, Instant},
};

const LOST: i32 = 20;
const UNCERTAIN: i32 = 21;
const BEFORE_WRITE: i32 = 22;
const UNAVAILABLE: i32 = 23;

// Stable host request identity, independent of the disposable worker.
// An empty marker is sufficient. Never clear it on an ambiguous outcome.
fn reserve(tenant: u8, request: u8) -> Result<(), i32> {
    let path = format!("claims/{tenant}-{request}");
    fs::File::create_new(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::AlreadyExists => UNCERTAIN,
        _ => UNAVAILABLE,
    })?;
    Ok(())
}

pub(super) fn parent(role: &str) -> ! {
    let (tenant, generation, request) = match role {
        "parent-first" => (0, 1, 1),
        "parent-restart" => (0, 2, 1),
        "parent-peer" => (1, 2, 1),
        "parent-before" => (0, 3, 2),
        "parent-next" => (0, 4, 2),
        "parent-race" => (0, 5, 3),
        _ => unreachable!(),
    };
    let mut turn = Turn::new(
        [tenant, generation, 1, request, 1],
        Instant::now() + Duration::from_secs(5),
    );
    if role == "parent-race" {
        let mut go = [0];
        std::io::stdin().read_exact(&mut go).unwrap();
        assert_eq!(go, [1]);
    }
    if let Err(status) = reserve(tenant, request) {
        std::process::exit(status);
    }
    assert!(turn.claim_launch());
    if role == "parent-before" {
        std::process::exit(BEFORE_WRITE);
    }
    // The external observer sees the write even if the parent never replies.
    let mut pipe = std::io::stdout().lock();
    pipe.write_all(b"W").unwrap();
    pipe.flush().unwrap();
    std::process::exit(LOST);
}

struct Store(PathBuf);

impl Drop for Store {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Store {
    fn start(&self, role: &str) -> Worker {
        Worker(
            worker_command(role)
                .current_dir(&self.0)
                .env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }
}

fn observe(mut worker: Worker) -> (i32, Vec<u8>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = worker.0.try_wait().unwrap() {
            let mut log = Vec::new();
            worker
                .0
                .stdout
                .take()
                .unwrap()
                .take(2)
                .read_to_end(&mut log)
                .unwrap();
            return (status.code().unwrap(), log);
        }
        assert!(Instant::now() < deadline, "supervisor stalled");
        thread::sleep(Duration::from_millis(5));
    }
}

pub(super) fn check() {
    let path = std::env::temp_dir().join(format!("yuzuriha-restart-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    let store = Store(path);
    assert_eq!(observe(store.start("parent-first")), (UNAVAILABLE, vec![]));
    fs::create_dir(store.0.join("claims")).unwrap();
    assert_eq!(observe(store.start("parent-first")), (LOST, vec![b'W']));
    assert_eq!(observe(store.start("parent-restart")), (UNCERTAIN, vec![]));
    assert_eq!(observe(store.start("parent-peer")), (LOST, vec![b'W']));
    assert_eq!(
        observe(store.start("parent-before")),
        (BEFORE_WRITE, vec![])
    );
    assert_eq!(observe(store.start("parent-next")), (UNCERTAIN, vec![]));

    // Spawn both contenders before letting either reserve the identity.
    let mut first = store.start("parent-race");
    let mut second = store.start("parent-race");
    for worker in [&mut first, &mut second] {
        worker.0.stdin.take().unwrap().write_all(&[1]).unwrap();
    }
    let mut outcomes = [observe(first), observe(second)];
    outcomes.sort();
    assert_eq!(outcomes, [(LOST, vec![b'W']), (UNCERTAIN, vec![])]);
    println!("parent_restart_fixture=replay_denied competing_writes=1 unavailable=denied");
}
