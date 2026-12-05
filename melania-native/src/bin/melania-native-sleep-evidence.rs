//! Passive diagnostics. This process never commands the system to sleep,
//! changes system settings, opens seat devices or asserts session readiness.
use melania_native::native_system_sleep::SleepClockSample;
use std::{io::Write,time::{Duration,Instant}};

fn run()->Result<bool,Box<dyn std::error::Error>> {
    let mut args=std::env::args().skip(1);
    let secs=match (args.next(),args.next()) {
        (Some(value),None)=>value.parse::<u64>()?,
        _=>return Err("usage: melania-native-sleep-evidence <awake-seconds: 1..300>".into()),
    };
    if !(1..=300).contains(&secs) {return Err("awake-seconds must be in 1..300".into());}
    let mut before=SleepClockSample::read()?;
    let end=Instant::now()+Duration::from_secs(secs);
    println!("MELANIA_NATIVE_SLEEP_EVIDENCE_WATCHING=true");
    std::io::stdout().flush()?;
    loop {
        std::thread::sleep(Duration::from_millis(200));
        match SleepClockSample::read() {
            Ok(after)=>{
                if let Some(min_ns)=before.proven_gap_ns(after) {
                    println!("MELANIA_NATIVE_KERNEL_SLEEP_MIN_NS={min_ns}");
                    return Ok(true);
                }
                before=after;
            },
            // Retain the old sample; overscheduling is not evidence.
            Err(e) if e.kind()==std::io::ErrorKind::Interrupted=>{},
            Err(e)=>return Err(e.into()),
        }
        if Instant::now()>=end {break;}
    }
    println!("MELANIA_NATIVE_KERNEL_SLEEP_EVIDENCE=none");
    Ok(false)
}

fn main() {
    match run() {
        Ok(true)=>{},
        Ok(false)=>std::process::exit(2),
        Err(error)=>{
            eprintln!("sleep evidence: {error}");
            std::process::exit(1);
        }
    }
}
