//! One reviewed module. No source text or trust policy comes from the socket.
#[cfg(any(target_os = "linux", test))]
mod fixture {
    use std::io;
    use std::time::{Duration, Instant};
    use yuzuriha_engine::{PreparedActor, Trust, execute};

    pub enum Module {
        PerTurn(&'static str),
        Prepared(PreparedActor),
    }

    impl Module {
        pub fn prepare() -> io::Result<Self> {
            PreparedActor::prepare(Trust::Reviewed, include_str!("warm.ts"))
                .map(Self::Prepared)
                .map_err(io::Error::other)
        }

        pub fn double(&self, input: u64) -> io::Result<u64> {
            let input = input.to_string();
            let json = match self {
                Self::PerTurn(source) => execute(Trust::Reviewed, source, &input),
                Self::Prepared(actor) => actor.execute_until(
                    Trust::Reviewed,
                    &input,
                    None,
                    Instant::now() + Duration::from_secs(5),
                ),
            }
            .map_err(io::Error::other)?;
            serde_json::from_str(&json).map_err(io::Error::other)
        }
    }
}

#[cfg(all(any(target_os = "linux", test), feature = "isolate-probe"))]
fn available_kib(info: &str) -> Option<u64> {
    let field = |name: &str| {
        let mut matches = info.lines().filter_map(|line| line.strip_prefix(name));
        let mut words = matches.next()?.split_whitespace();
        let value = words.next()?.parse::<u64>().ok()?;
        (words.next()? == "kB" && words.next().is_none() && matches.next().is_none())
            .then_some(value)
    };
    let available = field("MemAvailable:")?;
    (available <= field("MemTotal:")?).then_some(available)
}

#[cfg(all(target_os = "linux", feature = "isolate-probe"))]
fn measure(mode: &str) -> std::io::Result<()> {
    use std::io::Error;
    use std::time::{Duration, Instant};
    use yuzuriha_engine::isolate_probe::Batch;

    let start = Instant::now();
    let turns = vsock_probe::Probe::Warm.turns();
    let mut batch = match mode {
        "demand" => Batch::new(false),
        "stock" => Batch::new(true),
        "paired" => Batch::limited(turns, 2),
        "serial" => Batch::serial(turns),
        "background" => Batch::background(turns, None),
        "adaptive" => Batch::background(
            turns,
            Some(Box::new(|| {
                available_kib(&std::fs::read_to_string("/proc/meminfo").ok()?)
            })),
        ),
        _ => return Err(std::io::ErrorKind::InvalidInput.into()),
    }
    .map_err(Error::other)?;
    let setup = start.elapsed();
    let mut samples = Vec::with_capacity(turns);
    vsock_probe::guest(vsock_probe::Probe::Warm, |input| {
        let (answer, creation) = batch
            .turn(input, Instant::now() + Duration::from_secs(5))
            .inspect_err(|e| eprintln!("isolate turn: {e}"))
            .map_err(Error::other)?;
        samples.push((creation, batch.budget()));
        Ok(answer)
    })?;
    // Keep console output outside every measured exchange.
    println!(
        "prefill={} setup_us={}",
        mode != "demand",
        setup.as_micros()
    );
    println!("refill={mode}");
    for (turn, (creation, (target, available))) in samples.iter().enumerate() {
        println!(
            "budget={turn} target={target} available_kib={}",
            available.unwrap_or(0)
        );
        println!("slot={turn} runtime_us={}", creation.as_micros());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use fixture::Module;
    use vsock_probe::Probe;
    let (probe, module) = match std::env::args().nth(1).as_deref() {
        #[cfg(feature = "isolate-probe")]
        Some(mode @ ("demand" | "stock" | "background" | "serial" | "paired" | "adaptive")) => {
            return measure(mode);
        }
        Some("guest") => (Probe::Double, Module::PerTurn(include_str!("double.ts"))),
        Some("warm") => (Probe::Warm, Module::PerTurn(include_str!("warm.ts"))),
        Some("prepared") => {
            let start = std::time::Instant::now();
            let module = Module::prepare()?;
            println!("prepare_us={}", start.elapsed().as_micros());
            (Probe::Warm, module)
        }
        _ => return Err(std::io::ErrorKind::InvalidInput.into()),
    };
    vsock_probe::guest(probe, |input| {
        // Report the redacted category before closing the socket. The host
        // terminates the VM on EOF and may never see main's error message.
        module
            .double(input)
            .inspect_err(|error| eprintln!("guest execution: {error}"))
    })
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("requires a Linux Firecracker guest");
    std::process::ExitCode::FAILURE
}

#[test]
fn reviewed_module_preserves_exact_results() {
    use fixture::Module;
    for module in [
        Module::PerTurn(include_str!("double.ts")),
        Module::PerTurn(include_str!("warm.ts")),
        Module::prepare().unwrap(),
    ] {
        for input in [0, 21, (1 << 52) - 1] {
            assert_eq!(module.double(input).unwrap(), input * 2);
        }
    }
}

#[cfg(feature = "isolate-probe")]
#[test]
fn memory_requires_consistent_linux_samples() {
    let valid = "MemTotal: 524288 kB\nMemAvailable: 230000 kB\n";
    assert_eq!(available_kib(valid), Some(230000));
    for invalid in [
        String::new(),
        valid.replace("kB", "MB"),
        valid.replace("230000", "530000"),
        valid.replace("230000", "-1"),
        valid.repeat(2),
    ] {
        assert_eq!(available_kib(&invalid), None);
    }
}
