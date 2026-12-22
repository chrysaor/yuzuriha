//! Linux only. Check the inherited ceiling before V8 starts, then tighten it.
use super::{Turn, emit};
use std::time::{Duration, Instant};
use yuzuriha::{AdaptivePool, Tenant};
use yuzuriha_engine::{Error, Lookup, Trust, execute_with_heap_guard};

const LIMITED: [u8; 6] = [0, 10, 1, 1, 1, 99];

const STARTUP: libc::rlim_t = 64 * 1024 * 1024 * 1024;

fn limits() -> libc::rlimit {
    let mut actual = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: The output points to a writable rlimit for the entire call.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_AS, &mut actual) }, 0);
    actual
}

fn restrict_growth() {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let mut fields = status
        .lines()
        .find_map(|s| s.strip_prefix("VmSize:"))
        .unwrap()
        .split_whitespace();
    let kib = fields.next().unwrap().parse::<libc::rlim_t>().unwrap();
    assert_eq!(fields.next(), Some("kB"));
    eprintln!("address_space_checkpoint_kib={kib}");
    let cap = kib
        .checked_add(64 * 1024)
        .unwrap()
        .checked_mul(1024)
        .unwrap();
    let limit = libc::rlimit {
        rlim_cur: cap,
        rlim_max: cap,
    };
    let inherited = limits();
    assert!(cap <= inherited.rlim_cur && cap <= inherited.rlim_max);
    // SAFETY: The input is valid for the call in this disposable process.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) }, 0);
    let actual = limits();
    assert_eq!((actual.rlim_cur, actual.rlim_max), (cap, cap));
}

pub(super) fn child(role: &str) {
    let inherited = limits();
    assert_eq!((inherited.rlim_cur, inherited.rlim_max), (STARTUP, STARTUP));
    // Reserve only. Never touch the pages if the launcher regresses.
    assert!(
        Vec::<u8>::new()
            .try_reserve_exact(STARTUP as usize)
            .is_err()
    );
    let large = role == "as-large";
    let tenant = Tenant {
        base: 1,
        max: 1,
        weight: 1,
        queue: 0,
        routes: vec![1],
    };
    let pool = AdaptivePool::new(1, vec![1], vec![tenant]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let grant = Lookup::new(pool, 0, 0, deadline.into(), "demo", move |_| async move {
        restrict_growth();
        if large {
            // Prove denial independently of which V8 guard fires first.
            let mut probe = Vec::<u8>::new();
            assert!(probe.try_reserve_exact(256 * 1024 * 1024).is_err());
            emit(LIMITED);
        }
        Ok(41)
    });
    let source = r#"export default async function run(ctx) {
        const value = await ctx.tools.lookup('demo');
        try {
            const bytes = new Uint8Array(ctx.input * 1024 * 1024);
            bytes.fill(1);
            return value + bytes[bytes.length - 1];
        } catch (error) {
            if (error instanceof RangeError) return -1;
            throw error;
        }
    }"#;
    let value = execute_with_heap_guard(
        Trust::Reviewed,
        source,
        if large { "256" } else { "1" },
        Some(grant),
        deadline,
    );
    if large {
        match value {
            Ok(tag) if tag == "-1" => std::process::exit(24),
            Err(Error::HeapLimit) => std::process::exit(25),
            _ => panic!("expected a controlled allocation rejection"),
        }
    }
    assert_eq!(value.unwrap(), "42");
    emit([0, 11, 1, 1, 1, 42]);
}

pub(super) fn check(pool: &AdaptivePool, rt: &tokio::runtime::Runtime) {
    let empty = pool.snapshot();
    for (generation, role, expected) in [(10, "as-large", None), (11, "as-small", Some(42))] {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut turn = Turn::new([0, generation, 1, 1, 1], deadline);
        let job = pool
            .try_start(0, 0, deadline.into(), || async {
                let (frame, success) = turn.run(role, None);
                if role == "as-large" {
                    assert_eq!(frame, Some(LIMITED));
                    assert!(!success);
                    assert_eq!(turn.accept(LIMITED, true), None);
                }
                Ok::<_, ()>(frame.and_then(|f| turn.accept(f, success)))
            })
            .unwrap();
        assert_eq!(rt.block_on(job).unwrap(), expected);
        assert_eq!(turn.key, None);
        assert_eq!(pool.snapshot(), empty);
    }
    println!(
        "address_space_fixture=startup_64GiB growth_64MiB rejected_256MiB recovered_1MiB pool=restored"
    );
}
