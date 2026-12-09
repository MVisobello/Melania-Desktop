//! One-shot private ordinary-lock QEMU evidence transport (Linux x86_64).
//! The read side cannot authenticate, unlock, signal Wayland, or authorize
//! display. Success only returns bytes for the still-pending typed KMS gate.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::{FileTypeExt, OpenOptionsExt},
    path::Path,
    thread,
    time::{Duration, Instant},
};

const DEVICE: &str = "/dev/virtio-ports/org.melania.qemu.ordinary-lock-proof";
// Linux x86_64 ABI; this isolated fixture is not a portable session entry.
const O_NONBLOCK: i32 = 0o4000;
const O_NOFOLLOW: i32 = 0o400000;
const MIN_TICK: Duration = Duration::from_millis(2);
const MAX_WAIT: Duration = Duration::from_secs(8);
const PACKET_LEN: usize = 17;

#[derive(Debug)]
pub(super) struct EchoProof([u8; 16]);
impl EchoProof {
    pub(super) fn into_nonce(self) -> [u8; 16] { self.0 }
}

#[derive(Debug)]
pub(super) enum EchoError {
    NotOptedIn,
    UnsafeDevice,
    InvalidNonce,
    Timeout,
    Truncated,
    Mismatch,
    Overlength,
    Io(io::Error),
}

impl std::fmt::Display for EchoError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(out, "ordinary lock echo I/O: {error}"),
            other => write!(out, "ordinary lock echo: {other:?}"),
        }
    }
}
impl std::error::Error for EchoError {}

pub(super) struct EchoChannel(File);
impl EchoChannel {
    /// Only call inside the existing disposable-QEMU + dedicated-VT gate.
    /// The caller still owns/verifies the active DRM lease and authorizes
    /// knowledge of the independent host observer, not this device.
    pub(super) fn open_private() -> Result<Self, EchoError> {
        if std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_LOCK").as_deref()
            != Ok("YES_DISPOSABLE_QEMU")
        {
            return Err(EchoError::NotOptedIn);
        }
        let target = fs::canonicalize(DEVICE).map_err(EchoError::Io)?;
        let name = target.file_name().and_then(|v| v.to_str()).ok_or(EchoError::UnsafeDevice)?;
        if target.parent() != Some(Path::new("/dev")) || !is_virtio_name(name) {
            return Err(EchoError::UnsafeDevice);
        }
        let file = OpenOptions::new().read(true).custom_flags(O_NONBLOCK | O_NOFOLLOW)
            .open(&target).map_err(EchoError::Io)?;
        if !file.metadata().map_err(EchoError::Io)?.file_type().is_char_device() {
            return Err(EchoError::UnsafeDevice);
        }
        Ok(Self(file))
    }

    /// Consumes the channel: one host connection, one `P`+16-byte echo,
    /// followed by end-of-stream. A reconnect is not part of this exchange.
    /// Use the original gate deadline, never a new timeout after capture.
    pub(super) fn receive(self, expected: [u8; 16], deadline: Instant)
        -> Result<EchoProof, EchoError>
    {
        read_echo(self.0, expected, deadline)
    }
}

fn is_virtio_name(name: &str) -> bool {
    name.strip_prefix("vport").and_then(|suffix| suffix.split_once('p'))
        .is_some_and(|(dev, port)| !dev.is_empty() && !port.is_empty()
            && dev.bytes().all(|c| c.is_ascii_digit())
            && port.bytes().all(|c| c.is_ascii_digit()))
}

/// The actual device and the test socket are both opened nonblocking.
/// Virtio-console can return zero before the host connects. After receiving
/// any byte zero instead terminates the current connection; accept only the
/// complete frame. Reading up to byte 18 distinguishes a matching prefix
/// plus queued suffix from a complete packet without unbounded buffering.
fn read_echo(mut channel: impl Read, expected: [u8; 16], deadline: Instant)
    -> Result<EchoProof, EchoError>
{
    if expected == [0; 16] { return Err(EchoError::InvalidNonce); }
    let started = Instant::now();
    let deadline = deadline.min(started + MAX_WAIT);
    let mut packet = [0; PACKET_LEN + 1];
    let mut expected_packet = [b'P'; PACKET_LEN];
    expected_packet[1..].copy_from_slice(&expected);
    let mut received = 0;
    loop {
        if Instant::now() >= deadline { return Err(EchoError::Timeout); }
        match channel.read(&mut packet[received..]) {
            Ok(0) if received > 0 => {
                if received != PACKET_LEN { return Err(EchoError::Truncated); }
                if Instant::now() >= deadline { return Err(EchoError::Timeout); }
                return Ok(EchoProof(expected));
            }
            Ok(0) => {}
            Ok(count) => {
                received += count;
                if received > PACKET_LEN { return Err(EchoError::Overlength); }
                if packet[..received] != expected_packet[..received] { return Err(EchoError::Mismatch); }
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {},
            Err(error) => return Err(EchoError::Io(error)),
        }
        let remain = deadline.saturating_duration_since(Instant::now());
        thread::sleep(remain.min(MIN_TICK));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, net::Shutdown, os::unix::net::UnixStream};

    const NONCE: [u8; 16] = [17; 16];
    fn packet() -> Vec<u8> { [b"P".as_slice(), &NONCE].concat() }
    fn pair() -> (UnixStream, UnixStream) {
        let (reader, writer) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        (reader, writer)
    }
    fn send_and_close(payload: &[u8]) -> Result<EchoProof, EchoError> {
        let (reader, mut writer) = pair();
        writer.write_all(payload).unwrap();
        writer.shutdown(Shutdown::Write).unwrap();
        read_echo(reader, NONCE, Instant::now() + Duration::from_secs(1))
    }
    #[test]
    fn exact_fresh_echo_then_eof() {
        assert_eq!(send_and_close(&packet()).unwrap().into_nonce(), NONCE);
    }
    #[test]
    fn fragmented_echo_and_late_extra_byte_are_distinguished() {
        for extra in [false, true] {
            let (reader, mut writer) = pair();
            let sender = thread::spawn(move || {
                let frame = packet();
                writer.write_all(&frame[..5]).unwrap();
                thread::sleep(Duration::from_millis(8));
                writer.write_all(&frame[5..]).unwrap();
                if extra {
                    thread::sleep(Duration::from_millis(8));
                    writer.write_all(b"!").unwrap();
                }
                let shut = writer.shutdown(Shutdown::Write);
                if !extra { shut.unwrap(); } // invalid packet permits early reader close
            });
            let receipt = read_echo(reader, NONCE, Instant::now() + Duration::from_secs(2));
            sender.join().unwrap();
            if extra { assert!(matches!(receipt, Err(EchoError::Overlength))); }
            else { assert_eq!(receipt.unwrap().into_nonce(), NONCE); }
        }
    }
    #[test]
    fn static_truncated_wrong_and_replayed_packets_fail() {
        let bytes = packet();
        assert!(matches!(send_and_close(b"p"), Err(EchoError::Mismatch)));
        assert!(matches!(send_and_close(&bytes[..16]), Err(EchoError::Truncated)));
        let forged = [b"P".as_slice(), &[18; 16]].concat();
        assert!(matches!(send_and_close(&forged), Err(EchoError::Mismatch)));
        let twice = [bytes.as_slice(), bytes.as_slice()].concat();
        assert!(matches!(send_and_close(&twice), Err(EchoError::Overlength)));
    }
    #[test]
    fn missing_eof_or_expired_gate_cannot_produce_a_receipt() {
        let (reader, mut writer) = pair();
        writer.write_all(&packet()).unwrap();
        let at = Instant::now() + Duration::from_millis(15);
        assert!(matches!(read_echo(reader, NONCE, at), Err(EchoError::Timeout)));
        let (reader, _writer) = pair();
        assert!(matches!(read_echo(reader, NONCE, Instant::now()), Err(EchoError::Timeout)));
        let (reader, mut writer) = pair();
        writer.write_all(&packet()).unwrap();
        writer.shutdown(Shutdown::Write).unwrap();
        assert!(matches!(read_echo(reader, [0;16], Instant::now()), Err(EchoError::InvalidNonce)));
    }
    #[test]
    fn runtime_entry_is_dedicated_and_tightly_named() {
        let _: fn() -> Result<EchoChannel, EchoError> = EchoChannel::open_private;
        let _: fn(EchoChannel, [u8; 16], Instant) -> Result<EchoProof, EchoError> = EchoChannel::receive;
        assert!(is_virtio_name("vport0p1"));
        assert!(!is_virtio_name("vportp1"));
        assert!(!is_virtio_name("vport0p"));
        assert!(!is_virtio_name("tty1"));
        assert!(!is_virtio_name("vport0p1p2"));
    }
}
