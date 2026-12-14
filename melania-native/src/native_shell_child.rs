//! Owned bootstrap child for the authenticated installed VM lane.
//! The caller has already pinned logind, the seat, DRM and the user bus.
//! This is not a general launcher or a production session registration.
use std::{
    error::Error, fs::{self, OpenOptions}, os::unix::{
        ffi::OsStrExt, fs::{FileTypeExt, MetadataExt, OpenOptionsExt}, process::CommandExt,
    }, path::{Path, PathBuf}, process::{Child, Command, Stdio},
};

const PAYLOAD: &str = "/mnt/melania-native-package";
const WORK: &str = "/run/melania-native-login/user";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ShellProcessRole { Panel, Desktop }

#[derive(Clone, Copy)]
struct ShellPayload {
    role: ShellProcessRole,
    executable: &'static str,
    log: &'static str,
    config: &'static str,
}

// These are server-selected executable identities, never names supplied by a
// Wayland client. Keep per-role artifacts disjoint even if both are started on
// the same user bus and compositor socket.
const SHELL_PAYLOADS: [ShellPayload; 2] = [
    ShellPayload { role: ShellProcessRole::Panel, executable: "melania-panel",
        log: "panel.log", config: "bootstrap-config" },
    ShellPayload { role: ShellProcessRole::Desktop, executable: "melania-desktop-surface",
        log: "desktop.log", config: "bootstrap-desktop-config" },
];
impl ShellProcessRole {
    fn payload(self) -> ShellPayload {
        SHELL_PAYLOADS.into_iter().find(|payload| payload.role == self)
            .expect("every server-owned shell role has one payload")
    }
}

// These paths never come from the disposable ISO.
fn packaged_command(
    paths: &crate::installed_shell_paths::InstalledShellPaths,
    role: ShellProcessRole,
    uid: u32,
    home: &Path,
    socket: &std::ffi::OsStr,
) -> Result<Command, Box<dyn Error>> {
    if uid == 0 || !home.is_absolute() || home == Path::new("/") ||
        !socket.as_bytes().strip_prefix(b"melania-native-seat-")
            .is_some_and(|s| s.len() == 1 && (b'1'..=b'8').contains(&s[0]))
    {
        return Err("invalid packaged shell launch identity".into());
    }
    let runtime = format!("/run/user/{uid}");
    let exe = match role { ShellProcessRole::Panel => &paths.panel, ShellProcessRole::Desktop => &paths.desktop };
    let search = std::env::join_paths([paths.bin_directory.as_path(), Path::new("/usr/bin"), Path::new("/bin")])?;
    let mut command = Command::new(exe);
    command.env_clear()
        .env("PATH", search)
        .env("HOME", home)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={runtime}/bus"))
        .env("WAYLAND_DISPLAY", socket)
        .env("GDK_BACKEND", "wayland")
        // Bounded wl_shm for the shell; scanout still uses DRM/GBM.
        .env("GSK_RENDERER", "cairo")
        .env("MELANIA_BUNDLE_DATA_DIR", &paths.data)
        .process_group(0)
        .stdin(Stdio::null());
    if let Some(library) = &paths.private_library {
        command.env("LD_LIBRARY_PATH", library.parent().ok_or("missing private library directory")?);
    }
    Ok(command)
}

type Login = melania_native::native_logind_session::NativeLoginSnapshot;
type UserBus = melania_native::native_user_bus::NativeUserBus;

pub(super) struct PackagedShell {
    login: std::sync::Arc<Login>,
    bus: std::sync::Arc<UserBus>,
    home: PathBuf,
    assets: crate::installed_shell_paths::InstalledShellPaths,
}

fn login_home(uid: u32) -> Result<PathBuf, Box<dyn Error>> {
    // NSS owns the account's home directory declaration, not the environment
    // inherited from the display manager. Bound the scratch buffer.
    let mut buffer = vec![0u8; 64 * 1024];
    let mut record = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut result = std::ptr::null_mut();
    let ret = unsafe { libc::getpwuid_r(uid, record.as_mut_ptr(), buffer.as_mut_ptr().cast(),
        buffer.len(), &mut result) };
    if ret != 0 || result != record.as_mut_ptr() {
        return Err("cannot resolve the authenticated user's home".into());
    }
    let record = unsafe { record.assume_init() };
    if record.pw_uid != uid || record.pw_dir.is_null() {
        return Err("installed shell account identity changed".into());
    }
    let home = PathBuf::from(std::ffi::OsStr::from_bytes(
        unsafe { std::ffi::CStr::from_ptr(record.pw_dir) }.to_bytes()));
    let m = fs::metadata(&home)?;
    if !home.is_absolute() || home == Path::new("/") || !m.is_dir() || m.uid() != uid {
        return Err("the authenticated user's home is not an owned directory".into());
    }
    Ok(home)
}

fn socket_stamp(uid: u32, socket: &std::ffi::OsStr) -> Result<(u64,u64), Box<dyn Error>> {
    let runtime = PathBuf::from("/run/user").join(uid.to_string());
    let parent = fs::symlink_metadata(&runtime)?;
    if !parent.file_type().is_dir() || parent.uid() != uid || parent.mode() & 0o777 != 0o700 {
        return Err("invalid packaged shell runtime directory".into());
    }
    let path=runtime.join(socket);
    let meta=fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || meta.uid() != uid {
        return Err("packaged shell Wayland socket has a foreign owner or type".into());
    }
    Ok((meta.dev(), meta.ino()))
}

impl PackagedShell {
    // Until the ordinary persistent renderer is ready, no external entry
    // constructs this authority. The disposable fixture cannot create it.
    #[allow(dead_code)]
    pub(super) fn observe(login: std::sync::Arc<Login>) -> Result<Self, Box<dyn Error>> {
        let observing = login.clone();
        let bus = crate::bounded_login_query(move || futures_lite::future::block_on(
            UserBus::read_for_login(&observing)).ok())
            .ok_or("cannot pin the installed shell user bus")?;
        let home = login_home(login.identity().uid())?;
        let assets = crate::installed_shell_paths::resolve_installed_shell()?;
        Ok(Self { login, bus:std::sync::Arc::new(bus), home, assets })
    }

    /// Recheck that this exact authenticated user session still owns the
    /// active seat and bus, before and after the renderer startup receipt.
    pub(super) fn check_renderer_seat(&self,seat:&str)->Result<(),Box<dyn Error>> {
        let identity=self.login.identity();
        let runtime=PathBuf::from("/run/user").join(identity.uid().to_string());
        if std::env::var_os("XDG_RUNTIME_DIR").as_deref()!=Some(runtime.as_os_str()) {
            return Err("packaged renderer runtime is not the authenticated user runtime".into());
        }
        if identity.seat()!=seat || unsafe {libc::getuid()}!=identity.uid() ||
            unsafe {libc::geteuid()}!=identity.uid() {
            return Err("packaged renderer has a different login user or seat".into());
        }
        let (login,bus)=(self.login.clone(),self.bus.clone());
        crate::bounded_login_query(move || futures_lite::future::block_on(async {
            bus.check_current(&login).await.ok()
        })).ok_or("packaged renderer lost its active login or user bus")?;
        Ok(())
    }

    fn spawn(&self, socket: &std::ffi::OsStr, role: ShellProcessRole)
        -> Result<NativeShellChild, Box<dyn Error>>
    {
        let uid = self.login.identity().uid();
        if unsafe {libc::getuid()} != uid || unsafe {libc::geteuid()} != uid {
            return Err("packaged shell launch is outside the authenticated user's process".into());
        }
        let mut command = packaged_command(&self.assets, role, uid, &self.home, socket)?;
        let before = socket_stamp(uid, socket)?;
        let (login, bus) = (self.login.clone(), self.bus.clone());
        crate::bounded_login_query(move || futures_lite::future::block_on(async {
            bus.check_current(&login).await.ok()
        })).ok_or("packaged shell lost its authenticated user bus")?;
        if socket_stamp(uid, socket)? != before {
            return Err("packaged shell Wayland socket changed before child start".into());
        }
        Ok(NativeShellChild(command.spawn()?))
    }
}

pub(super) enum ShellSource<'a> {
    DisposableQemu,
    // Becomes reachable only from the ordinary login's actual KMS path.
    #[allow(dead_code)]
    VerifiedPackage(&'a PackagedShell),
}

impl ShellSource<'_> {
    pub(super) fn spawn_role(&self, socket: &std::ffi::OsStr, role: ShellProcessRole)
        -> Result<NativeShellChild, Box<dyn Error>>
    {
        match self {
            Self::DisposableQemu => NativeShellChild::spawn_fixture_role(socket, role),
            Self::VerifiedPackage(p) => p.spawn(socket, role),
        }
    }
}

pub(super) struct NativeShellChild(Child);

impl NativeShellChild {
    fn spawn_fixture_role(socket: &std::ffi::OsStr, role: ShellProcessRole)
        -> Result<Self, Box<dyn Error>>
    {
        let uid = unsafe { libc::geteuid() };
        if uid == 0 || unsafe { libc::getuid() } != uid {
            return Err("native shell child needs an ordinary authenticated user".into());
        }
        let suffix = socket.as_bytes().strip_prefix(b"melania-native-seat-");
        if !suffix.is_some_and(|s| s.len() == 1 && (b'1'..=b'8').contains(&s[0])) {
            return Err("native shell child needs the compositor-owned Wayland socket".into());
        }
        let work = Path::new(WORK);
        let work_meta = fs::symlink_metadata(work)?;
        if !work_meta.is_dir() || work_meta.uid() != uid || work_meta.mode() & 0o777 != 0o700 {
            return Err("native shell child work directory is not privately owned".into());
        }
        let payload = role.payload();
        let executable = Path::new(PAYLOAD).join(payload.executable);
        let binary = fs::symlink_metadata(&executable)?;
        if executable.canonicalize()? != executable || !binary.is_file() || binary.uid() != 0 ||
            binary.mode() & 0o777 != 0o555 {
            return Err("native shell child is not the immutable VM payload".into());
        }
        let config = work.join(payload.config);
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&config)?;
        if role == ShellProcessRole::Desktop {
            // The disposable account's HOME is this private directory.
            // Provide an empty, real Desktop without touching the host.
            fs::DirBuilder::new().mode(0o700).create(work.join("Desktop"))?;
        }
        let log = OpenOptions::new().write(true).create_new(true).mode(0o600)
            .open(work.join(payload.log))?;
        let mut command = Command::new(executable);
        command.env_clear();
        let retained_mode=std::env::var("MELANIA_NATIVE_QEMU_RETAINED_PANEL");
        if role == ShellProcessRole::Panel && (retained_mode.as_deref()==Ok("INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU") ||
            (retained_mode.as_deref()==Ok("INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU") &&
             (std::env::var("MELANIA_NATIVE_QEMU_DESKTOP_POINTER").as_deref()==Ok("YES_DISPOSABLE_QEMU") ||
              std::env::var("MELANIA_NATIVE_QEMU_START").as_deref()==Ok("YES_DISPOSABLE_QEMU"))))
        {
            command.env("MELANIA_QEMU_PANEL_FREEZE_CLOCK", "YES_DISPOSABLE_QEMU");
        }
        if role == ShellProcessRole::Panel &&
            retained_mode.as_deref()==Ok("INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU") &&
            std::env::var("MELANIA_NATIVE_QEMU_START_SEARCH").as_deref()==Ok("YES_DISPOSABLE_QEMU")
        {
            command.env("MELANIA_QEMU_GTK_SEARCH_INPUT","YES_DISPOSABLE_QEMU");
            if std::env::var("MELANIA_NATIVE_QEMU_START_SETTINGS").as_deref()==Ok("YES_DISPOSABLE_QEMU") {
                command.env("MELANIA_QEMU_GTK_SETTINGS_PAYLOAD","YES_DISPOSABLE_QEMU");
            }
        }

        let child = command
            .env("PATH", "/usr/bin:/bin")
            .env("XDG_RUNTIME_DIR", format!("/run/user/{uid}"))
            .env("XDG_CONFIG_HOME", config)
            .env("HOME", work)
            .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path=/run/user/{uid}/bus"))
            .env("WAYLAND_DISPLAY", socket)
            .env("GDK_BACKEND", "wayland")
            .env("GSK_RENDERER", "cairo")
            .env("GTK_A11Y", "none")
            .env("GSETTINGS_BACKEND", "memory")
            .env("LD_LIBRARY_PATH", PAYLOAD)
            .env("MELANIA_BUNDLE_DATA_DIR", PAYLOAD)
            .process_group(0)
            .stdin(Stdio::null()).stdout(Stdio::from(log.try_clone()?)).stderr(Stdio::from(log))
            .spawn()?;
        Ok(Self(child))
    }
    pub(super) fn pid(&self) -> u32 { self.0.id() }
    pub(super) fn require_alive(&mut self) -> Result<(), Box<dyn Error>> {
        match self.0.try_wait()? {
            Some(status) => Err(format!("native shell child exited: {status}").into()),
            None => Ok(()),
        }
    }
}
impl Drop for NativeShellChild {
    fn drop(&mut self) {
        // Child::kill/wait targets only this owned child, never a PID found
        // in environment or an unrelated desktop. DRM cleanup is separate.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_children_use_installed_roles_and_no_fixture_environment() {
        use std::{ffi::OsStr, path::PathBuf};
        let prefix=PathBuf::from("/usr/lib/melania-desktop-preview");
        let bin=prefix.join("target/debug");
        let paths=crate::installed_shell_paths::InstalledShellPaths {
            data:prefix.clone(), bin_directory:bin.clone(), panel:bin.join("melania-panel"),
            desktop:bin.join("melania-desktop-surface"), settings:bin.join("melania-settings"),
            private_library:None,
        };
        let home=Path::new("/home/test-session");
        let socket=OsStr::new("melania-native-seat-1");
        for (role, expected) in [(ShellProcessRole::Panel,&paths.panel), (ShellProcessRole::Desktop,&paths.desktop)] {
            let cmd=packaged_command(&paths,role,1001,home,socket).unwrap();
            assert_eq!(cmd.get_program(),expected);
            let env=cmd.get_envs().collect::<std::collections::BTreeMap<_,_>>();
            assert_eq!(env.get(OsStr::new("HOME")),Some(&Some(home.as_os_str())));
            assert_eq!(env.get(OsStr::new("DBUS_SESSION_BUS_ADDRESS")),Some(&Some(OsStr::new("unix:path=/run/user/1001/bus"))));
            assert_eq!(env.get(OsStr::new("WAYLAND_DISPLAY")),Some(&Some(socket)));
            assert!(!env.keys().any(|key|key.as_bytes().windows(4).any(|window|window==b"QEMU")));
            assert_eq!(env.get(OsStr::new("GSK_RENDERER")),Some(&Some(OsStr::new("cairo"))));
            for absent in ["LD_LIBRARY_PATH", "XDG_CONFIG_HOME", "GSETTINGS_BACKEND", "DISPLAY"] {
                assert!(!env.contains_key(OsStr::new(absent)));
            }
        }
        assert!(packaged_command(&paths,ShellProcessRole::Panel,0,home,socket).is_err());
        assert!(packaged_command(&paths,ShellProcessRole::Panel,1001,Path::new("foreign"),socket).is_err());
        assert!(packaged_command(&paths,ShellProcessRole::Panel,1001,home,OsStr::new("../../other")).is_err());
    }

    #[test]
    fn each_owned_shell_role_has_a_separate_immutable_payload_and_private_paths() {
        let panel = ShellProcessRole::Panel.payload();
        let desktop = ShellProcessRole::Desktop.payload();
        assert_eq!((panel.executable, panel.log, panel.config),
            ("melania-panel", "panel.log", "bootstrap-config"));
        assert_eq!((desktop.executable, desktop.log, desktop.config),
            ("melania-desktop-surface", "desktop.log", "bootstrap-desktop-config"));
        for payload in SHELL_PAYLOADS {
            for name in [payload.executable, payload.log, payload.config] {
                assert!(matches!(Path::new(name).components().collect::<Vec<_>>().as_slice(),
                    [std::path::Component::Normal(_)]));
            }
        }
    }
}
