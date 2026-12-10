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

    // Reserved for a distinct immutable fixture. The published boot-only
    // selector does not call this reader or enable the alternate plan.
    const PARKED_PROFILE:&str="/mnt/melania-native-package/login-terminal-parked-profile";
    const PARKED_PROFILE_BYTES:&[u8]=b"greetd-terminal-parked-readonly-v1\n";

    #[derive(Clone,Copy)]
    enum ParkedRootPhase {
        Start {fresh:std::num::NonZeroU64},
        Return {start:std::num::NonZeroU64,alternate:std::num::NonZeroU64,fresh:std::num::NonZeroU64},
    }
    fn parked_root_bytes(phase:ParkedRootPhase,id:&str,pid:u32)->Option<String> {
        if !session_name(id) || pid<=1 {return None;}
        match phase {
            ParkedRootPhase::Start{fresh}=>Some(format!("start-v1 {id} {pid} {fresh:016x}\n")),
            ParkedRootPhase::Return{start,alternate,fresh} if start!=fresh=>
                Some(format!("return-v1 {id} {pid} {start:016x} {alternate:016x} {fresh:016x}\n")),
            _=>None,
        }
    }
    #[allow(dead_code)]
    fn read_parked_root_witness(phase:ParkedRootPhase,id:&str,pid:u32,
        deadline:Instant)->Result<bool,Box<dyn Error>> {
        if Instant::now()>=deadline ||
            root_record(PARKED_PROFILE,64,true)?.as_deref()!=Some(PARKED_PROFILE_BYTES) {
            return Err("parked root witness requires separate immutable disposable profile".into());
        }
        let path=match phase {
            ParkedRootPhase::Start{..}=>"/run/melania-native-login/greetd-terminal-parked-start",
            ParkedRootPhase::Return{..}=>"/run/melania-native-login/greetd-terminal-parked-return",
        };
        let expected=parked_root_bytes(phase,id,pid).ok_or("invalid parked root witness identity")?;
        let actual=root_record(path,160,false)?;
        if Instant::now()>=deadline {return Err("parked root witness deadline passed".into());}
        match actual {
            None=>Ok(false),
            Some(bytes) if bytes==expected.as_bytes()=>Ok(true),
            _=>Err("parked root witness bytes differ from fresh phase and exact session/process".into()),
        }
    }

    #[cfg(test)]
    #[test]
    fn parked_boot_witness_and_return_records_never_alias() {
        let n=|v|std::num::NonZeroU64::new(v).unwrap();
        let start=ParkedRootPhase::Start{fresh:n(0x11)};
        let ret=ParkedRootPhase::Return{start:n(0x11),alternate:n(0x22),fresh:n(0x33)};
        assert_ne!(parked_root_bytes(start,"s19",27),parked_root_bytes(ret,"s19",27));
        assert_eq!(parked_root_bytes(ret,"s19",27).as_deref(),Some(
          "return-v1 s19 27 0000000000000011 0000000000000022 0000000000000033\n"));
        assert_ne!(parked_root_bytes(ret,"s19",27),parked_root_bytes(ret,"s19",28));
        assert_eq!(parked_root_bytes(start,"../s19",27),None);
        assert_eq!(parked_root_bytes(ParkedRootPhase::Return{start:n(11),alternate:n(50),fresh:n(11)},"s19",27),None);
    }

    fn dispatch_terminal_lifecycle(
        events:&mut calloop::EventLoop<'_,(NativeGpuWatch,bool)>,
        life:&mut (NativeGpuWatch,bool),
        timeout:Duration,
        session:&LibSeatSession,
        parked:Option<&melania_native::native_gbm_scanout::ParkedLeaseObserver>,
    )->Result<(),Box<dyn Error>> {
        let dispatched=events.dispatch(Some(timeout),life);
        if let Some(parked)=parked {
            parked.note_dispatched_lifecycle(dispatched.is_ok() && !life.1 && session.is_active(),!life.0.revoked());
        }
        dispatched?;
        Ok(())
    }

    const PARKED_START:&str="/run/melania-native-login/greetd-terminal-parked-start";
    const PARKED_RETURN:&str="/run/melania-native-login/greetd-terminal-parked-return";
    const PARKED_STOP:&str="/run/melania-native-login/greetd-terminal-parked-stop";
    const LEGACY_STOP:&str="/run/melania-native-login/greetd-terminal-stop";

    fn parse_parked_start(bytes:&[u8],id:&str,pid:u32)->Option<std::num::NonZeroU64> {
        let candidate=std::str::from_utf8(bytes).ok()?.strip_suffix('\n')?.rsplit_once(' ')?.1;
        let fresh=std::num::NonZeroU64::new(u64::from_str_radix(candidate,16).ok()?)?;
        (parked_root_bytes(ParkedRootPhase::Start{fresh},id,pid)?.as_bytes()==bytes).then_some(fresh)
    }

    fn run_parked(owner:&OwnedSeatCard,path:&Path,ticket:PresentationToken, retirement:QemuSleepRestoreProof,
        id:&str,session:&LibSeatSession, events:&mut calloop::EventLoop<'_,(NativeGpuWatch,bool)>,
        life:&mut (NativeGpuWatch,bool))->Result<(), Box<dyn Error>> {
        use melania_native::native_gbm_scanout::{
            open_disposable_read_only_lease,run_qemu_multi_shm_worker_parked_readonly,QemuMultiShmStartup,
        };
        let (lease,worker_lease)=open_disposable_read_only_lease()?;
        let fd=owner.duplicate_live_fd()?;
        let identity_fd=owner.duplicate_live_fd()?;
        let identity=owner.identity();
        let path=path.to_owned();
        let (sender,receiver)=UnixStream::pair()?;
        let (gpu_tx,gpu_rx)=std::sync::mpsc::sync_channel(1);
        let (ready_tx,ready_rx)=std::sync::mpsc::sync_channel(1);
        let (mode_tx,_mode_rx)=std::sync::mpsc::sync_channel(1);
        let join=std::thread::Builder::new().name("melania-kms-parked-readonly".into()).spawn(move||{
            let card=DrmDeviceFd::new(DeviceFd::from(fd));
            run_qemu_multi_shm_worker_parked_readonly(receiver,card,gpu_rx,ready_tx,
                (ticket,mode_tx),Some(retirement),None,None,worker_lease,||
                    melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
                        &path,&identity_fd,Some(identity)).map(|_|())).map_err(|e|e.to_string())
        })?;
        let result=(||->Result<(),Box<dyn Error>> {
            let startup_end=Instant::now()+Duration::from_secs(8);
            let mut pump=|deadline:Instant|->Result<(),Box<dyn Error>> {
                let left=deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {return Err("parked bridge deadline reached".into());}
                dispatch_terminal_lifecycle(events,life,left.min(Duration::from_millis(25)),session,None)?;
                if !session.is_active() || life.0.revoked() || life.1 || Instant::now()>=deadline {
                    return Err("parked bridge lease no longer current".into());
                }
                owner.live_fd()?;
                if root_record(PARKED_RETURN,160,false)?.is_some() ||
                    root_record(LEGACY_STOP,80,false)?.is_some() {
                    return Err("read-only profile refuses operative return or old stop".into());
                }
                Ok(())
            };
            let proof=loop {
                pump(startup_end)?;
                match ready_rx.try_recv() {
                    Ok(QemuMultiShmStartup::ParkedReadbackOnly(proof))=>break proof,
                    Err(std::sync::mpsc::TryRecvError::Empty)=>{},
                    _=>return Err("parked worker did not give its sealed boot receipt".into()),
                }
            };
            let deadline=Instant::now()+Duration::from_secs(24);
            let exact=||->Result<(),Box<dyn Error>> {
                let (current,timings)=read_vt_route_any(owner)?;
                if !proof.matches_current(&current,&timings) || Instant::now()>=deadline {
                    return Err("parked boot readback lost exact scope".into());
                }
                Ok(())
            };
            exact()?;
            println!("MELANIA_NATIVE_QEMU_GREETD_TERMINAL_BOOT_HELD_NO_WAYLAND=true");
            std::io::stdout().flush()?;
            let pid=std::process::id();
            let fresh=loop {
                pump(deadline)?;
                if root_record(PARKED_STOP,160,false)?.is_some() {
                    return Err("parked cleanup arrived before startup proof".into());
                }
                if let Some(bytes)=root_record(PARKED_START,160,false)? {
                    break parse_parked_start(&bytes,id,pid).ok_or("invalid parked root start")?;
                }
            };
            if !read_parked_root_witness(ParkedRootPhase::Start{fresh},id,pid,deadline)? {
                return Err("parked root witness disappeared".into());
            }
            loop {
                pump(deadline)?;
                if root_record(PARKED_STOP,160,false)?.is_some() {
                    return Err("parked cleanup arrived before worker readback".into());
                }
                lease.note_dispatched_lifecycle(true,true);
                if lease.confirmed_readback() {break;}
            }
            exact()?;
            println!("MELANIA_NATIVE_QEMU_GREETD_PARKED_READBACK_AND_RETURN_DENIED={id} pid={pid} start={fresh:016x}");
            std::io::stdout().flush()?;
            loop {
                pump(deadline)?;
                if let Some(bytes)=root_record(PARKED_STOP,160,false)? {
                    if bytes!=format!("cleanup-v1 {id} {pid} {fresh:016x}\n").as_bytes() {
                        return Err("parked cleanup does not match exact start receipt".into());
                    }
                    exact()?;
                    lease.request_read_only_cleanup()?;
                    break;
                }
            }
            Ok(())
        })();
        if result.is_err() {lease.note_dispatched_lifecycle(false,false);}
        drop(gpu_tx);
        drop(sender);
        let final_wait=Instant::now()+Duration::from_secs(3);
        while !join.is_finished() && Instant::now()<final_wait {
            dispatch_terminal_lifecycle(events,life,Duration::from_millis(20),session,Some(&lease))?;
        }
        if !join.is_finished() {return Err("parked worker did not retire in time".into());}
        let joined=join.join().map_err(|_|"parked worker retirement panicked")?;
        result?;
        joined.map_err(Into::into)
    }

    const TAGGED_PROFILE:&str="/mnt/melania-native-package/login-terminal-tagged-operation-profile";
    const TAGGED_PROFILE_BYTES:&[u8]=b"greetd-terminal-tagged-operation-v1\n";

    fn run_tagged(owner:OwnedSeatCard,path:&Path,ticket:PresentationToken,id:&str,
        session:&LibSeatSession,events:&mut calloop::EventLoop<'_,(NativeGpuWatch,bool)>,
        life:&mut (NativeGpuWatch,bool))->Result<(),Box<dyn Error>>{
        use crate::seat_drm_lease::terminal_quarantine::TerminalSeatOwner;
        use melania_native::native_gbm_scanout::{open_disposable_tagged_observer,
            run_qemu_multi_shm_worker_tagged,QemuMultiShmStartup};
        let mut holder=TerminalSeatOwner::hold_before_auth(owner);
        let deadline=Instant::now()+Duration::from_secs(25);
        let (observer,lifecycle,generation)=open_disposable_tagged_observer(id,deadline)?;
        let owner=holder.held().ok_or("missing original tagged diagnostic owner")?;
        let fd=owner.duplicate_live_fd()?;
        let identity_fd=owner.duplicate_live_fd()?;
        let identity=owner.identity();
        let card_path=path.to_owned();
        let worker_session=id.to_owned();
        let (ready_tx,ready_rx)=std::sync::mpsc::sync_channel(1);
        let (mut protected,keyboard)=melania_native::terminal_protected_keyboard::terminal_protected_link();
        dispatch_terminal_lifecycle(events,life,Duration::ZERO,session,Some(&observer))?;
        let worker=std::thread::Builder::new().name("melania-kms-tagged-operation".into()).spawn(move||{
            let card=DrmDeviceFd::new(DeviceFd::from(fd));
            run_qemu_multi_shm_worker_tagged(card,ready_tx,&worker_session,deadline,ticket,lifecycle,keyboard,||
                melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
                    &card_path,&identity_fd,Some(identity)).map(|_|())).map_err(|e|e.to_string())
        })?;
        let mut saw_ready=false;
        while !worker.is_finished() {
            if Instant::now()>=deadline {return Err("tagged bridge transaction deadline".into());}
            dispatch_terminal_lifecycle(events,life,Duration::from_millis(15),session,Some(&observer))?;
            if !session.is_active() || life.1 || life.0.revoked() {
                return Err("tagged bridge lease revoked".into());
            }
            protected.dispatch(session,true)?;
            if !saw_ready {
                match ready_rx.try_recv() {
                    Ok(QemuMultiShmStartup::ParkedReadbackOnly(boot))=>{
                        let (topology,timings)=read_vt_route_any(holder.held().ok_or("missing tagged seat")?)?;
                        if !boot.matches_current(&topology,&timings) {
                            return Err("tagged live output scope not independently retained".into());
                        }
                        println!("MELANIA_NATIVE_QEMU_GREETD_TERMINAL_BOOT_HELD_NO_WAYLAND=true");
                        std::io::stdout().flush()?;
                        saw_ready=true;
                    },
                    Err(std::sync::mpsc::TryRecvError::Empty)=>{},
                    _=>return Err("tagged no-listener independent worker proof unavailable".into()),
                }
            } else if let Some(reader)=generation()? {
                holder.bind_root_generation(reader)?;
            }
        }
        dispatch_terminal_lifecycle(events,life,Duration::ZERO,session,Some(&observer))?;
        if !saw_ready || !session.is_active() || life.1 || life.0.revoked(){
            return Err("tagged diagnostic cannot certify historical original console".into());
        }
        if let Some(reader)=generation()? {holder.bind_root_generation(reader)?;}
        match holder.close_after_verified_history(worker) {
            std::ops::ControlFlow::Continue(Ok(()))=>Ok(()),
            _=>Err("tagged original console or controlled libseat close not verified".into()),
        }
    }

    fn quarantine_tagged_guest(events:&mut calloop::EventLoop<'_,(NativeGpuWatch,bool)>,
        life:&mut (NativeGpuWatch,bool),session:&LibSeatSession)->!{
        // Intentionally no normal fallback, renderer calls, safety-token
        // rewrites, or self-exit. Dispose of the isolated VM externally.
        loop {
            let _=dispatch_terminal_lifecycle(events,life,Duration::from_millis(50),session,None);
            std::thread::sleep(Duration::from_millis(20));
        }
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
        let parked_profile=root_record(PARKED_PROFILE,64,true)?;
        let boot_profile=root_record(FIXTURE,64,true)?;
        let tagged_profile=root_record(TAGGED_PROFILE,64,true)?;
        let (parked,tagged)=match (parked_profile.as_deref(),boot_profile.as_deref(),tagged_profile.as_deref()) {
            (Some(PARKED_PROFILE_BYTES),None,None)=>(true,false),
            (None,Some(b"greetd-terminal-boot-only\n"),None)=>(false,false),
            (None,None,Some(TAGGED_PROFILE_BYTES))=>(false,true),
            _=>return Err("requires precisely one immutable terminal profile".into()),
        };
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
            || (parked && [PARKED_START,PARKED_STOP,PARKED_RETURN].into_iter()
                .map(|path|root_record(path,160,false)).collect::<Result<Vec<_>,_>>()?
                .iter().any(Option::is_some))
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
        if tagged {
            if let Err(e)=run_tagged(owner,&selected,ticket,&id,&session,&mut events,&mut life) {
                println!("MELANIA_NATIVE_QEMU_GREETD_TAGGED_QUARANTINED=true");
                eprintln!("tagged diagnostic contained: {e}");
                let _=std::io::stdout().flush();
                quarantine_tagged_guest(&mut events,&mut life,&session);
            }
            println!("MELANIA_NATIVE_QEMU_GREETD_TAGGED_ORIGINAL_CONSOLE_RELEASED=true");
            println!("MELANIA_NATIVE_QEMU_GREETD_TERMINAL_ORIGINAL_CONSOLE_RELEASED=true");
            println!("NATIVE_SESSION_READY=false");
            return Ok(());
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let retirement = QemuSleepRestoreProof {
            original: original.clone(),
            receipt: tx,
        };
        if parked {
            let done=run_parked(&owner,&selected,ticket,retirement,&id,&session,&mut events,&mut life);
            let verified=(||->Result<(),Box<dyn Error>> {
                dispatch_terminal_lifecycle(&mut events,&mut life,Duration::ZERO,&session,None)?;
                if !session.is_active() || life.1 || life.0.revoked() ||
                    rx.try_recv()?!=original || read_vt_route(&owner)?!=original {
                    return Err("parked nested original console retirement not verified".into());
                }
                Ok(())
            })();
            let released=owner.release();
            done?; verified?; released?;
            println!("MELANIA_NATIVE_QEMU_GREETD_TERMINAL_ORIGINAL_CONSOLE_RELEASED=true");
            println!("NATIVE_SESSION_READY=false");
            return Ok(());
        }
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
            dispatch_terminal_lifecycle(&mut events,&mut life,Duration::ZERO,&session,None)?;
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
                dispatch_terminal_lifecycle(&mut events,&mut life,left.min(Duration::from_millis(50)),&session,None)?;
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
            dispatch_terminal_lifecycle(&mut events,&mut life,Duration::ZERO,&session,None)?;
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
