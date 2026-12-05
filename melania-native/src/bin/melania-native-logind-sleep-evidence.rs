//! Diagnostic for the disposable QEMU guest. It never requests sleep.
use calloop::{channel::Event, EventLoop};
use melania_native::{
    native_sleep_dispatch::{spawn_system_sleep_dispatch, SleepDispatch},
    native_system_sleep::SleepClockSample,
};
use std::io::Write;

type Error = Box<dyn std::error::Error + Send + Sync>;

enum State {
    Starting,
    Armed,
    Prepared(SleepClockSample),
    Complete,
}

fn handle(state: &mut State, event: Event<SleepDispatch>) -> Result<(), Error> {
    match (event, &*state) {
        (Event::Msg(SleepDispatch::Armed), State::Starting) => {
            println!("MELANIA_NATIVE_LOGIND_DELAY_HELD=true");
            println!("MELANIA_NATIVE_SLEEP_EVIDENCE_WATCHING=true");
            std::io::stdout().flush()?;
            *state = State::Armed;
        }
        (Event::Msg(SleepDispatch::Preparing(prepare)), State::Armed) => {
            let before = prepare.notice().clock.ok_or("no clock bracket at logind preparation")?;
            println!("MELANIA_NATIVE_LOGIND_PREPARE=true");
            // This probe has no GPU or input clients. The real compositor
            // must quiesce those before calling finish_quiescing.
            prepare.finish_quiescing()?;
            println!("MELANIA_NATIVE_LOGIND_DELAY_RELEASED=true");
            std::io::stdout().flush()?;
            *state = State::Prepared(before);
        }
        (Event::Msg(SleepDispatch::Resumed(resume)), State::Prepared(before)) => {
            let after = resume.clock.ok_or("no clock bracket at logind wake")?;
            let min_ns = before.proven_gap_ns(after).ok_or("no kernel sleep between logind signals")?;
            if !(1_000_000_000..30_000_000_000).contains(&min_ns) {
                return Err("logind signals did not bracket the expected guest sleep".into());
            }
            println!("MELANIA_NATIVE_LOGIND_RESUME=true");
            println!("MELANIA_NATIVE_KERNEL_SLEEP_MIN_NS={min_ns}");
            *state = State::Complete;
        }
        (Event::Closed, State::Complete) => {},
        (Event::Msg(SleepDispatch::Failed(error)), _) => return Err(error.into()),
        _ => return Err("logind event source closed or reported an unexpected transition".into()),
    }
    Ok(())
}

fn observe() -> Result<(), Error> {
    if !matches!(std::env::var("MELANIA_QEMU_SYSTEM_SLEEP").as_deref(), Ok("YES_DISPOSABLE_QEMU")) {
        return Err("disposable QEMU opt-in required".into());
    }
    let vendor = std::fs::read_to_string("/sys/class/dmi/id/sys_vendor").unwrap_or_default();
    let model = std::fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
    if ![vendor, model].iter().any(|name| name.contains("QEMU") || name.contains("Bochs")) {
        return Err("not the disposable ACPI guest".into());
    }

    let mut reactor = EventLoop::<(State, Option<Error>)>::try_new()?;
    let (_lifetime, events) = spawn_system_sleep_dispatch()?;
    reactor.handle().insert_source(events, |event, _, (state, failure)| {
        if failure.is_none() {
            *failure = handle(state, event).err();
        }
    }).map_err(|_| "could not register logind event source")?;
    let mut state = (State::Starting, None);
    loop {
        reactor.dispatch(None, &mut state)?;
        if let Some(error) = state.1.take() {
            return Err(error);
        }
        if matches!(state.0, State::Complete) { break; }
    }

    Ok(())
}

fn main() {
    if let Err(error) = observe() {
        eprintln!("logind evidence: {error}");
        std::process::exit(1);
    }
}
