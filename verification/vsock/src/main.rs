#![forbid(unsafe_code)]
use std::io::{self, Read};
use vsock_probe::{Probe, request};

fn main() -> io::Result<()> {
    use std::os::unix::net::UnixListener;
    use std::process::Command;

    let probe = match std::env::args().nth(1).as_deref() {
        #[cfg(target_os = "linux")]
        Some("guest") => return vsock_probe::guest(Probe::Increment, |n| Ok(n.wrapping_add(1))),
        Some("v8") => Probe::Double,
        None => Probe::Increment,
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };

    let listener = UnixListener::bind("/run/guest.sock_5050")?;
    let mut bytes = [0; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let mut vm = Command::new("/boot/firecracker")
        .args(["--no-api", "--config-file", "/boot/vm.json"])
        .spawn()?;
    let result = listener
        .accept()
        .and_then(|(stream, _)| request(stream, probe, u64::from_be_bytes(bytes)));
    if result.is_err() {
        let _ = vm.kill();
    }
    let status = vm.wait()?;
    result?;
    if !status.success() {
        return Err(io::Error::other("Firecracker failed"));
    }
    if matches!(probe, Probe::Double) {
        println!("YUZURIHA_V8_DOUBLE_OK");
    }
    println!("YUZURIHA_VSOCK_OK");
    Ok(())
}
