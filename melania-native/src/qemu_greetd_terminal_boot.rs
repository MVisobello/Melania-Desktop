//! Unlaunched packaged disposable no-listener boot admission. There is no
//! ISO producer, root token writer, tagged submission or authorization.
use super::*;

pub(super) const OPT_IN: &str = "MELANIA_NATIVE_QEMU_GREETD_TERMINAL_ADMISSION";

#[cfg(all(
    feature = "diagnostic-tagged-drm",
    target_os = "linux",
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
mod isolated {
    use super::*;
    use rustix::fs::{fstatvfs, StatVfsMountFlags};
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    const FIXTURE: &str = "/mnt/melania-native-package/login-terminal-admission-profile";
    const BASE: &str = "/run/melania-native-login";
    const YES: &str = "YES_DISPOSABLE_QEMU";
    const REQUIRED: &[(&str, &str)] = &[
        (OPT_IN, YES),
        ("MELANIA_EXPERIMENTAL_SEAT", "1"),
        ("MELANIA_KMS_TEST_ONLY", "YES_QEMU_VM"),
        ("MELANIA_NATIVE_WAYLAND_EXPERIMENT", "YES_QEMU_VM"),
        ("MELANIA_NATIVE_IN_PROCESS_KMS", "YES_QEMU_VM"),
        ("MELANIA_NATIVE_PERSISTENT_KMS", YES),
        ("MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND", YES),
        ("MELANIA_NATIVE_DIRECT_SHM_ONLY", YES),
        ("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW", "YES_QEMU_VM"),
        ("MELANIA_NATIVE_RETAINED_SHM_GPU", "YES_QEMU_VM"),
        ("MELANIA_NATIVE_GPU_WAYLAND_KMS", YES),
        ("MELANIA_NATIVE_XDG_SHM_MULTIHEAD", YES),
        ("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP", YES),
        ("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE", YES),
        ("MELANIA_NATIVE_XDG_SHM_DUAL_BLACK_BOOT", YES),
        ("MELANIA_NATIVE_QEMU_GREETD_DUAL_READBACK", YES),
    ];
    fn session_name(value: &str) -> bool {
        (1..=64).contains(&value.len()) && value.bytes().all(|c| c.is_ascii_alphanumeric())
    }
    fn exact_record(bytes: &[u8], session: &str, pid: u32) -> bool {
        session_name(session) && pid > 1 && bytes == format!("{session} {pid}\n").as_bytes()
    }
    fn exact_env(vars: &[(&str, &str)]) -> bool {
        REQUIRED
            .iter()
            .all(|expected| vars.iter().filter(|v| *v == expected).count() == 1)
            && vars.iter().all(|&(key, value)| {
                if key == "MELANIA_EXPERIMENTAL_SEAT"
                    || key == "MELANIA_KMS_TEST_ONLY"
                    || key.starts_with("MELANIA_NATIVE_")
                    || key.starts_with("MELANIA_QEMU_")
                {
                    REQUIRED.contains(&(key, value))
                } else {
                    true
                }
            })
    }
    fn root_record(
        path: &str,
        limit: usize,
        media: bool,
    ) -> Result<Option<Vec<u8>>, Box<dyn Error>> {
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let m = file.metadata()?;
        if !m.is_file()
            || m.uid() != 0
            || m.mode() & 0o777 != 0o444
            || (media && !fstatvfs(&file)?.f_flag.contains(StatVfsMountFlags::RDONLY))
        {
            return Err("untrusted terminal boot root record".into());
        }
        let mut bytes = Vec::new();
        file.take(u64::try_from(limit)? + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > limit {
            return Err("oversized terminal boot root record".into());
        }
        Ok(Some(bytes))
    }

    pub(super) fn run() -> Result<(), Box<dyn Error>> {
        let vars = std::env::vars_os().collect::<Vec<_>>();
        let names = vars
            .iter()
            .map(|(k, v)| k.to_str().zip(v.to_str()))
            .collect::<Option<Vec<_>>>()
            .ok_or("non-UTF8 terminal boot environment")?;
        let root_base = std::fs::symlink_metadata(BASE)?;
        let id = std::env::var("XDG_SESSION_ID")?;
        // SAFETY: this reads the current effective UID, with no side effect.
        let uid = unsafe { libc::geteuid() };
        if uid < 1000
            || !session_name(&id)
            || !root_base.is_dir()
            || root_base.uid() != 0
            || root_base.mode() & 0o022 != 0
            || !exact_env(&names)
            || std::env::var("LIBSEAT_BACKEND").as_deref() != Ok("logind")
            || std::env::var_os("DISPLAY").is_some()
            || std::env::var_os("WAYLAND_DISPLAY").is_some()
            || std::fs::read_link("/proc/self/fd/0")? != std::path::Path::new("/dev/tty1")
            || root_record(FIXTURE, 64, true)?.as_deref() != Some(b"greetd-terminal-boot-only\n")
            || root_record("/run/melania-native-login/greetd-terminal-stop", 80, false)?.is_some()
            || root_record("/run/melania-native-login/native-observed", 66, false)?.as_deref()
                != Some(format!("{id}\n").as_bytes())
        {
            return Err(
                "needs exact installed disposable terminal profile and root-pinned Greetd".into(),
            );
        }
        // main already checks disposable DMI. Before creating any libinput
        // or Wayland object, take the existing integrated DRM worker path.
        let (mut session, notifier) = LibSeatSession::new()?;
        if session.seat() != "seat0" {
            return Err("unexpected terminal seat".into());
        }
        let udev = UdevBackend::new(&session.seat())?;
        let watch = NativeGpuWatch::from_discovered(
            udev.device_list()
                .map(|(id, path)| (id as u64, path.to_path_buf())),
        );
        let selected = watch
            .single_primary_card()
            .map_err(|e| format!("terminal GPU baseline: {e:?}"))?
            .to_owned();
        let mut life = (watch, false);
        let mut events = calloop::EventLoop::<(NativeGpuWatch, bool)>::try_new()?;
        events.handle().insert_source(notifier, |event, _, state| {
            if matches!(event, SessionEvent::PauseSession) {
                state.1 = true;
            }
        })?;
        events.handle().insert_source(udev, |event, _, state| {
            let change = match event {
                UdevEvent::Added { device_id, path } => DeviceChange::Added {
                    id: device_id as u64,
                    path,
                },
                UdevEvent::Changed { device_id } => DeviceChange::Changed {
                    id: device_id as u64,
                },
                UdevEvent::Removed { device_id } => DeviceChange::Removed {
                    id: device_id as u64,
                },
            };
            state.0.observe(&change);
        })?;
        let mut epoch = NativePresentationGuard::default();
        epoch
            .arm_initial(session.is_active())
            .map_err(|_| "terminal Greetd seat is inactive")?;
        let ticket = epoch
            .ticket(session.is_active())
            .ok_or("missing initial terminal epoch")?;
        let mut owner = OwnedSeatCard::acquire(&mut session, &selected, None)?;
        let original = read_vt_route(&owner)?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let retirement = QemuSleepRestoreProof {
            original: original.clone(),
            receipt: tx,
        };
        let (staged, ready, _mode) =
            stage_embedded_multi_shm(&owner, &selected, ticket, false, Some(retirement), None)?;
        let live =
            |state: &(NativeGpuWatch, bool)| !state.0.revoked() && !state.1 && session.is_active();
        let hold = (|| -> Result<(), Box<dyn Error>> {
            let proof = ready
                .into_greetd_boot_readback()
                .ok_or("terminal boot has no two-head worker receipt")?;
            let deadline = Instant::now()
                .checked_add(Duration::from_secs(25))
                .ok_or("terminal hold overflow")?;
            events.dispatch(Some(Duration::ZERO), &mut life)?;
            let (before, before_modes) = read_vt_route_any(&owner)?;
            if !live(&life) || !proof.matches_current(&before, &before_modes) {
                return Err("terminal boot readback changed before nomination".into());
            }
            println!("MELANIA_NATIVE_QEMU_GREETD_TERMINAL_BOOT_HELD_NO_WAYLAND=true");
            std::io::stdout().flush()?;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err("terminal boot root observer deadline exceeded".into());
                }
                events.dispatch(Some(left.min(Duration::from_millis(50))), &mut life)?;
                if !live(&life) || Instant::now() >= deadline {
                    return Err("terminal Greetd scope no longer held".into());
                }
                owner.live_fd()?;
                if let Some(record) =
                    root_record("/run/melania-native-login/greetd-terminal-stop", 80, false)?
                {
                    if !exact_record(&record, &id, std::process::id()) || Instant::now() >= deadline
                    {
                        return Err("mismatched no-listener root teardown record".into());
                    }
                    let (current, timings) = read_vt_route_any(&owner)?;
                    if Instant::now() >= deadline || !proof.matches_current(&current, &timings) {
                        return Err("terminal boot no longer has the original worker pair".into());
                    }
                    break;
                }
            }
            Ok(())
        })();
        // No normal frame or tagged ioctl was queued. Existing worker EOF
        // cleanup still matches its boot ledger and its owned front buffers.
        let StagedEmbeddedKms {
            worker,
            presenter,
            gpu_sender,
        } = staged;
        drop(gpu_sender);
        drop(worker);
        let joined = presenter
            .join()
            .map_err(|_| "terminal presenter retirement panicked");
        let retired = (|| -> Result<(), Box<dyn Error>> {
            joined?.map_err(|e| e.to_string())?;
            events.dispatch(Some(Duration::ZERO), &mut life)?;
            if !live(&life) || rx.try_recv()? != original || read_vt_route(&owner)? != original {
                return Err("terminal nested console retirement not independently verified".into());
            }
            Ok(())
        })();
        let released = owner.release();
        hold?;
        retired?;
        released?;
        println!("MELANIA_NATIVE_QEMU_GREETD_TERMINAL_ORIGINAL_CONSOLE_RELEASED=true");
        println!("NATIVE_SESSION_READY=false");
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn exact_fixture_flags_and_local_pid_token_only() {
        assert!(exact_env(REQUIRED));
        assert!(!exact_env(&REQUIRED[1..]));
        let mut extra = REQUIRED.to_vec();
        extra.push(("MELANIA_NATIVE_QEMU_GREETD_DUAL_TAGGED_PREPARE", YES));
        assert!(!exact_env(&extra));
        assert!(exact_record(b"s19 27\n", "s19", 27));
        assert!(!exact_record(b"s19 27\n", "s20", 27));
        assert!(!exact_record(b"s19 27\n", "s19", 28));
        assert!(!exact_record(b"s19 27\nextra", "s19", 27));
    }
}

pub(super) fn run_if_selected() -> Result<Option<()>, Box<dyn Error>> {
    match std::env::var(OPT_IN).as_deref() {
        Err(std::env::VarError::NotPresent) => Ok(None),
        Ok("YES_DISPOSABLE_QEMU") => {
            #[cfg(all(
                feature = "diagnostic-tagged-drm",
                target_os = "linux",
                target_arch = "x86_64",
                target_pointer_width = "64"
            ))]
            {
                isolated::run().map(Some)
            }
            #[cfg(not(all(
                feature = "diagnostic-tagged-drm",
                target_os = "linux",
                target_arch = "x86_64",
                target_pointer_width = "64"
            )))]
            {
                Err("terminal Greetd admission requires the off-by-default diagnostic build".into())
            }
        }
        _ => Err("unknown terminal Greetd diagnostic selector".into()),
    }
}
