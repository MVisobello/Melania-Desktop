//! Small, non-privileged adapters for standard Linux desktop services.
//! No shell interpolation: all commands and arguments are provided separately.
//! Backends depend on installed commands (nmcli, bluetoothctl, wpctl,
//! brightnessctl, powerprofilesctl) and the user's permissions.
use std::fmt;
use std::process::Command;

#[derive(Debug)]
pub enum ServiceError {
    MissingCommand(String),
    Failed(String),
    Unexpected(String),
    InvalidValue(String),
}
impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingCommand(c) => write!(f, "Comando non disponibile: {c}"),
            Self::Failed(e) => write!(f, "Operazione non riuscita: {e}"),
            Self::Unexpected(e) => write!(f, "Risposta di sistema inattesa: {e}"),
            Self::InvalidValue(e) => write!(f, "Valore non valido: {e}"),
        }
    }
}
impl std::error::Error for ServiceError {}
pub type Result<T> = std::result::Result<T, ServiceError>;

/// GTK callers must never wait on a service process that can hang on a
/// missing D-Bus daemon. The Linux coreutils timeout helper terminates the
/// entire command after a bounded interval, including slow bluetoothctl calls.
/// Workers invoke this off the GTK main thread (see melania-panel).
const SERVICE_COMMAND_TIMEOUT: &str = "3s";

fn command(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new("timeout")
        .args(["--signal=TERM", "--kill-after=1s", SERVICE_COMMAND_TIMEOUT, program])
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                ServiceError::MissingCommand("timeout (coreutils)".to_owned())
            } else { ServiceError::Failed(err.to_string()) }
        })?;
    if matches!(output.status.code(), Some(124 | 137)) {
        return Err(ServiceError::Failed(format!(
            "{program}: servizio non risponde entro {SERVICE_COMMAND_TIMEOUT}"
        )));
    }
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ServiceError::Failed(if message.is_empty() {
            format!("{program}: codice {}", output.status)
        } else { message }));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub fn parse_nmcli_enabled(text: &str) -> Result<bool> {
    match text.trim() {
        "enabled" => Ok(true),
        "disabled" => Ok(false),
        other => Err(ServiceError::Unexpected(other.to_owned())),
    }
}
pub fn wifi_enabled() -> Result<bool> { parse_nmcli_enabled(&command("nmcli", &["radio", "wifi"])?) }
pub fn set_wifi(on: bool) -> Result<()> {
    command("nmcli", &["radio", "wifi", if on { "on" } else { "off" }])?;
    Ok(())
}

pub fn parse_bluetooth_enabled(text: &str) -> Result<bool> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("Powered:"))
        .ok_or_else(|| ServiceError::Unexpected("BlueZ: stato Powered assente".into()))
        .and_then(|v| match v.trim() {
            "yes" => Ok(true),
            "no" => Ok(false),
            other => Err(ServiceError::Unexpected(other.into())),
        })
}
pub fn bluetooth_enabled() -> Result<bool> { parse_bluetooth_enabled(&command("bluetoothctl", &["show"])?) }
pub fn set_bluetooth(on: bool) -> Result<()> {
    command("bluetoothctl", &["power", if on { "on" } else { "off" }])?;
    Ok(())
}

pub fn parse_wpctl_volume(text: &str) -> Result<u8> {
    let s = text.trim().strip_prefix("Volume:")
        .ok_or_else(|| ServiceError::Unexpected("PipeWire: volume assente".into()))?;
    let fraction: f32 = s.split_whitespace().next().unwrap_or("").parse()
        .map_err(|_| ServiceError::Unexpected(text.into()))?;
    if !fraction.is_finite() || fraction < 0.0 {
        return Err(ServiceError::Unexpected(text.into()));
    }
    Ok(((fraction * 100.0).round() as u32).min(100) as u8)
}
pub fn volume() -> Result<u8> {
    parse_wpctl_volume(&command("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"])?)
}
pub fn parse_wpctl_muted(text: &str) -> Result<bool> {
    parse_wpctl_volume(text)?;
    let fields: Vec<_> = text.split_whitespace().collect();
    match fields.as_slice() {
        ["Volume:", _] => Ok(false),
        ["Volume:", _, "[MUTED]"] => Ok(true),
        _ => Err(ServiceError::Unexpected(text.into())),
    }
}
pub fn audio_muted() -> Result<bool> {
    parse_wpctl_muted(&command("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"])?)
}
pub fn set_audio_muted(muted: bool) -> Result<()> {
    command("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", if muted {"1"} else {"0"}])?;
    Ok(())
}
pub fn set_volume(pct: u8) -> Result<()> {
    if pct > 100 { return Err(ServiceError::InvalidValue("volume deve essere 0-100".into())); }
    let value = format!("{:.2}", pct as f32 / 100.0);
    command("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", &value])?;
    Ok(())
}

pub fn parse_brightness(text: &str) -> Result<u8> {
    // brightnessctl -m: device,class,current,max,percent%
    let value = text.trim().split(',').next_back().unwrap_or("").trim().trim_end_matches('%');
    let pct = value.parse::<u8>().map_err(|_| ServiceError::Unexpected(text.into()))?;
    if pct > 100 { return Err(ServiceError::Unexpected(text.into())); }
    Ok(pct)
}
pub fn brightness() -> Result<u8> { parse_brightness(&command("brightnessctl", &["-c", "backlight", "-m"])?) }
pub fn set_brightness(pct: u8) -> Result<()> {
    if pct > 100 { return Err(ServiceError::InvalidValue("luminosità deve essere 0-100".into())); }
    let value = format!("{pct}%");
    command("brightnessctl", &["-c", "backlight", "set", &value])?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerProfile { PowerSaver, Balanced, Performance }
impl PowerProfile {
    pub fn as_str(self) -> &'static str {
        match self { Self::PowerSaver => "power-saver", Self::Balanced => "balanced", Self::Performance => "performance" }
    }
}
pub fn power_profile() -> Result<PowerProfile> {
    match command("powerprofilesctl", &["get"])?.as_str() {
        "power-saver" => Ok(PowerProfile::PowerSaver),
        "balanced" => Ok(PowerProfile::Balanced),
        "performance" => Ok(PowerProfile::Performance),
        x => Err(ServiceError::Unexpected(x.into())),
    }
}
pub fn parse_power_profiles(text: &str) -> Result<Vec<PowerProfile>> {
    let mut profiles = Vec::new();
    for line in text.lines() {
        let name = line.trim().trim_start_matches('*').trim().trim_end_matches(':');
        let profile = match name {
            "power-saver" => PowerProfile::PowerSaver,
            "balanced" => PowerProfile::Balanced,
            "performance" => PowerProfile::Performance,
            _ => continue,
        };
        if !profiles.contains(&profile) { profiles.push(profile); }
    }
    if profiles.is_empty() {
        return Err(ServiceError::Unexpected("Nessun profilo energetico rilevato".into()));
    }
    Ok(profiles)
}
pub fn available_power_profiles() -> Result<Vec<PowerProfile>> {
    parse_power_profiles(&command("powerprofilesctl", &["list"])?)
}
pub fn set_power_profile(profile: PowerProfile) -> Result<()> {
    command("powerprofilesctl", &["set", profile.as_str()])?;
    Ok(())
}

/// UPower's aggregate DisplayDevice reports the combined laptop battery,
/// not an arbitrary first battery or a connected mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryState { Charging, Discharging, FullyCharged, PendingCharge, PendingDischarge, Empty, Unknown }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryStatus { pub percentage:u8, pub state:BatteryState }
pub fn parse_battery_status(text:&str)->Result<Option<BatteryStatus>> {
    let field=|key:&str|text.lines().find_map(|line|{
        let (name,value)=line.trim().split_once(':')?;
        (name==key).then_some(value.trim())
    });
    match field("present") {
        Some("no")=>return Ok(None),
        Some("yes")=>{},
        _=>return Err(ServiceError::Unexpected("Presenza batteria non confermata".into())),
    }
    let raw=field("percentage").and_then(|v|v.strip_suffix('%'))
        .and_then(|v|v.parse::<f64>().ok())
        .filter(|v|v.is_finite() && (0.0..=100.0).contains(v))
        .ok_or_else(||ServiceError::Unexpected("Percentuale batteria non valida".into()))?;
    let state=match field("state") {
        Some("charging")=>BatteryState::Charging,
        Some("discharging")=>BatteryState::Discharging,
        Some("fully-charged")=>BatteryState::FullyCharged,
        Some("pending-charge")=>BatteryState::PendingCharge,
        Some("pending-discharge")=>BatteryState::PendingDischarge,
        Some("empty")=>BatteryState::Empty,
        Some("unknown")=>BatteryState::Unknown,
        _=>return Err(ServiceError::Unexpected("Stato batteria non valido".into())),
    };
    Ok(Some(BatteryStatus{percentage:raw.round() as u8,state}))
}
pub fn battery_status()->Result<Option<BatteryStatus>> {
    parse_battery_status(&command("upower",&["-i","/org/freedesktop/UPower/devices/DisplayDevice"])?)
}

/// Read-only device/profile descriptions for the quick selector. IDs are
/// passed as individual argv values, never shell commands or display labels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickDevice {
    pub id: String,
    pub label: String,
    pub active: bool,
}
const MAX_QUICK_DEVICES: usize = 128;

fn nmcli_fields(line: &str) -> Result<Vec<String>> {
    let mut fields=vec![String::new()];
    let mut escaped=false;
    for c in line.chars() {
        if escaped {
            if !matches!(c, ':' | '\\') {return Err(ServiceError::Unexpected("nmcli escape non valido".into()));}
            fields.last_mut().unwrap().push(c);escaped=false;
        } else if c=='\\' {escaped=true;}
        else if c==':' {fields.push(String::new());}
        else {fields.last_mut().unwrap().push(c);}
    }
    if escaped {return Err(ServiceError::Unexpected("nmcli escape incompleto".into()));}
    Ok(fields)
}
fn valid_uuid(id: &str) -> bool {
    id.len()==36 && id.bytes().enumerate().all(|(i,c)|
        if matches!(i,8|13|18|23) {c==b'-'} else {c.is_ascii_hexdigit()})
}
fn valid_mac(id: &str) -> bool {
    id.len()==17 && id.bytes().enumerate().all(|(i,c)|
        if i%3==2 {c==b':'} else {c.is_ascii_hexdigit()})
}
fn valid_sink(id: &str) -> bool {
    !id.is_empty() && id.len()<=256 && !id.starts_with('-') &&
        id.bytes().all(|c|c.is_ascii_alphanumeric() || matches!(c,b'.'|b'_'|b'-'))
}
fn bounded_devices(devices: Vec<QuickDevice>) -> Result<Vec<QuickDevice>> {
    if devices.len()>MAX_QUICK_DEVICES {return Err(ServiceError::Unexpected("Troppi dispositivi".into()));}
    let mut ids=std::collections::HashSet::new();
    if devices.iter().any(|d| !ids.insert(d.id.as_str())) {
        return Err(ServiceError::Unexpected("Identificativo duplicato".into()));
    }
    Ok(devices)
}
pub fn parse_wifi_profiles(text:&str,active:&str)->Result<Vec<QuickDevice>> {
    let mut devices=Vec::new();
    for line in text.lines().filter(|l|!l.is_empty()) {
        let fields=nmcli_fields(line)?;
        if fields.len()!=3 {return Err(ServiceError::Unexpected("Profilo NetworkManager non valido".into()));}
        if !matches!(fields[1].as_str(),"wifi"|"802-11-wireless"){continue;}
        if !valid_uuid(&fields[0]) {return Err(ServiceError::Unexpected("UUID Wi-Fi non valido".into()));}
        devices.push(QuickDevice{id:fields[0].clone(),label:fields[2].clone(),
            active:active.lines().any(|l|l.trim()==fields[0])});
    }
    bounded_devices(devices)
}
pub fn wifi_profiles()->Result<Vec<QuickDevice>> {
    let profiles=command("nmcli",&["-t","-e","yes","-f","UUID,TYPE,NAME","connection","show"])?;
    let active=command("nmcli",&["-t","-f","UUID","connection","show","--active"])?;
    parse_wifi_profiles(&profiles,&active)
}
pub fn activate_wifi_profile(id:&str)->Result<()> {
    if !valid_uuid(id) || !wifi_profiles()?.iter().any(|d|d.id==id) {
        return Err(ServiceError::InvalidValue("Profilo Wi-Fi non più disponibile".into()));
    }
    command("nmcli",&["--wait","2","connection","up","uuid",id])?;
    if !wifi_profiles()?.iter().any(|d|d.id==id && d.active) {
        return Err(ServiceError::Failed("Connessione non confermata; aggiornare lo stato".into()));
    }
    Ok(())
}
pub fn parse_paired_devices(text:&str)->Result<Vec<QuickDevice>> {
    let mut devices=Vec::new();
    for line in text.lines().filter(|l|!l.trim().is_empty()) {
        let line=line.strip_prefix("Device ").ok_or_else(||ServiceError::Unexpected("Elenco BlueZ non valido".into()))?;
        let (id,label)=line.split_once(' ').ok_or_else(||ServiceError::Unexpected("Nome BlueZ assente".into()))?;
        if !valid_mac(id){return Err(ServiceError::Unexpected("Indirizzo BlueZ non valido".into()));}
        devices.push(QuickDevice{id:id.into(),label:label.into(),active:false});
    }
    bounded_devices(devices)
}
pub fn parse_bluetooth_inventory(paired:&str,connected:&str)->Result<Vec<QuickDevice>> {
    let mut devices=parse_paired_devices(paired)?;
    let connected=parse_paired_devices(connected)?;
    for device in &mut devices {
        device.active=connected.iter().any(|d|d.id.eq_ignore_ascii_case(&device.id));
    }
    Ok(devices)
}
pub fn paired_bluetooth_devices()->Result<Vec<QuickDevice>> {
    let paired=command("bluetoothctl",&["devices","Paired"])?;
    let connected=command("bluetoothctl",&["devices","Connected"])?;
    parse_bluetooth_inventory(&paired,&connected)
}
pub fn connect_paired_bluetooth(id:&str)->Result<()> {
    if !valid_mac(id) || !paired_bluetooth_devices()?.iter().any(|d|d.id==id) {
        return Err(ServiceError::InvalidValue("Dispositivo non associato o non disponibile".into()));
    }
    command("bluetoothctl",&["connect",id])?;
    let info=command("bluetoothctl",&["info",id])?;
    if !info.lines().any(|l|l.trim()=="Connected: yes"){
        return Err(ServiceError::Failed("Connessione Bluetooth non confermata".into()));
    }
    Ok(())
}
pub fn parse_audio_sinks(text:&str,default:&str)->Result<Vec<QuickDevice>> {
    if !valid_sink(default.trim()) {return Err(ServiceError::Unexpected("Uscita audio predefinita non valida".into()));}
    let mut devices=Vec::new();
    for line in text.lines().filter(|l|!l.is_empty()) {
        let fields:Vec<_>=line.split('\t').collect();
        if fields.len()<2 || fields[0].parse::<u32>().is_err() || !valid_sink(fields[1]) {
            return Err(ServiceError::Unexpected("Elenco uscite audio non valido".into()));
        }
        let id=fields[1];
        devices.push(QuickDevice{id:id.into(),label:id.into(),active:id==default.trim()});
    }
    bounded_devices(devices)
}
pub fn audio_sinks()->Result<Vec<QuickDevice>> {
    let sinks=command("pactl",&["list","short","sinks"])?;
    let default=command("pactl",&["get-default-sink"])?;
    parse_audio_sinks(&sinks,&default)
}
pub fn select_audio_sink(id:&str)->Result<()> {
    if !valid_sink(id) || !audio_sinks()?.iter().any(|d|d.id==id){
        return Err(ServiceError::InvalidValue("Uscita audio non più disponibile".into()));
    }
    command("pactl",&["set-default-sink",id])?;
    if command("pactl",&["get-default-sink"])?!=id {
        return Err(ServiceError::Failed("Uscita audio non confermata".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn wifi_parsing() {
        assert!(parse_nmcli_enabled("enabled\n").unwrap());
        assert!(!parse_nmcli_enabled("disabled").unwrap());
        assert!(parse_nmcli_enabled("unavailable").is_err());
    }
    #[test] fn bluez_parsing() {
        assert!(parse_bluetooth_enabled("Controller 01:02\n Powered: yes\n Discoverable: no").unwrap());
        assert!(!parse_bluetooth_enabled("Powered: no").unwrap());
        assert!(parse_bluetooth_enabled("Controller XX").is_err());
    }
    #[test] fn volume_parsing() {
        assert_eq!(parse_wpctl_volume("Volume: 0.34 [MUTED]").unwrap(),34);
        assert_eq!(parse_wpctl_volume("Volume: 1.40").unwrap(),100);
        assert!(parse_wpctl_volume("Volume: NaN").is_err());
    }
    #[test] fn strict_mute_and_power_profile_parsing() {
        assert!(parse_wpctl_muted("Volume: 0.34 [MUTED]").unwrap());
        assert!(!parse_wpctl_muted("Volume: 0.34").unwrap());
        assert!(parse_wpctl_muted("Volume: 0.34 [UNKNOWN]").is_err());
        assert!(parse_wpctl_muted("Volume: NaN [MUTED]").is_err());
        assert!(parse_bluetooth_enabled("Powered: unknown").is_err());
        assert_eq!(parse_power_profiles("* balanced:\n    Driver: test\n  power-saver:\n  balanced:\n").unwrap(),
            vec![PowerProfile::Balanced, PowerProfile::PowerSaver]);
        assert!(parse_power_profiles("Driver: unknown").is_err());
    }
    #[test] fn quick_device_parsers_are_strict_and_preserve_ids() {
        let uuid="00112233-4455-6677-8899-aabbccddeeff";
        let wifi=parse_wifi_profiles(&format!(r"{uuid}:wifi:Cafe\: Wi-Fi"),uuid).unwrap();
        assert_eq!(wifi[0].label,"Cafe: Wi-Fi");
        assert!(wifi[0].active);
        assert!(parse_wifi_profiles("bad:wifi:Test","").is_err());
        assert!(parse_wifi_profiles(&format!("{uuid}:wifi:one\n{uuid}:wifi:two"),"").is_err());
        let bt=parse_paired_devices("Device AA:BB:CC:DD:EE:FF Headphones").unwrap();
        assert_eq!(bt[0].id,"AA:BB:CC:DD:EE:FF");
        assert!(!bt[0].active);
        assert!(parse_paired_devices("Device --help Invalid").is_err());
        let sinks=parse_audio_sinks("42\talsa_output.usb-Headset\tPipeWire\ts16le","alsa_output.usb-Headset").unwrap();
        assert!(sinks[0].active);
        assert!(parse_audio_sinks("42\t--help\tPipeWire","--help").is_err());
    }
    #[test] fn bluetooth_inventory_marks_only_connected_paired_devices() {
        let paired="Device AA:BB:CC:DD:EE:FF Headphones\nDevice 00:11:22:33:44:55 Keyboard";
        let connected="Device aa:bb:cc:dd:ee:ff Headphones\nDevice 12:34:56:78:90:AB Other";
        let devices=parse_bluetooth_inventory(paired,connected).unwrap();
        assert_eq!(devices.len(),2);
        assert!(devices[0].active);
        assert!(!devices[1].active);
        assert!(parse_bluetooth_inventory(paired,"").unwrap().iter().all(|d|!d.active));
        assert!(parse_bluetooth_inventory(paired,"invalid response").is_err());
    }
    #[test] fn battery_status_reports_presence_charge_and_invalid_data() {
        assert_eq!(parse_battery_status("present: yes\nstate: charging\npercentage: 62.4%").unwrap(),
            Some(BatteryStatus{percentage:62,state:BatteryState::Charging}));
        assert_eq!(parse_battery_status("present: no\npercentage: 0%").unwrap(),None);
        assert!(parse_battery_status("present: yes\nstate: charging\npercentage: NaN%").is_err());
        assert!(parse_battery_status("present: yes\nstate: charging\npercentage: 101%").is_err());
        assert!(parse_battery_status("present: yes\nstate: invented\npercentage: 50%").is_err());
        assert!(parse_battery_status("percentage: 50%").is_err());
    }
    #[test] fn brightness_parsing() {
        assert_eq!(parse_brightness("intel_backlight,backlight,200,1200,17%").unwrap(),17);
        assert!(parse_brightness("no device").is_err());
    }
}
