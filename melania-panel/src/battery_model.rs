//! Read-only Linux power_supply data for the tray's system battery.
//! Do not treat UPower's aggregate DisplayDevice (which can be a UPS),
//! peripheral batteries, or an AC connection as laptop battery evidence.

use std::{fs, io::{self, Read}, path::Path};

const MAX_SUPPLIES: usize = 128;
const MAX_ATTRIBUTE: u64 = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum State {
    Charging,
    Discharging,
    Full,
    NotCharging,
    Unknown,
}

impl State {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Charging => "in carica",
            Self::Discharging => "in scarica",
            Self::Full => "carica completa",
            Self::NotCharging => "non in carica",
            Self::Unknown => "stato non disponibile",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Battery {
    pub(crate) percentage: u8,
    pub(crate) state: State,
}

impl Battery {
    /// Do not display a full visual below 100%, even at 99%.
    pub(crate) fn icon_level(self) -> u8 {
        if self.percentage >= 100 { 100 } else {
            ((self.percentage + 5) / 10 * 10).min(90)
        }
    }

    /// Prefer the full-resolution Adwaita names; icon themes that only ship
    /// the familiar four buckets still show remaining capacity and charging.
    pub(crate) fn icon_names(self) -> [String; 4] {
        let level = self.icon_level();
        let bucket = match self.percentage {
            0..=4 => "empty",
            5..=15 => "low",
            16..=69 => "good",
            _ => "full",
        };
        let modern = match (self.state, level) {
            (State::Charging | State::Full, 100) => "battery-level-100-charged-symbolic".into(),
            (State::Charging, _) => format!("battery-level-{level}-charging-symbolic"),
            _ => format!("battery-level-{level}-symbolic"),
        };
        let legacy = match self.state {
            State::Charging => format!("battery-{bucket}-charging-symbolic"),
            State::Full => "battery-full-charged-symbolic".into(),
            _ => format!("battery-{bucket}-symbolic"),
        };
        [modern, legacy, format!("battery-{bucket}-symbolic"), "battery-symbolic".into()]
    }
}

#[derive(Clone, Copy)]
struct Pack {
    percentage: u8,
    state: State,
    energy: Option<(u64, u64)>,
    charge: Option<(u64, u64)>,
}

fn read_attr(path: &Path) -> io::Result<String> {
    let mut value = String::new();
    fs::File::open(path)?.take(MAX_ATTRIBUTE + 1).read_to_string(&mut value)?;
    if value.len() as u64 > MAX_ATTRIBUTE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "power supply attribute too long"));
    }
    Ok(value.trim().to_owned())
}

fn attribute(directory: &Path, name: &str) -> Option<String> {
    read_attr(&directory.join(name)).ok()
}

fn present(directory: &Path) -> bool {
    match read_attr(&directory.join("present")) {
        Ok(value) => value == "1",
        // Some kernel drivers expose a permanently present pack without
        // implementing the optional STATUS/PRESENT attributes.
        Err(error) if error.kind() == io::ErrorKind::NotFound => directory.is_dir(),
        Err(_) => false,
    }
}

fn indexed_internal_battery(directory: &Path) -> bool {
    let Some(name) = directory.file_name().and_then(|component| component.to_str()) else { return false; };
    ["BATT", "BAT", "CMB"].iter().any(|prefix| {
        name.strip_prefix(prefix).is_some_and(|suffix|
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

fn internal_battery(directory: &Path) -> bool {
    if attribute(directory, "type").as_deref() != Some("Battery") {
        return false;
    }
    // A real sysfs power_supply entry resolves into the physical device tree.
    // Exclude removable peripheral buses even if a driver reports scope System.
    let Ok(device) = directory.canonicalize() else { return false; };
    if device.components().any(|component| {
        let name = component.as_os_str().to_string_lossy();
        name == "bluetooth" || name.starts_with("hidpp_battery_")
            || name.strip_prefix("usb").is_some_and(|suffix|
                !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()))
    }) {
        return false;
    }
    match read_attr(&directory.join("scope")) {
        Ok(value) => value == "System",
        // Older firmware may omit scope. Only accept standard indexed system
        // names as a fallback, never an arbitrary mouse or controller entry.
        Err(error) if error.kind() == io::ErrorKind::NotFound => indexed_internal_battery(directory),
        Err(_) => false,
    }
}

fn ratio(now: u128, full: u128) -> u8 {
    // All inputs are u64 and at most MAX_SUPPLIES long.
    ((now.min(full) * 100 + full / 2) / full) as u8
}

fn read_pair(directory: &Path, now: &str, full: &str) -> Option<(u64, u64)> {
    let now = attribute(directory, now)?.parse::<u64>().ok()?;
    let full = attribute(directory, full)?.parse::<u64>().ok()?;
    (full != 0).then_some((now.min(full), full))
}

fn read_pack(directory: &Path) -> Option<Pack> {
    if !internal_battery(directory) || !present(directory) {
        return None;
    }
    let energy = read_pair(directory, "energy_now", "energy_full");
    let charge = read_pair(directory, "charge_now", "charge_full");
    let capacity = attribute(directory, "capacity")
        .and_then(|value| value.parse::<u8>().ok()).filter(|value| *value <= 100);
    let percentage = capacity.or_else(|| energy.or(charge)
        .map(|(now, full)| ratio(now.into(), full.into())))?;
    let state = match attribute(directory, "status").as_deref() {
        Some("Charging") => State::Charging,
        Some("Discharging") => State::Discharging,
        Some("Full") => State::Full,
        Some("Not charging") => State::NotCharging,
        _ => State::Unknown,
    };
    // A detachable battery can be removed while attributes are changing.
    present(directory).then_some(Pack { percentage, state, energy, charge })
}

fn combined_ratio(packs: &[Pack], pair: impl Fn(&Pack) -> Option<(u64, u64)>) -> Option<u8> {
    let mut now = 0u128;
    let mut full = 0u128;
    for pack in packs {
        let (part, capacity) = pair(pack)?;
        now += u128::from(part);
        full += u128::from(capacity);
    }
    (full != 0).then(|| ratio(now, full))
}

pub(crate) fn read_system_battery(directory: &Path) -> Option<Battery> {
    let packs: Vec<_> = fs::read_dir(directory).ok()?.take(MAX_SUPPLIES)
        .filter_map(Result::ok)
        .filter_map(|entry| read_pack(&entry.path()))
        .collect();
    if packs.is_empty() {
        return None;
    }
    // Prefer actual capacity for one battery. For two system packs, weighting
    // by common energy/charge units is more accurate than averaging percentages.
    let percentage = if packs.len() == 1 { packs[0].percentage } else {
        combined_ratio(&packs, |pack| pack.energy).or_else(||
            combined_ratio(&packs, |pack| pack.charge)).unwrap_or_else(|| {
            let count = packs.len() as u16;
            let total: u16 = packs.iter().map(|pack| u16::from(pack.percentage)).sum();
            ((total + count / 2) / count) as u8
        })
    };
    let has = |state| packs.iter().any(|pack| pack.state == state);
    let state = if has(State::Discharging) { State::Discharging }
        else if has(State::Charging) { State::Charging }
        else if packs.iter().all(|pack| pack.state == State::Full) { State::Full }
        else if has(State::NotCharging) { State::NotCharging }
        else { State::Unknown };
    Some(Battery { percentage, state })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::PathBuf, sync::atomic::{AtomicUsize, Ordering}};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "melania-battery-test-{}-{}", std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn supply(&self, name: &str, attributes: &[(&str, &str)]) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir(&path).unwrap();
            for (file, value) in attributes {
                fs::write(path.join(file), value).unwrap();
            }
            path
        }
        fn probe(&self) -> Option<Battery> { read_system_battery(&self.0) }
    }
    impl Drop for Fixture {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    #[test]
    fn desktop_with_peripherals_and_ups_has_no_system_battery() {
        let fixture = Fixture::new();
        fixture.supply("AC0", &[("type", "Mains"), ("online", "1")]);
        fixture.supply("ups", &[("type", "UPS"), ("scope", "System"), ("capacity", "99")]);
        fixture.supply("mouse", &[("type", "Battery"), ("scope", "Device"), ("capacity", "90")]);
        fixture.supply("gamepad", &[("type", "Battery"), ("capacity", "70")]);
        fixture.supply("BAT1", &[("type", "Battery"), ("scope", "Device"), ("capacity", "95")]);
        assert_eq!(fixture.probe(), None);
    }

    #[test]
    fn accepts_internal_pack_and_tracks_level_state_and_disappearance() {
        let fixture = Fixture::new();
        let path = fixture.supply("BAT0", &[("type", "Battery\n"), ("capacity", "71"), ("present", "1"),
            ("status", "Discharging")]);
        assert_eq!(fixture.probe(), Some(Battery { percentage: 71, state: State::Discharging }));
        fs::write(path.join("capacity"), "42").unwrap();
        fs::write(path.join("status"), "Charging").unwrap();
        let info = fixture.probe().unwrap();
        assert_eq!(info, Battery { percentage: 42, state: State::Charging });
        assert_eq!(info.icon_level(), 40);
        fs::write(path.join("present"), "0").unwrap();
        assert_eq!(fixture.probe(), None);
        fs::remove_dir_all(path).unwrap();
        assert_eq!(fixture.probe(), None);
    }

    #[test]
    fn uses_actual_capacity_of_multiple_internal_packs() {
        let fixture = Fixture::new();
        fixture.supply("internal", &[("type", "Battery"), ("scope", "System"), ("status", "Discharging"),
            ("energy_now", "20"), ("energy_full", "40")]);
        fixture.supply("BAT1", &[("type", "Battery"), ("status", "Not charging"),
            ("energy_now", "45"), ("energy_full", "60")]);
        assert_eq!(fixture.probe(), Some(Battery { percentage: 65, state: State::Discharging }));
    }

    #[test]
    fn invalid_or_missing_capacity_does_not_invent_full_battery() {
        let fixture = Fixture::new();
        fixture.supply("BAT0", &[("type", "Battery"), ("scope", "System"), ("status", "Full"),
            ("capacity", "101"), ("energy_now", "8"), ("energy_full", "0")]);
        assert_eq!(fixture.probe(), None);
        assert_eq!(Battery { percentage: 99, state: State::Discharging }.icon_level(), 90);
        assert_eq!(Battery { percentage: 100, state: State::Full }.icon_level(), 100);
    }

    #[test]
    fn icon_and_label_reflect_the_observed_state() {
        let low = Battery { percentage: 9, state: State::Discharging };
        assert_eq!(&low.icon_names()[0], "battery-level-10-symbolic");
        assert_eq!(&low.icon_names()[1], "battery-low-symbolic");
        assert_eq!(low.state.label(), "in scarica");
        let charging = Battery { percentage: 63, state: State::Charging };
        assert_eq!(&charging.icon_names()[0], "battery-level-60-charging-symbolic");
        assert_eq!(&charging.icon_names()[1], "battery-good-charging-symbolic");
        let full = Battery { percentage: 100, state: State::Full };
        assert_eq!(&full.icon_names()[0], "battery-level-100-charged-symbolic");
    }

    #[test]
    fn rejects_scope_system_on_a_usb_power_supply() {
        let fixture = Fixture::new();
        let device = fixture.supply("usb3", &[]);
        let pack = device.join("BAT9");
        fs::create_dir(&pack).unwrap();
        for (file, value) in [("type", "Battery"), ("scope", "System"), ("capacity", "50")] {
            fs::write(pack.join(file), value).unwrap();
        }
        std::os::unix::fs::symlink(&pack, fixture.0.join("BAT9")).unwrap();
        assert_eq!(fixture.probe(), None);
    }
}
