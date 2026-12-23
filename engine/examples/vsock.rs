//! One reviewed module. No source text or trust policy comes from the socket.
#[cfg(any(target_os = "linux", test))]
fn double(source: &str, input: u64) -> std::io::Result<u64> {
    use std::io::Error;
    use yuzuriha_engine::{Trust, execute};

    let json = execute(Trust::Reviewed, source, &input.to_string()).map_err(Error::other)?;
    serde_json::from_str(&json).map_err(Error::other)
}

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use vsock_probe::Probe;
    let (probe, source) = match std::env::args().nth(1).as_deref() {
        Some("guest") => (Probe::Double, include_str!("double.ts")),
        Some("warm") => (Probe::Warm, include_str!("warm.ts")),
        _ => return Err(std::io::ErrorKind::InvalidInput.into()),
    };
    vsock_probe::guest(probe, |input| {
        // Report the redacted category before closing the socket. The host
        // terminates the VM on EOF and may never see main's error message.
        double(source, input).inspect_err(|error| eprintln!("guest execution: {error}"))
    })
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("requires a Linux Firecracker guest");
    std::process::ExitCode::FAILURE
}

#[test]
fn reviewed_module_preserves_exact_results() {
    for source in [include_str!("double.ts"), include_str!("warm.ts")] {
        for input in [0, 21, (1 << 52) - 1] {
            assert_eq!(double(source, input).unwrap(), input * 2);
        }
    }
}
