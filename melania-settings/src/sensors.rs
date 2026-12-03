//! Read-only, fail-closed detection of convertible hardware and orientation sensors.
//! Do not rotate the host or advertise an enabled switch until the Smithay
//! output transforms and touchscreen coordinates are wired end-to-end.
use std::{fs,io::{Read,Result},path::Path,process::Command};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accelerometer { Present, Absent, Unknown }

fn parse_busctl_boolean(output: &str) -> Accelerometer {
    match output.trim() {
        "b true" => Accelerometer::Present,
        "b false" => Accelerometer::Absent,
        _ => Accelerometer::Unknown,
    }
}

pub fn accelerometer() -> Accelerometer {
    let result=Command::new("busctl").args([
        "--system", "get-property", "net.hadess.SensorProxy",
        "/net/hadess/SensorProxy", "net.hadess.SensorProxy",
        "HasAccelerometer",
    ]).output();
    match result {
        Ok(output) if output.status.success() =>
            parse_busctl_boolean(&String::from_utf8_lossy(&output.stdout)),
        _ => Accelerometer::Unknown,
    }
}

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
enum Convertible { Present, Absent, Unknown }

fn read_small(path:&Path, limit:u64)->Result<String>{
    let mut buffer=String::new();
    fs::File::open(path)?.take(limit+1).read_to_string(&mut buffer)?;
    if buffer.len() as u64>limit{
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData,"oversize device metadata"));
    }
    Ok(buffer)
}

fn tablet_switch_capable(mask:&str)->bool{
    // Linux input-event-codes.h: SW_TABLET_MODE is bit 1. Sysfs bit
    // maps print the least significant word last. SW_LID (bit 0)
    // is not a tablet switch.
    mask.split_whitespace().next_back()
        .and_then(|word|u64::from_str_radix(word,16).ok())
        .is_some_and(|word|word & (1<<1)!=0)
}

fn input_seat_and_touch(properties:&str, seat:&str)->(bool,bool){
    let mut assigned="seat0";
    let mut touch=false;
    for line in properties.lines(){
        if let Some(value)=line.strip_prefix("E:ID_SEAT="){assigned=value;}
        if line=="E:ID_INPUT_TOUCHSCREEN=1"{touch=true;}
    }
    (assigned==seat,touch)
}

fn convertible_hardware(inputs:&Path,udev:&Path,seat:&str)->Convertible{
    let Ok(entries)=fs::read_dir(inputs)else{return Convertible::Unknown;};
    let (mut touch,mut switch,mut unknown)=(false,false,false);
    for (count,entry) in entries.take(513).enumerate(){
        if count==512{return Convertible::Unknown;}
        let Ok(entry)=entry else{unknown=true;continue;};
        let name=entry.file_name();
        let Some(index)=name.to_str().and_then(|n|n.strip_prefix("event"))else{continue;};
        if index.is_empty()||!index.bytes().all(|b|b.is_ascii_digit()){continue;}
        let path=entry.path();
        let Ok(number)=read_small(&path.join("dev"),32)else{unknown=true;continue;};
        let Some((major,minor))=number.trim().split_once(':')else{unknown=true;continue;};
        let (Ok(major),Ok(minor))=(major.parse::<u32>(),minor.parse::<u32>())else{unknown=true;continue;};
        let Ok(properties)=read_small(&udev.join(format!("c{major}:{minor}")),65536)
            else{unknown=true;continue;};
        let (same_seat,is_touch)=input_seat_and_touch(&properties,seat);
        if !same_seat{continue;}
        touch|=is_touch;
        match read_small(&path.join("device/capabilities/sw"),128){
            Ok(sw)=>switch|=tablet_switch_capable(&sw),
            Err(error) if error.kind()==std::io::ErrorKind::NotFound=>{},
            Err(_)=>unknown=true,
        }
        if touch&&switch{return Convertible::Present;}
    }
    if unknown{Convertible::Unknown}else{Convertible::Absent}
}

// This reports hardware capability, not the live hinge state or the
// output association. Neither may be inferred from this inventory.
pub fn tablet_description()->&'static str{
    let seat=std::env::var("XDG_SEAT").unwrap_or_else(|_|"seat0".into());
    match convertible_hardware(Path::new("/sys/class/input"),Path::new("/run/udev/data"),&seat){
        Convertible::Present=>"Rilevati touchscreen e interruttore tablet. L’attivazione automatica richiede ancora il supporto del compositore.",
        Convertible::Absent=>"Non risultano insieme touchscreen e interruttore tablet per questa sessione.",
        Convertible::Unknown=>"Impossibile verificare il supporto alla modalità tablet in questa sessione.",
    }
}

pub fn display_capabilities()->(&'static str,&'static str){
    (explanation(accelerometer()),tablet_description())
}

pub fn explanation(state: Accelerometer) -> &'static str {
    match state {
        Accelerometer::Present =>
            "Accelerometro disponibile tramite iio-sensor-proxy. La rotazione richiede ancora il backend di orientamento del compositore Melania: nessun cambiamento è stato applicato.",
        Accelerometer::Absent =>
            "iio-sensor-proxy non rileva accelerometri. La rotazione automatica non è disponibile su questo dispositivo.",
        Accelerometer::Unknown =>
            "Impossibile interrogare iio-sensor-proxy. Controlla l'installazione del servizio e la disponibilità dei sensori.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_real_tablet_switch_is_recognized(){
        for value in ["2","3","0 02","ff 2\n"]{assert!(tablet_switch_capable(value));}
        for value in ["0","1","2 1","4","garbage",""]{assert!(!tablet_switch_capable(value));}
    }

    #[test]
    fn touchpad_and_devices_on_other_seats_do_not_count(){
        assert_eq!(input_seat_and_touch("E:ID_INPUT_TOUCHPAD=1", "seat0"),(true,false));
        assert_eq!(input_seat_and_touch("E:ID_INPUT_TOUCHSCREEN=1", "seat0"),(true,true));
        assert_eq!(input_seat_and_touch("E:ID_INPUT_TOUCHSCREEN=1\nE:ID_SEAT=seat1", "seat0"),(false,true));
        assert_eq!(input_seat_and_touch("E:ID_INPUT_TOUCHSCREEN=10", "seat0"),(true,false));
    }

    #[test]
    fn convertible_probe_requires_both_signals_on_the_same_seat(){
        let base=std::env::temp_dir().join(format!("melania-tablet-probe-{}",std::process::id()));
        fs::create_dir(&base).unwrap();
        struct Temp(std::path::PathBuf);
        impl Drop for Temp {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
        let base=Temp(base);
        let inputs=base.0.join("inputs");let udev=base.0.join("udev");
        let hinge=inputs.join("event1");let touch=inputs.join("event2");
        fs::create_dir_all(hinge.join("device/capabilities")).unwrap();
        fs::create_dir_all(&touch).unwrap();fs::create_dir(&udev).unwrap();
        fs::write(hinge.join("dev"),"13:65\n").unwrap();
        fs::write(touch.join("dev"),"13:66\n").unwrap();
        fs::write(udev.join("c13:65"),"E:ID_INPUT_SWITCH=1\n").unwrap();
        let sw=hinge.join("device/capabilities/sw");
        fs::write(&sw,"1\n").unwrap();
        let metadata=udev.join("c13:66");
        fs::write(&metadata,"E:ID_INPUT_TOUCHSCREEN=1\n").unwrap();
        assert_eq!(convertible_hardware(&inputs,&udev,"seat0"),Convertible::Absent);
        fs::write(&sw,"2\n").unwrap();
        assert_eq!(convertible_hardware(&inputs,&udev,"seat0"),Convertible::Present);
        fs::write(&metadata,"E:ID_INPUT_TOUCHSCREEN=1\nE:ID_SEAT=seat1\n").unwrap();
        assert_eq!(convertible_hardware(&inputs,&udev,"seat0"),Convertible::Absent);
        fs::remove_file(metadata).unwrap();
        assert_eq!(convertible_hardware(&inputs,&udev,"seat0"),Convertible::Unknown);
    }

    #[test]
    fn parses_busctl_boolean_without_false_positives() {
        assert_eq!(parse_busctl_boolean("b true\n"), Accelerometer::Present);
        assert_eq!(parse_busctl_boolean("b false\n"), Accelerometer::Absent);
        for invalid in ["", "true", "b True", "s \"true\"", "b false extra", "b true\nb false"] {
            assert_eq!(parse_busctl_boolean(invalid), Accelerometer::Unknown);
        }
    }
}
