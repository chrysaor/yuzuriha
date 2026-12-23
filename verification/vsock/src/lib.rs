//! Bounded, serial requests in one reviewed domain. The container watchdog covers the whole exchange.
#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

const LIMIT: u64 = 1 << 52;
const WARM_TURNS: usize = 16;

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
    Warm,
}

impl Probe {
    pub fn turns(self) -> usize {
        match self {
            Self::Warm => WARM_TURNS,
            _ => 1,
        }
    }

    fn tag(self) -> u8 {
        match self {
            Self::Increment => b'Q',
            Self::Double => b'D',
            Self::Warm => b'W',
        }
    }
}

pub fn request(
    mut stream: impl Read + Write,
    probe: Probe,
    seed: u64,
) -> io::Result<Vec<Duration>> {
    // Reserve the low four bits for the turn in a warm session.
    let base = match probe {
        Probe::Increment => seed,
        Probe::Double => seed % LIMIT,
        Probe::Warm => (seed % LIMIT) & !(WARM_TURNS as u64 - 1),
    };
    let mut times = Vec::with_capacity(probe.turns());
    for turn in 0..probe.turns() {
        let challenge = base + turn as u64;
        let expected = match probe {
            Probe::Increment => challenge.wrapping_add(1),
            Probe::Double | Probe::Warm => challenge * 2,
        };
        let start = Instant::now();
        stream.write_all(&frame(probe.tag(), challenge))?;
        expect(&mut stream, &frame(b'R', expected))?;
        stream.write_all(&frame(b'A', challenge))?;
        times.push(start.elapsed());
    }
    Ok(times)
}

#[cfg(any(target_os = "linux", test))]
fn respond(
    mut stream: impl Read + Write,
    probe: Probe,
    mut run: impl FnMut(u64) -> io::Result<u64>,
) -> io::Result<()> {
    let mut base = 0;
    for turn in 0..probe.turns() {
        let mut tag = [0];
        stream.read_exact(&mut tag)?;
        if tag != [probe.tag()] {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = [0; 8];
        stream.read_exact(&mut bytes)?;
        let challenge = u64::from_be_bytes(bytes);
        if !matches!(probe, Probe::Increment) && challenge >= LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if matches!(probe, Probe::Warm) {
            if turn == 0 {
                base = challenge & !(WARM_TURNS as u64 - 1);
            }
            if challenge != base + turn as u64 {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        stream.write_all(&frame(b'R', run(challenge)?))?;
        expect(&mut stream, &frame(b'A', challenge))?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn guest(probe: Probe, run: impl FnMut(u64) -> io::Result<u64>) -> io::Result<()> {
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

    #[test]
    fn warm_session_uses_consecutive_exact_inputs_and_stops_at_its_bound() {
        let (host, guest) = pair();
        let worker = std::thread::spawn(move || {
            let mut seen = Vec::new();
            respond(guest, Probe::Warm, |n| {
                seen.push(n);
                Ok(n * 2)
            })
            .unwrap();
            seen
        });
        let times = request(host, Probe::Warm, u64::MAX).unwrap();
        assert_eq!(times.len(), 16);
        assert_eq!(
            worker.join().unwrap(),
            (LIMIT - 16..LIMIT).collect::<Vec<_>>()
        );
    }

    #[test]
    fn stale_warm_reply_ends_the_session_without_ack_or_retry() {
        let (host, mut peer) = pair();
        peer.write_all(&frame(b'R', 64)).unwrap();
        peer.write_all(&frame(b'R', 64)).unwrap();
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(
            request(host, Probe::Warm, 32).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let mut sent = Vec::new();
        peer.read_to_end(&mut sent).unwrap();
        assert_eq!(
            sent,
            [frame(b'W', 32), frame(b'A', 32), frame(b'W', 33)].concat()
        );
    }

    #[test]
    fn warm_guest_rejects_bad_ack_replay_gaps_and_changed_session_before_execution() {
        for (ack, next) in [(33, None), (32, Some(32)), (32, Some(34)), (32, Some(49))] {
            let (mut host, guest) = pair();
            host.write_all(&frame(b'W', 32)).unwrap();
            host.write_all(&frame(b'A', ack)).unwrap();
            if let Some(n) = next {
                host.write_all(&frame(b'W', n)).unwrap();
            }
            host.shutdown(std::net::Shutdown::Write).unwrap();
            let mut seen = Vec::new();
            let result = respond(guest, Probe::Warm, |n| {
                seen.push(n);
                Ok(n * 2)
            });
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
            assert_eq!(seen, [32]);
        }
    }

    #[test]
    fn warm_guest_never_retries_a_failed_turn() {
        let (mut host, guest) = pair();
        host.write_all(&frame(b'W', 32)).unwrap();
        host.write_all(&frame(b'A', 32)).unwrap();
        host.write_all(&frame(b'W', 33)).unwrap();
        host.shutdown(std::net::Shutdown::Write).unwrap();
        let mut seen = Vec::new();
        let result = respond(guest, Probe::Warm, |n| {
            seen.push(n);
            if n == 33 {
                return Err(io::Error::other("failed turn"));
            }
            Ok(n * 2)
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Other);
        assert_eq!(seen, [32, 33]);
        let mut sent = Vec::new();
        host.read_to_end(&mut sent).unwrap();
        assert_eq!(sent, frame(b'R', 64));
    }
}
