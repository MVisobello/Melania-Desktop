//! Diagnostic for the disposable QEMU guest. It never requests sleep.
use melania_native::native_logind_sleep::LogindSleepSignals;
use std::io::Write;

async fn observe() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if !matches!(std::env::var("MELANIA_QEMU_SYSTEM_SLEEP").as_deref(), Ok("YES_DISPOSABLE_QEMU")) {
        return Err("disposable QEMU opt-in required".into());
    }
    let vendor = std::fs::read_to_string("/sys/class/dmi/id/sys_vendor").unwrap_or_default();
    let model = std::fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
    if ![vendor, model].iter().any(|name| name.contains("QEMU") || name.contains("Bochs")) {
        return Err("not the disposable ACPI guest".into());
    }

    let mut signal = LogindSleepSignals::connect_system().await?;
    if signal.initial().preparing {
        return Err("logind is already preparing for sleep".into());
    }
    let delay = signal.acquire_delay().await?;
    println!("MELANIA_NATIVE_LOGIND_DELAY_HELD=true");
    println!("MELANIA_NATIVE_SLEEP_EVIDENCE_WATCHING=true");
    std::io::stdout().flush()?;

    let prepare = signal.next().await?;
    if !prepare.preparing {
        return Err("wake arrived before the logind prepare signal".into());
    }
    let before = prepare.clock.ok_or("no clock bracket at logind preparation")?;
    println!("MELANIA_NATIVE_LOGIND_PREPARE=true");
    delay.release();
    println!("MELANIA_NATIVE_LOGIND_DELAY_RELEASED=true");
    std::io::stdout().flush()?;

    let resume = signal.next().await?;
    if resume.preparing {
        return Err("another preparation arrived before the logind wake signal".into());
    }
    let after = resume.clock.ok_or("no clock bracket at logind wake")?;
    let min_ns = before.proven_gap_ns(after).ok_or("no kernel sleep between logind signals")?;
    if !(1_000_000_000..30_000_000_000).contains(&min_ns) {
        return Err("logind signals did not bracket the expected guest sleep".into());
    }
    println!("MELANIA_NATIVE_LOGIND_RESUME=true");
    println!("MELANIA_NATIVE_KERNEL_SLEEP_MIN_NS={min_ns}");
    Ok(())
}

fn main() {
    if let Err(error) = futures_lite::future::block_on(observe()) {
        eprintln!("logind evidence: {error}");
        std::process::exit(1);
    }
}
