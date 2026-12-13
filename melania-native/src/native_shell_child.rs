//! Owned bootstrap child for the authenticated installed VM lane.
//! The caller has already pinned logind, the seat, DRM and the user bus.
//! This is not a general launcher or a production session registration.
use std::{
    error::Error, fs::{self, OpenOptions}, os::unix::{
        ffi::OsStrExt, fs::{MetadataExt, OpenOptionsExt}, process::CommandExt,
    }, path::Path, process::{Child, Command, Stdio},
};

const PAYLOAD: &str = "/mnt/melania-native-package";
const WORK: &str = "/run/melania-native-login/user";

pub(super) struct NativeShellChild(Child);

impl NativeShellChild {
    pub(super) fn spawn(socket: &std::ffi::OsStr) -> Result<Self, Box<dyn Error>> {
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
        let panel = Path::new(PAYLOAD).join("melania-panel");
        let binary = fs::symlink_metadata(&panel)?;
        if panel.canonicalize()? != panel || !binary.is_file() || binary.uid() != 0 ||
            binary.mode() & 0o777 != 0o555 {
            return Err("native shell child is not the immutable VM payload".into());
        }
        let config = work.join("bootstrap-config");
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&config)?;
        let log = OpenOptions::new().write(true).create_new(true).mode(0o600)
            .open(work.join("panel.log"))?;
        let mut command = Command::new(panel);
        command.env_clear();
        if std::env::var("MELANIA_NATIVE_QEMU_RETAINED_PANEL").as_deref()
            == Ok("INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU")
        {
            command.env("MELANIA_QEMU_PANEL_FREEZE_CLOCK", "YES_DISPOSABLE_QEMU");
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
