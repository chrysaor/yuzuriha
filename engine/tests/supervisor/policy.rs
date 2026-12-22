//! Preflight for the fixed Linux container fixture. Never authorizes untrusted input.
const STATUS: [(&str, &str); 6] = [
    ("Uid", "65534 65534 65534 65534"),
    ("Gid", "65534 65534 65534 65534"),
    ("CapEff", "0000000000000000"),
    ("CapBnd", "0000000000000000"),
    ("NoNewPrivs", "1"),
    ("Seccomp", "2"),
];
const CONTROLS: [(&str, &str); 4] = [
    ("memory.max", "100663296"),
    ("memory.swap.max", "0"),
    ("pids.max", "32"),
    ("cpu.max", "100000 100000"),
];

fn matches_policy(status: &str, read: impl Fn(&str) -> Option<String>) -> bool {
    STATUS.iter().all(|&(name, expected)| {
        let mut fields = status.lines().filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key == name).then_some(value)
        });
        fields.next().is_some_and(|value| {
            value
                .split_ascii_whitespace()
                .eq(expected.split_ascii_whitespace())
        }) && fields.next().is_none()
    }) && CONTROLS
        .iter()
        .all(|&(name, expected)| read(name).is_some_and(|value| value.trim() == expected))
}

#[cfg(target_os = "linux")]
pub(super) fn require() {
    let mut cpu = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: cpu is writable throughout the call.
    let rc = unsafe { libc::getrlimit(libc::RLIMIT_CPU, &mut cpu) };
    if rc != 0
        || (cpu.rlim_cur, cpu.rlim_max) != (1, 3)
        || !std::fs::read_to_string("/proc/self/status").is_ok_and(|status| {
            matches_policy(&status, |name| {
                std::fs::read_to_string(format!("/sys/fs/cgroup/{name}")).ok()
            })
        })
    {
        std::process::exit(78);
    }
}

pub(super) fn check() {
    let status = "Uid:\t65534\t65534\t65534\t65534\nGid:\t65534\t65534\t65534\t65534\nCapEff:\t0000000000000000\nCapBnd:\t0000000000000000\nNoNewPrivs:\t1\nSeccomp:\t2\n";
    let read = |key: &str| {
        CONTROLS
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.to_string())
    };
    assert!(matches_policy(status, read));
    for (field, _) in STATUS {
        let prefix = format!("{field}:");
        let missing = status.replace(&prefix, "Missing:");
        assert!(!matches_policy(&missing, read));
        assert!(!matches_policy(
            &status.replace(&prefix, &format!("{prefix} 0 ")),
            read
        ));
        assert!(!matches_policy(&format!("{status}{prefix} 1\n"), read));
    }
    for (file, _) in CONTROLS {
        assert!(!matches_policy(status, |key| if key == file {
            None
        } else {
            read(key)
        }));
        assert!(!matches_policy(status, |key| if key == file {
            Some("max".into())
        } else {
            read(key)
        }));
    }
    println!("worker_policy=missing_malformed_duplicate_denied untrusted=disabled");
}
