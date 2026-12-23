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

#[cfg(all(target_os = "linux", feature = "isolate-probe"))]
fn measure(prefill: bool) -> std::io::Result<()> {
    use std::io::Error;
    use std::time::{Duration, Instant};
    use yuzuriha_engine::isolate_probe::Batch;

    let start = Instant::now();
    let mut batch = Batch::new(prefill).map_err(Error::other)?;
    let setup = start.elapsed();
    let mut samples = Vec::with_capacity(16);
    vsock_probe::guest(vsock_probe::Probe::Warm, |input| {
        let (answer, creation) = batch
            .turn(input, Instant::now() + Duration::from_secs(5))
            .inspect_err(|e| eprintln!("isolate turn: {e}"))
            .map_err(Error::other)?;
        samples.push(creation);
        Ok(answer)
    })?;
    // Keep console output outside every measured exchange.
    println!("prefill={prefill} setup_us={}", setup.as_micros());
    for (turn, creation) in samples.iter().enumerate() {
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
        Some("demand") => return measure(false),
        #[cfg(feature = "isolate-probe")]
        Some("stock") => return measure(true),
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
