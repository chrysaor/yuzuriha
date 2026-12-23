//! One reviewed request per VM. The container watchdog covers the whole exchange.
#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

fn expect(input: &mut impl Read, expected: &[u8; 9]) -> io::Result<()> {
    let mut frame = [0; 9];
    input.read_exact(&mut frame)?;
    if frame != *expected {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn frame(tag: u8, value: u64) -> [u8; 9] {
    let mut bytes = [tag; 9];
    bytes[1..].copy_from_slice(&value.to_be_bytes());
    bytes
}

fn request(mut stream: impl Read + Write, challenge: u64) -> io::Result<()> {
    stream.write_all(&frame(b'Q', challenge))?;
    expect(&mut stream, &frame(b'R', challenge.wrapping_add(1)))?;
    // Keep the guest running until its response has reached the host.
    stream.write_all(&frame(b'A', challenge))
}

#[cfg(any(target_os = "linux", test))]
fn respond(mut stream: impl Read + Write) -> io::Result<()> {
    let mut tag = [0];
    stream.read_exact(&mut tag)?;
    if tag != *b"Q" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = [0; 8];
    stream.read_exact(&mut bytes)?;
    let challenge = u64::from_be_bytes(bytes);
    stream.write_all(&frame(b'R', challenge.wrapping_add(1)))?;
    expect(&mut stream, &frame(b'A', challenge))
}

#[cfg(target_os = "linux")]
fn guest() -> io::Result<()> {
    use socket2::{Domain, SockAddr, Socket, Type};
    let socket = Socket::new(Domain::VSOCK, Type::STREAM, None)?;
    socket.connect(&SockAddr::vsock(2, 5050))?;
    respond(socket)
}

fn main() -> io::Result<()> {
    use std::os::unix::net::UnixListener;
    use std::process::Command;

    #[cfg(target_os = "linux")]
    if std::env::args().nth(1).as_deref() == Some("guest") {
        return guest();
    }

    let listener = UnixListener::bind("/run/guest.sock_5050")?;
    let mut bytes = [0; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let mut vm = Command::new("/boot/firecracker")
        .args(["--no-api", "--config-file", "/boot/vm.json"])
        .spawn()?;
    let result = listener
        .accept()
        .and_then(|(stream, _)| request(stream, u64::from_be_bytes(bytes)));
    if result.is_err() {
        let _ = vm.kill();
    }
    let status = vm.wait()?;
    result?;
    if !status.success() {
        return Err(io::Error::other("Firecracker failed"));
    }
    println!("YUZURIHA_VSOCK_OK");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    fn pair() -> (UnixStream, UnixStream) {
        let pair = UnixStream::pair().unwrap();
        for stream in [&pair.0, &pair.1] {
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
        }
        pair
    }

    #[test]
    fn round_trip_including_wraparound() {
        for challenge in [0x0102030405060708, u64::MAX] {
            let (host, guest) = pair();
            let worker = std::thread::spawn(move || respond(guest));
            request(host, challenge).unwrap();
            worker.join().unwrap().unwrap();
        }
    }

    #[test]
    fn host_rejects_bad_tag_stale_result_and_truncation_without_ack() {
        for reply in [
            &frame(b'Q', 42)[..],
            &frame(b'R', 41),
            &frame(b'R', 42)[..8],
        ] {
            let (host, mut peer) = pair();
            peer.write_all(reply).unwrap();
            peer.shutdown(std::net::Shutdown::Write).unwrap();
            assert!(request(host, 41).is_err());
            let mut sent = Vec::new();
            peer.read_to_end(&mut sent).unwrap();
            assert_eq!(sent, frame(b'Q', 41));
        }
    }

    #[test]
    fn guest_rejects_unknown_request_before_sending_a_result() {
        let (mut host, guest) = pair();
        host.write_all(b"X").unwrap();
        host.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(
            respond(guest).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(host.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn guest_requires_matching_ack() {
        let (mut host, guest) = pair();
        host.write_all(&frame(b'Q', 1)).unwrap();
        host.write_all(&frame(b'A', 2)).unwrap();
        assert_eq!(
            respond(guest).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
