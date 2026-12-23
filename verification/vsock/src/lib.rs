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

#[derive(Clone, Copy)]
pub enum Probe {
    Increment,
    Double,
}

impl Probe {
    fn tag(self) -> u8 {
        match self {
            Self::Increment => b'Q',
            Self::Double => b'D',
        }
    }
}

pub fn request(mut stream: impl Read + Write, probe: Probe, challenge: u64) -> io::Result<()> {
    let (challenge, expected) = match probe {
        Probe::Increment => (challenge, challenge.wrapping_add(1)),
        Probe::Double => {
            // Bound both input and doubled output to exact JavaScript integers.
            let input = challenge & ((1 << 52) - 1);
            (input, input * 2)
        }
    };
    stream.write_all(&frame(probe.tag(), challenge))?;
    expect(&mut stream, &frame(b'R', expected))?;
    // Keep the guest running until its response has reached the host.
    stream.write_all(&frame(b'A', challenge))
}

#[cfg(any(target_os = "linux", test))]
fn respond(
    mut stream: impl Read + Write,
    probe: Probe,
    run: impl FnOnce(u64) -> io::Result<u64>,
) -> io::Result<()> {
    let mut tag = [0];
    stream.read_exact(&mut tag)?;
    if tag != [probe.tag()] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = [0; 8];
    stream.read_exact(&mut bytes)?;
    let challenge = u64::from_be_bytes(bytes);
    if matches!(probe, Probe::Double) && challenge >= 1 << 52 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    stream.write_all(&frame(b'R', run(challenge)?))?;
    expect(&mut stream, &frame(b'A', challenge))
}

#[cfg(target_os = "linux")]
pub fn guest(probe: Probe, run: impl FnOnce(u64) -> io::Result<u64>) -> io::Result<()> {
    use socket2::{Domain, SockAddr, Socket, Type};
    let socket = Socket::new(Domain::VSOCK, Type::STREAM, None)?;
    socket.connect(&SockAddr::vsock(2, 5050))?;
    respond(socket, probe, run)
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
            let worker = std::thread::spawn(move || {
                respond(guest, Probe::Increment, |n| Ok(n.wrapping_add(1)))
            });
            request(host, Probe::Increment, challenge).unwrap();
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
            assert!(request(host, Probe::Increment, 41).is_err());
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
            respond(guest, Probe::Increment, |n| Ok(n.wrapping_add(1)))
                .unwrap_err()
                .kind(),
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
            respond(guest, Probe::Increment, |n| Ok(n.wrapping_add(1)))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn double_uses_exact_integer_range_and_rejects_increment_reply() {
        let (host, guest) = pair();
        let worker = std::thread::spawn(move || {
            respond(guest, Probe::Double, |n| {
                assert_eq!(n, (1 << 52) - 1);
                Ok(n + n)
            })
        });
        request(host, Probe::Double, u64::MAX).unwrap();
        worker.join().unwrap().unwrap();

        let (host, mut peer) = pair();
        peer.write_all(&frame(b'R', 22)).unwrap();
        assert_eq!(
            request(host, Probe::Double, 21).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn invalid_input_or_failed_execution_never_sends_a_result() {
        for input in [21, 1 << 52] {
            let (mut host, guest) = pair();
            host.write_all(&frame(b'D', input)).unwrap();
            let result = respond(guest, Probe::Double, |n| {
                assert_eq!(n, 21);
                Err(io::Error::other("execution failed"))
            });
            assert!(result.is_err());
            assert_eq!(host.read(&mut [0]).unwrap(), 0);
        }
    }
}
