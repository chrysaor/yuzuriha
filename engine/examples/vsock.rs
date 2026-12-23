//! One reviewed module. No source text or trust policy comes from the socket.
#[cfg(any(target_os = "linux", test))]
fn double(input: u64) -> std::io::Result<u64> {
    use std::io::Error;
    use yuzuriha_engine::{Trust, execute};

    let json = execute(
        Trust::Reviewed,
        include_str!("double.ts"),
        &input.to_string(),
    )
    .map_err(|_| Error::other("reviewed V8 execution failed"))?;
    serde_json::from_str(&json).map_err(Error::other)
}

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    vsock_probe::guest(vsock_probe::Probe::Double, double)
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("requires a Linux Firecracker guest");
    std::process::ExitCode::FAILURE
}

#[test]
fn reviewed_module_preserves_exact_results() {
    for input in [0, 21, (1 << 52) - 1] {
        assert_eq!(double(input).unwrap(), input * 2);
    }
}
