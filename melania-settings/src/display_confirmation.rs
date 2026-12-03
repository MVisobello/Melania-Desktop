//! Rollback runs outside the GTK process. Closing or losing Settings closes
//! the private decision pipe and cannot silently accept a provisional mode.
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};

pub(crate) const HELPER_ARG: &str = "--melania-display-confirm-helper";
const DISPLAY_CONFIRM_TIMEOUT: Duration = Duration::from_secs(50);
const MICROSECONDS_PER_SECOND: i64 = 1_000_000;
pub(crate) type Result<T> = std::result::Result<T, String>;

pub(crate) enum ChangeEvent {
    Applied(i64),
    Finished(Result<&'static str>),
}

fn keep_decision<R: Read + Send + 'static>(mut pipe: R, deadline: Instant) -> bool {
    let (tx, rx) = mpsc::sync_channel(1);
    // The parent can stay silent: elapsed time is enforced independently.
    // If still blocked when the helper exits, the process closes the reader.
    std::thread::spawn(move || {
        let mut byte = [0];
        let keep = pipe.read_exact(&mut byte).is_ok() && byte[0] == b'K';
        let _ = tx.send(keep);
    });
    let keep = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or(false);
    keep && Instant::now() < deadline
}

fn write_line(writer: &mut impl Write, line: &str) -> io::Result<()> {
    writeln!(writer, "{line}")?;
    writer.flush()
}

fn run_helper(args: &[String], out: &mut impl Write) -> Result<&'static str> {
    let [name, mode, scale, x, y, orientation] = args else {
        return Err("Richiesta configurazione non valida".into());
    };
    if !melania_services::sleep_session_allowed(|key| std::env::var(key).ok()) {
        return Err("Sessione non autorizzata".into());
    }
    let scale = scale.parse::<f64>().map_err(|_| "Scala non valida")?;
    let x = x.parse::<i32>().map_err(|_| "Posizione non valida")?;
    let y = y.parse::<i32>().map_err(|_| "Posizione non valida")?;
    // The installed Labwc launcher supplies a private same-user runtime
    // directory and a session-specific IPC socket. Reopening Settings cannot
    // overlap a still-running rollback from that same graphical session.
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or("Runtime assente")?);
    let control = PathBuf::from(std::env::var_os("MELANIA_CONTROL_SOCKET").ok_or("Sessione non disponibile")?);
    let meta = runtime.symlink_metadata().map_err(|e| e.to_string())?;
    if !runtime.is_absolute() || !meta.is_dir() || meta.mode() & 0o077 != 0
        || control.parent() != Some(&runtime)
        || !control.file_name().and_then(|n| n.to_str()).is_some_and(|n|
            n.strip_prefix("melania-labwc-").and_then(|n| n.strip_suffix(".sock"))
                .is_some_and(|i| !i.is_empty() && i.bytes().all(|c| c.is_ascii_digit())))
    {
        return Err("Sessione Schermo non verificata".into());
    }
    let lock = std::fs::OpenOptions::new().create(true).write(true).truncate(false)
        .mode(0o600).open(control.with_extension("display-confirm.lock")).map_err(|e| e.to_string())?;
    lock.try_lock().map_err(|_| "Un altro cambio schermo è in corso")?;
    let old = melania_services::apply_display_mode(name, mode, scale, (x, y), orientation)
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + DISPLAY_CONFIRM_TIMEOUT;
    // GLib monotonic time is the same system clock in both processes.
    let prompt_deadline = gtk::glib::monotonic_time() + DISPLAY_CONFIRM_TIMEOUT.as_secs() as i64 * MICROSECONDS_PER_SECOND;
    if write_line(out, &format!("APPLIED {prompt_deadline}")).is_ok()
        && keep_decision(io::stdin(), deadline)
    {
        return Ok("kept");
    }
    melania_services::restore_display_mode(&old).map_err(|e| e.to_string())?;
    Ok("restored")
}

pub(crate) fn helper_main(args: &[String]) -> bool {
    let mut out = io::stdout().lock();
    match run_helper(args, &mut out) {
        Ok(status) => {
            // A disconnected GTK is normal when rollback was triggered by EOF.
            let _ = write_line(&mut out, status);
            true
        }
        Err(error) => {
            let error: String = error.chars().filter(|c| !c.is_control()).take(500).collect();
            let _ = write_line(&mut out, &format!("ERROR {error}"));
            false
        }
    }
}

fn read_message(reader: &mut BufReader<impl Read>) -> Result<String> {
    let mut line = String::new();
    reader.take(4096).read_line(&mut line).map_err(|e| e.to_string())?;
    if !line.ends_with('\n') {
        return Err("Risposta del ripristino interrotta".into());
    }
    line.pop();
    Ok(line)
}

pub(crate) fn supervise(
    args: [String; 6],
    events: &Sender<ChangeEvent>,
    confirmation: Receiver<bool>,
) -> Result<&'static str> {
    let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
        .arg(HELPER_ARG).args(args).stdin(Stdio::piped()).stdout(Stdio::piped())
        .spawn().map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut pipe = child.stdin.take().expect("piped stdin");
    let result = (|| {
        let first = read_message(&mut reader)?;
        let value = first.strip_prefix("APPLIED ").ok_or_else(||
            first.strip_prefix("ERROR ").unwrap_or("Risposta configurazione non valida").to_owned())?;
        let deadline = value.parse::<i64>().map_err(|_| "Scadenza configurazione non valida")?;
        let now = gtk::glib::monotonic_time();
        let delta = deadline.saturating_sub(now);
        if (1..=50 * MICROSECONDS_PER_SECOND).contains(&delta)
            && events.send(ChangeEvent::Applied(deadline)).is_ok()
            && confirmation.recv_timeout(Duration::from_micros(delta as u64)).unwrap_or(false)
            && gtk::glib::monotonic_time() < deadline
        {
            // No other actor can keep a mode through this pipe.
            let _ = pipe.write_all(b"K");
        }
        drop(pipe);
        match read_message(&mut reader)?.as_str() {
            "kept" => Ok("kept"),
            "restored" => Ok("restored"),
            error => Err(error.strip_prefix("ERROR ").unwrap_or("Ripristino non confermato").to_owned()),
        }
    })();
    let status = child.wait().map_err(|e| e.to_string())?;
    match (status.success(), result) {
        (true, Ok(outcome)) => Ok(outcome),
        (_, Err(error)) => Err(error),
        (false, Ok(_)) => Err("Processo di ripristino terminato in errore".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_keep_byte_before_the_deadline_confirms() {
        let soon = || Instant::now() + Duration::from_secs(2);
        assert!(keep_decision(&b"K"[..], soon()));
        assert!(!keep_decision(&b"R"[..], soon()));
        assert!(!keep_decision(&b""[..], soon())); // parent closed or crashed
        assert!(!keep_decision(&b"K"[..], Instant::now() - Duration::from_secs(1)));
    }
    #[test]
    fn silent_parent_cannot_extend_the_deadline() {
        struct Slow;
        impl Read for Slow {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                std::thread::sleep(Duration::from_millis(100));
                buf[0] = b'K';
                Ok(1)
            }
        }
        assert!(!keep_decision(Slow, Instant::now() + Duration::from_millis(10)));
    }
}
