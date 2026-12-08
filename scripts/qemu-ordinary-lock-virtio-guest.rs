//! Disposable guest fixture only. Exercises the real private virtio file;
//! imports neither the compositor nor PAM/Wayland/DRM state.
#[path = "../melania-native/src/qemu_ordinary_lock_echo.rs"]
mod qemu_ordinary_lock_echo;
use qemu_ordinary_lock_echo::{EchoChannel, EchoError};
use std::{fs, io::{Read, Write}, time::{Duration, Instant}};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let model = fs::read_to_string("/sys/class/dmi/id/product_name")?;
    let vendor = fs::read_to_string("/sys/class/dmi/id/sys_vendor")?;
    if ![model.as_str(), vendor.as_str()].iter().any(|id| id.contains("QEMU") || id.contains("Bochs")) {
        return Err("not a disposable QEMU guest".into());
    }
    let mut random = fs::File::open("/dev/urandom")?;
    let mut used = Vec::new();
    for case in ["exact", "static", "truncated", "stale", "overlength"] {
        let channel = EchoChannel::open_private()?;
        let mut nonce = [0;16];
        random.read_exact(&mut nonce)?;
        if nonce == [0;16] || used.contains(&nonce) {
            return Err("zero or repeated one-shot nonce".into());
        }
        used.push(nonce);
        let tag: String = nonce.iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
        let deadline = Instant::now() + Duration::from_secs(8);
        println!("MELANIA_LOCK_VIRTIO_READY={case} nonce={tag}");
        std::io::stdout().flush()?;
        let receipt = channel.receive(nonce, deadline);
        let result = match (case, receipt) {
            ("exact", Ok(proof)) => {
                if proof.into_nonce() != nonce || Instant::now() >= deadline {
                    return Err("echo did not match fresh nonce before deadline".into());
                }
                "exact_eof"
            }
            ("static" | "stale", Err(EchoError::Mismatch)) => "mismatch",
            ("truncated", Err(EchoError::Truncated)) => "truncated",
            ("overlength", Err(EchoError::Overlength)) => "overlength",
            (_, bad) => return Err(format!("unexpected {case} outcome: {bad:?}").into()),
        };
        println!("MELANIA_LOCK_VIRTIO_RESULT={case} outcome={result}");
        std::io::stdout().flush()?;
    }
    println!("MELANIA_LOCK_VIRTIO_GUEST_EXIT=0");
    std::io::stdout().flush()?;
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("MELANIA_LOCK_VIRTIO_FAIL={error}");
        std::process::exit(1);
    }
}
