//! Small, non-privileged adapters for standard Linux desktop services.
//! No shell interpolation: all commands and arguments are provided separately.
//! Backends depend on installed commands (nmcli, bluetoothctl, wpctl,
//! brightnessctl, powerprofilesctl) and the user's permissions.
pub mod printing;
pub mod secret_service;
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
    command_with_timeout(program,args,SERVICE_COMMAND_TIMEOUT,false)
}
fn command_with_timeout(program:&str,args:&[&str],limit:&str,sensitive:bool)->Result<String>{
    let output = Command::new("timeout")
        .args(["--signal=TERM", "--kill-after=1s", limit, program])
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
            "{program}: servizio non risponde entro {limit}"
        )));
    }
    if !output.status.success() {
        if sensitive{return Err(ServiceError::Failed(format!("{program}: autenticazione o connessione non riuscita")));}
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
/// Fresh access-point data, not saved profiles. Unsupported authentication
/// modes are displayed but never silently downgraded.
#[derive(Debug,Clone,PartialEq,Eq)]
pub struct WifiAccessPoint{
    pub bssid:String,pub ssid:String,pub security:String,pub signal:u8,pub active:bool,
}
impl WifiAccessPoint{
    pub fn key_management(&self)->Option<&'static str>{
        let security=self.security.trim();
        if security.is_empty()||security=="--"{Some("open")}
        else if security.contains("802.1X")||security.contains("WEP")||security.contains("OWE"){None}
        else if security.split_whitespace().any(|s|s=="WPA2"||s=="WPA1"){Some("wpa-psk")}
        else if security.split_whitespace().any(|s|s=="WPA3"){Some("sae")}
        else{None}
    }
}
pub fn parse_wifi_access_points(text:&str)->Result<Vec<WifiAccessPoint>>{
    let mut result=Vec::new();let mut seen=std::collections::HashSet::new();
    for line in text.lines().filter(|l|!l.is_empty()){
        let fields=nmcli_fields(line)?;
        if fields.len()!=5||!valid_mac(&fields[0]){return Err(ServiceError::Unexpected("Access point non valido".into()));}
        let signal=fields[3].parse::<u8>().ok().filter(|v|*v<=100).ok_or_else(||ServiceError::Unexpected("Segnale Wi-Fi non valido".into()))?;
        if fields[1].is_empty()||fields[1]=="--"||fields[1].len()>32||fields[1].chars().any(char::is_control){continue;}
        if !seen.insert(fields[0].to_ascii_uppercase()){continue;}
        result.push(WifiAccessPoint{bssid:fields[0].clone(),ssid:fields[1].clone(),security:fields[2].clone(),signal,active:fields[4]=="*"});
        if result.len()>128{return Err(ServiceError::Unexpected("Troppi access point".into()));}
    }
    result.sort_by_key(|ap|(!ap.active,std::cmp::Reverse(ap.signal)));
    Ok(result)
}
pub fn wifi_access_points(rescan:bool)->Result<Vec<WifiAccessPoint>>{
    parse_wifi_access_points(&command_with_timeout("nmcli",&["-t","-e","yes","-f","BSSID,SSID,SECURITY,SIGNAL,IN-USE",
        "device","wifi","list","--rescan",if rescan{"yes"}else{"no"}],"12s",false)?)
}
fn valid_wifi_secret(secret:&str)->bool{
    !secret.chars().any(char::is_control) &&
    ((8..=63).contains(&secret.len()) || (secret.len()==64&&secret.bytes().all(|c|c.is_ascii_hexdigit())))
}
/// Password material stays out of argv, logs and permanent NetworkManager
/// storage. A private temporary runtime file is deleted on every return.
struct WifiSecretFile(std::path::PathBuf);
impl Drop for WifiSecretFile{fn drop(&mut self){let _=std::fs::remove_file(&self.0);}}
fn wifi_secret_file(uuid:&str,secret:&str)->Result<WifiSecretFile>{
    use std::{io::Write,os::unix::fs::{MetadataExt,OpenOptionsExt,PermissionsExt}};
    let dir=std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from)
        .filter(|p|p.is_absolute()).ok_or_else(||ServiceError::Failed("Directory runtime privata assente".into()))?;
    let meta=std::fs::symlink_metadata(&dir).map_err(|_|ServiceError::Failed("Directory runtime non accessibile".into()))?;
    if !meta.is_dir()||meta.uid()!=unsafe{libc::geteuid()}||meta.permissions().mode()&0o077!=0{
        return Err(ServiceError::Failed("Directory runtime non privata".into()));
    }
    let path=dir.join(format!("melania-wifi-{uuid}.secret"));
    let mut file=std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)
        .map_err(|_|ServiceError::Failed("Impossibile creare file credenziali privato".into()))?;
    let guard=WifiSecretFile(path);
    writeln!(file,"802-11-wireless-security.psk:{secret}")
        .map_err(|_|ServiceError::Failed("Impossibile preparare credenziali".into()))?;
    Ok(guard)
}
/// Explicit connection to the chosen BSSID, with a temporary in-memory
/// profile. The password is not remembered; enterprise/hidden/WEP networks
/// require a separate supported configuration workflow.
pub fn connect_wifi_access_point(bssid:&str,secret:Option<&str>)->Result<()>{
    if !valid_mac(bssid){return Err(ServiceError::InvalidValue("BSSID Wi-Fi".into()));}
    let ap=wifi_access_points(false)?.into_iter().find(|a|a.bssid.eq_ignore_ascii_case(bssid))
        .ok_or_else(||ServiceError::InvalidValue("Rete non più disponibile".into()))?;
    let key=ap.key_management().ok_or_else(||ServiceError::InvalidValue("Autenticazione non supportata".into()))?;
    if ap.active{return Ok(());}
    if key!="open"&&!secret.is_some_and(valid_wifi_secret){return Err(ServiceError::InvalidValue("Password Wi-Fi non valida".into()));}
    let uuid=std::fs::read_to_string("/proc/sys/kernel/random/uuid").map_err(|_|ServiceError::Failed("UUID non disponibile".into()))?;
    let uuid=uuid.trim();if !valid_uuid(uuid){return Err(ServiceError::Unexpected("UUID non valido".into()));}
    let secret_file=if key=="open"{None}else{Some(wifi_secret_file(uuid,secret.unwrap())?)};
    let name=format!("Melania Wi-Fi {uuid}");
    let mut add=vec!["connection","add","save","no","type","wifi","ifname","*","con-name",&name,
        "connection.uuid",uuid,"connection.autoconnect","no","ssid",&ap.ssid];
    if key!="open"{add.extend(["wifi-sec.key-mgmt",key,"wifi-sec.psk-flags","2"]);}
    command_with_timeout("nmcli",&add,"5s",false)?;
    let result=(||{
        let mut args=vec!["--wait","25","connection","up","uuid",uuid,"ap",&ap.bssid];
        if let Some(file)=&secret_file{
            args.extend(["passwd-file",file.0.to_str().ok_or_else(||ServiceError::Failed("Percorso credenziali non valido".into()))?]);
        }
        command_with_timeout("nmcli",&args,"28s",true)?;
        let active=command("nmcli",&["-t","-f","UUID","connection","show","--active"])?;
        if !active.lines().any(|l|l.trim()==uuid){return Err(ServiceError::Failed("Connessione non confermata".into()));}
        Ok(())
    })();
    if result.is_err(){let _=command("nmcli",&["connection","delete","uuid",uuid]);}
    result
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
pub fn discover_bluetooth_devices()->Result<Vec<QuickDevice>>{
    // BlueZ discovery belongs to the requesting bluetoothctl connection;
    // exit after its bounded scan, without toggling the adapter globally.
    command_with_timeout("bluetoothctl",&["--timeout","8","scan","on"],"12s",false)?;
    parse_paired_devices(&command("bluetoothctl",&["devices"])?)
}
pub fn disconnect_bluetooth(id:&str)->Result<()>{
    if !valid_mac(id)||!paired_bluetooth_devices()?.iter().any(|d|d.id.eq_ignore_ascii_case(id)&&d.active){
        return Err(ServiceError::InvalidValue("Dispositivo non connesso".into()));
    }
    command_with_timeout("bluetoothctl",&["disconnect",id],"10s",false)?;
    if paired_bluetooth_devices()?.iter().any(|d|d.id.eq_ignore_ascii_case(id)&&d.active){
        return Err(ServiceError::Failed("Disconnessione non confermata".into()));
    }
    Ok(())
}
pub fn forget_bluetooth(id:&str)->Result<()>{
    if !valid_mac(id)||!paired_bluetooth_devices()?.iter().any(|d|d.id.eq_ignore_ascii_case(id)){
        return Err(ServiceError::InvalidValue("Dispositivo non associato".into()));
    }
    command_with_timeout("bluetoothctl",&["remove",id],"10s",false)?;
    if paired_bluetooth_devices()?.iter().any(|d|d.id.eq_ignore_ascii_case(id)){
        return Err(ServiceError::Failed("Rimozione non confermata".into()));
    }
    Ok(())
}
pub fn audio_sources()->Result<Vec<QuickDevice>>{
    let sources=command("pactl",&["list","short","sources"])?;
    let default=command("pactl",&["get-default-source"])?;
    parse_audio_sinks(&sources,&default)
}
pub fn select_audio_source(id:&str)->Result<()>{
    if !valid_sink(id)||!audio_sources()?.iter().any(|d|d.id==id){
        return Err(ServiceError::InvalidValue("Ingresso audio non disponibile".into()));
    }
    command("pactl",&["set-default-source",id])?;
    if command("pactl",&["get-default-source"])?!=id{return Err(ServiceError::Failed("Ingresso non confermato".into()));}
    Ok(())
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct AudioStream{pub id:u32,pub client:u32,pub name:String,pub percent:u16,pub muted:bool}
pub fn parse_audio_streams(text:&str)->Result<Vec<AudioStream>>{
    let mut streams=Vec::new();
    for block in text.split("Sink Input #").skip(1){
        let Some((id,body))=block.split_once('\n') else{continue;};
        let Ok(id)=id.trim().parse::<u32>() else{continue;};
        let field=|key:&str|body.lines().find_map(|line|line.trim().strip_prefix(key).map(str::trim));
        let Some(client)=field("Client:").and_then(|s|s.parse::<u32>().ok()) else{continue;};
        let Some(name)=field("application.name =").map(|s|s.trim_matches('"').chars().filter(|c|!c.is_control()).take(120).collect::<String>()).filter(|s|!s.is_empty()) else{continue;};
        let Some(percent)=field("Volume:").and_then(|v|v.split_whitespace().find_map(|s|s.strip_suffix('%').and_then(|n|n.parse::<u16>().ok()))) else{continue;};
        let muted=match field("Mute:"){Some("yes")=>true,Some("no")=>false,_=>continue};
        if streams.iter().any(|s:&AudioStream|s.id==id){return Err(ServiceError::Unexpected("Stream audio duplicato".into()));}
        streams.push(AudioStream{id,client,name,percent,muted});
        if streams.len()>128{return Err(ServiceError::Unexpected("Troppi stream audio".into()));}
    }
    Ok(streams)
}
pub fn audio_streams()->Result<Vec<AudioStream>>{
    parse_audio_streams(&command("pactl",&["list","sink-inputs"])?)
}
fn same_audio_stream(a:&AudioStream,b:&AudioStream)->bool{a.id==b.id&&a.client==b.client&&a.name==b.name}
pub fn set_stream_volume(stream:&AudioStream,percent:u8)->Result<AudioStream>{
    if percent>100||!audio_streams()?.iter().any(|a|same_audio_stream(a,stream)){
        return Err(ServiceError::InvalidValue("Stream audio non più disponibile o volume non valido".into()));
    }
    command("pactl",&["set-sink-input-volume",&stream.id.to_string(),&format!("{percent}%")])?;
    let actual=audio_streams()?.into_iter().find(|a|same_audio_stream(a,stream)).ok_or_else(||ServiceError::Failed("Stream terminato".into()))?;
    if actual.percent.abs_diff(u16::from(percent))>1{return Err(ServiceError::Failed("Volume non confermato".into()));}
    Ok(actual)
}
pub fn set_stream_mute(stream:&AudioStream,muted:bool)->Result<AudioStream>{
    if !audio_streams()?.iter().any(|a|same_audio_stream(a,stream)){return Err(ServiceError::InvalidValue("Stream audio non più disponibile".into()));}
    command("pactl",&["set-sink-input-mute",&stream.id.to_string(),if muted{"1"}else{"0"}])?;
    let actual=audio_streams()?.into_iter().find(|a|same_audio_stream(a,stream)).ok_or_else(||ServiceError::Failed("Stream terminato".into()))?;
    if actual.muted!=muted{return Err(ServiceError::Failed("Stato mute non confermato".into()));}
    Ok(actual)
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum SleepMode{Suspend,Hibernate}
impl SleepMode{
    fn method(self)->&'static str{match self{Self::Suspend=>"CanSuspend",Self::Hibernate=>"CanHibernate"}}
    fn action(self)->&'static str{match self{Self::Suspend=>"suspend",Self::Hibernate=>"hibernate"}}
}
pub fn parse_sleep_capability(text:&str)->Result<bool>{
    match text.trim(){r#"s "yes""#=>Ok(true),r#"s "no""#|r#"s "na""#|r#"s "challenge""#=>Ok(false),_=>Err(ServiceError::Unexpected("Risposta logind non valida".into()))}
}
pub fn sleep_available(mode:SleepMode)->Result<bool>{
    parse_sleep_capability(&command("busctl",&["--system","call","org.freedesktop.login1",
        "/org/freedesktop/login1","org.freedesktop.login1.Manager",mode.method()])?)
}
pub fn sleep_session_allowed(get:impl Fn(&str)->Option<String>)->bool{
    get("MELANIA_EXTERNAL_COMPOSITOR").as_deref()==Some("labwc")
        &&get("MELANIA_NESTED_SESSION").as_deref()!=Some("1")
        &&get("MELANIA_SMOKE_OPEN_START").as_deref()!=Some("1")
        &&get("MELANIA_ALLOW_HOST_POWER_ACTIONS").as_deref()==Some("1")
        &&get("XDG_SESSION_TYPE").as_deref()==Some("wayland")
        &&get("WAYLAND_DISPLAY").is_some_and(|v|!v.is_empty())
}
pub fn request_sleep(mode:SleepMode)->Result<()>{
    if !sleep_session_allowed(|key|std::env::var(key).ok())||!sleep_available(mode)?{
        return Err(ServiceError::Failed("Azione energetica non disponibile nella sessione corrente".into()));
    }
    // Fail closed: never suspend an unlocked desktop or a nested session.
    let proof=command_with_timeout("melania-sessionctl",&["lock"],"15s",false)?;
    if !proof.lines().any(|line|line=="MELANIA_SESSION_LOCK_ACQUIRED=true"){
        return Err(ServiceError::Failed("Blocco sicuro non confermato".into()));
    }
    command_with_timeout("systemctl",&[mode.action()],"20s",false)?;
    Ok(())
}

/// Read the wlr-output-management inventory with the Noble-compatible
/// text format. No host XRandR calls and no invented modes.
#[derive(Clone,Debug,PartialEq)]
pub struct DisplayOutput{
    pub name:String,pub enabled:bool,pub modes:Vec<String>,pub current:Option<String>,
    pub scale:f64,pub position:(i32,i32),pub transform:Option<String>,
}
pub const DISPLAY_TRANSFORMS:[&str;8]=[
    "normal","90","180","270","flipped","flipped-90","flipped-180","flipped-270",
];
pub fn parse_display_outputs(text:&str)->Result<Vec<DisplayOutput>>{
    let mut outputs:Vec<DisplayOutput>=Vec::new();
    for line in text.lines().filter(|l|!l.trim().is_empty()){
        if !line.starts_with(char::is_whitespace){
            let name=line.split_whitespace().next().unwrap_or("");
            if name.is_empty()||name.len()>80||!name.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'-'|b'_'|b'.')){
                return Err(ServiceError::Unexpected("Identificativo schermo non valido".into()));
            }
            if outputs.len()>=32||outputs.iter().any(|o|o.name==name){return Err(ServiceError::Unexpected("Elenco schermi non valido".into()));}
            outputs.push(DisplayOutput{name:name.to_owned(),enabled:false,modes:Vec::new(),current:None,scale:1.0,position:(0,0),transform:None});
            continue;
        }
        let Some(output)=outputs.last_mut() else{continue;};
        let line=line.trim();
        if let Some(v)=line.strip_prefix("Enabled:"){output.enabled=v.trim()=="yes";}
        else if let Some(v)=line.strip_prefix("Transform:"){
            let v=v.trim();
            output.transform=DISPLAY_TRANSFORMS.contains(&v).then(||v.to_owned());
        }else if let Some(v)=line.strip_prefix("Scale:"){
            output.scale=v.trim().parse::<f64>().ok().filter(|v|v.is_finite()&&*v>0.0&&*v<=8.0)
                .ok_or_else(||ServiceError::Unexpected("Scala non valida".into()))?;
        }else if let Some(v)=line.strip_prefix("Position:"){
            let (x,y)=v.trim().split_once(',').ok_or_else(||ServiceError::Unexpected("Posizione non valida".into()))?;
            output.position=(x.trim().parse().map_err(|_|ServiceError::Unexpected("Posizione X non valida".into()))?,
                y.trim().parse().map_err(|_|ServiceError::Unexpected("Posizione Y non valida".into()))?);
        }else if let Some((dimensions,rest))=line.split_once(" px, "){
            let Some((w,h))=dimensions.split_once('x')else{continue;};
            if ![w,h].iter().all(|n|n.parse::<u32>().is_ok_and(|v|v>0&&v<=32768)){continue;}
            let Some((hz,flags))=rest.split_once(" Hz")else{continue;};
            if !hz.parse::<f64>().is_ok_and(|v|v.is_finite()&&v>0.0&&v<=1000.0){continue;}
            let mode=format!("{dimensions}@{hz}Hz");
            if output.modes.len()>=256{return Err(ServiceError::Unexpected("Troppe modalità schermo".into()));}
            if flags.contains("current"){output.current=Some(mode.clone());}
            if !output.modes.contains(&mode){output.modes.push(mode);}
        }
    }
    Ok(outputs)
}
pub fn display_outputs()->Result<Vec<DisplayOutput>>{
    parse_display_outputs(&command("wlr-randr",&[])?)
}
/// Read-only test of a proposed advertised mode and scale. The full
/// apply/rollback transaction belongs to the compositor-specific UI.
pub fn test_display_mode(name:&str,mode:&str,scale:f64,transform:&str)->Result<()>{
    if !DISPLAY_TRANSFORMS.contains(&transform){return Err(ServiceError::InvalidValue("Orientamento non valido".into()));}
    if !scale.is_finite()||!(1.0..=3.0).contains(&scale){return Err(ServiceError::InvalidValue("Scala fuori intervallo".into()));}
    let current=display_outputs()?.into_iter().find(|o|o.name==name&&o.enabled)
        .ok_or_else(||ServiceError::InvalidValue("Schermo non disponibile".into()))?;
    if !current.modes.iter().any(|m|m==mode){return Err(ServiceError::InvalidValue("Modalità non pubblicizzata dal compositore".into()));}
    command("wlr-randr",&["--dryrun","--output",name,"--mode",mode,"--scale",&format!("{scale:.2}"),"--transform",transform])?;
    Ok(())
}

/// Apply only to the independently authorized Labwc session, and only
/// an advertised mode of an already-enabled output. Never turn screens off.
pub fn apply_display_mode(name:&str,mode:&str,scale:f64,position:(i32,i32),transform:&str)->Result<DisplayOutput>{
    if !sleep_session_allowed(|key|std::env::var(key).ok()){
        return Err(ServiceError::Failed("Configurazione schermi consentita solo nella sessione autonoma autorizzata".into()));
    }
    if !scale.is_finite()||!(1.0..=3.0).contains(&scale)||!(-32768..=32768).contains(&position.0)||!(-32768..=32768).contains(&position.1){
        return Err(ServiceError::InvalidValue("Scala o posizione non valida".into()));
    }
    if !DISPLAY_TRANSFORMS.contains(&transform){return Err(ServiceError::InvalidValue("Orientamento non valido".into()));}
    let previous=display_outputs()?.into_iter().find(|o|o.name==name&&o.enabled&&o.current.is_some()&&o.transform.is_some())
        .ok_or_else(||ServiceError::InvalidValue("Configurazione originale dello schermo non disponibile".into()))?;
    if !previous.modes.iter().any(|m|m==mode){
        return Err(ServiceError::InvalidValue("Modalità non pubblicizzata".into()));
    }
    let scale=format!("{scale:.2}");let pos=format!("{},{}",position.0,position.1);
    let args=["--output",name,"--mode",mode,"--scale",&scale,"--pos",&pos,"--transform",transform];
    let mut test=vec!["--dryrun"];test.extend(args);
    command("wlr-randr",&test)?;
    if let Err(error)=command("wlr-randr",&args){
        restore_display_mode(&previous)?;
        return Err(error);
    }
    let verified=display_outputs().is_ok_and(|outputs|outputs.iter().any(|o|
        o.name==name&&o.enabled&&o.current.as_deref()==Some(mode)
        &&(o.scale-scale.parse::<f64>().unwrap_or(0.0)).abs()<0.02&&o.position==position&&o.transform.as_deref()==Some(transform)));
    if !verified{
        restore_display_mode(&previous)?;
        return Err(ServiceError::Failed("Nuova configurazione non confermata; ripristinata".into()));
    }
    Ok(previous)
}
pub fn restore_display_mode(previous:&DisplayOutput)->Result<()>{
    if !sleep_session_allowed(|key|std::env::var(key).ok()){
        return Err(ServiceError::Failed("Sessione non autorizzata".into()));
    }
    let mode=previous.current.as_deref().ok_or_else(||ServiceError::InvalidValue("Modalità originale assente".into()))?;
    let transform=previous.transform.as_deref().filter(|v|DISPLAY_TRANSFORMS.contains(v))
        .ok_or_else(||ServiceError::InvalidValue("Orientamento originale assente".into()))?;
    let actual=display_outputs()?.into_iter().find(|o|o.name==previous.name&&o.enabled&&o.modes.iter().any(|m|m==mode))
        .ok_or_else(||ServiceError::Failed("Schermo originale non più disponibile".into()))?;
    let scale=format!("{:.6}",previous.scale);let pos=format!("{},{}",previous.position.0,previous.position.1);
    command("wlr-randr",&["--output",&actual.name,"--mode",mode,"--scale",&scale,"--pos",&pos,"--transform",transform])?;
    if !display_outputs()?.iter().any(|o|o.name==previous.name&&o.enabled&&o.current.as_deref()==Some(mode)
        &&(o.scale-previous.scale).abs()<0.02&&o.position==previous.position&&o.transform.as_deref()==Some(transform)){
        return Err(ServiceError::Failed("Ripristino non confermato".into()));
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
    #[test] fn wifi_scan_parses_escaped_ssid_and_security_without_downgrade(){
        let text=r"AA\:BB\:CC\:DD\:EE\:01:Casa\:5G:WPA2 WPA3:85:*
AA\:BB\:CC\:DD\:EE\:02:Enterprise:WPA2 802.1X:90:
AA\:BB\:CC\:DD\:EE\:03:Guest:--:70:
AA\:BB\:CC\:DD\:EE\:04:Hidden::50:";
        let aps=parse_wifi_access_points(text).unwrap();
        assert_eq!(aps[0].ssid,"Casa:5G");assert_eq!(aps[0].key_management(),Some("wpa-psk"));
        assert_eq!(aps.iter().find(|a|a.ssid=="Enterprise").unwrap().key_management(),None);
        assert_eq!(aps.iter().find(|a|a.ssid=="Guest").unwrap().key_management(),Some("open"));
        assert!(parse_wifi_access_points("invalid:foo:--:50:").is_err());
        assert!(!valid_wifi_secret("short"));assert!(!valid_wifi_secret("password\nwrong"));
        assert!(valid_wifi_secret("correct horse"));
    }
    #[test] fn application_streams_parse_identity_and_real_volume(){
        let text="Sink Input #7\n Client: 12\n Mute: no\n Volume: front-left: 32768 / 50% / -18 dB\n Properties:\n application.name = \"Player\"\n";
        let stream=parse_audio_streams(text).unwrap().pop().unwrap();
        assert_eq!((stream.id,stream.client,stream.percent,stream.muted),(7,12,50,false));
        let mut reused=stream.clone();reused.client=13;assert!(!same_audio_stream(&stream,&reused));
        assert!(parse_audio_streams(&format!("{text}{text}")).is_err());
    }
    #[test] fn sleep_capability_requires_yes_and_preview_is_never_allowed(){
        assert_eq!(parse_sleep_capability(r#"s "yes""#).unwrap(),true);
        assert_eq!(parse_sleep_capability(r#"s "challenge""#).unwrap(),false);
        assert!(!sleep_session_allowed(|_|None));
        assert!(!sleep_session_allowed(|key|match key{
            "MELANIA_EXTERNAL_COMPOSITOR"=>Some("labwc".into()),
            "MELANIA_NESTED_SESSION"|"MELANIA_ALLOW_HOST_POWER_ACTIONS"=>Some("1".into()),
            "XDG_SESSION_TYPE"=>Some("wayland".into()),"WAYLAND_DISPLAY"=>Some("wayland-1".into()),_=>None
        }));
    }
    #[test] fn display_inventory_reads_rotations_and_rejects_unknown_baseline(){
        for value in DISPLAY_TRANSFORMS{
            let text=format!("DP-1 monitor\n  Enabled: yes\n  Transform: {value}\n");
            let outputs=parse_display_outputs(&text).unwrap();
            assert_eq!(outputs[0].transform.as_deref(),Some(value));
        }
        for text in ["DP-1 monitor\n  Enabled: yes\n",
                     "DP-1 monitor\n  Enabled: yes\n  Transform: invalid\n"]{
            assert!(parse_display_outputs(text).unwrap()[0].transform.is_none());
        }
    }

    #[test] fn display_inventory_preserves_real_modes_and_current_state(){
        let text="DP-1 \"Display\"\n  Enabled: yes\n  Modes:\n    1920x1080 px, 60.000000 Hz (preferred, current)\n    1280x720 px, 59.940000 Hz\n  Position: -1920,0\n  Scale: 1.500000\nHDMI-A-1\n  Enabled: no\n";
        let outputs=parse_display_outputs(text).unwrap();
        assert_eq!(outputs.len(),2);assert_eq!(outputs[0].position,(-1920,0));
        assert_eq!(outputs[0].current.as_deref(),Some("1920x1080@60.000000Hz"));
        assert_eq!(outputs[0].scale,1.5);assert!(!outputs[1].enabled);
        assert!(parse_display_outputs("DP-1\nDP-1\n").is_err());
    }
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
