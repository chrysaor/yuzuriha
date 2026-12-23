#![forbid(unsafe_code)]
use std::io::{self, Read};
use vsock_probe::{Probe, request};

fn main() -> io::Result<()> {
    use std::os::unix::net::UnixListener;
    use std::process::Command;
    use std::time::Instant;

    let probe = match std::env::args().nth(1).as_deref() {
        #[cfg(target_os = "linux")]
        Some("guest") => return vsock_probe::guest(Probe::Increment, |n| Ok(n.wrapping_add(1))),
        Some("warm") => Probe::Warm,
        Some("v8") => Probe::Double,
        None => Probe::Increment,
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };

    let listener = UnixListener::bind("/run/guest.sock_5050")?;
    let mut bytes = [0; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let start = Instant::now();
    let mut vm = Command::new("/boot/firecracker")
        .args(["--no-api", "--config-file", "/boot/vm.json"])
        .spawn()?;
    let result = listener.accept().and_then(|(stream, _)| {
        let launch = start.elapsed();
        request(stream, probe, u64::from_be_bytes(bytes)).map(|times| (launch, times))
    });
    if result.is_err() {
        let _ = vm.kill();
    }
    let status = vm.wait()?;
    let (launch, times) = result?;
    if !status.success() {
        return Err(io::Error::other("Firecracker failed"));
    }
    if matches!(probe, Probe::Warm) {
        println!("launch_to_accept_us={}", launch.as_micros());
        for (turn, time) in times.iter().enumerate() {
            println!("turn={turn} exchange_us={}", time.as_micros());
        }
        println!("YUZURIHA_WARM_OK");
    }
    if matches!(probe, Probe::Double | Probe::Warm) {
        println!("YUZURIHA_V8_DOUBLE_OK");
    }
    println!("YUZURIHA_VSOCK_OK");
    Ok(())
}
