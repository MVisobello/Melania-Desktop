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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ShellRole { Panel, Desktop }

#[derive(Clone, Copy)]
struct ShellPayload {
    role: ShellRole,
    executable: &'static str,
    log: &'static str,
    config: &'static str,
}

// These are server-selected executable identities, never names supplied by a
// Wayland client. Keep per-role artifacts disjoint even if both are started on
// the same user bus and compositor socket.
const SHELL_PAYLOADS: [ShellPayload; 2] = [
    ShellPayload { role: ShellRole::Panel, executable: "melania-panel",
        log: "panel.log", config: "bootstrap-config" },
    ShellPayload { role: ShellRole::Desktop, executable: "melania-desktop-surface",
        log: "desktop.log", config: "bootstrap-desktop-config" },
];
impl ShellRole {
    pub(super) fn index(self)->usize {
        match self {Self::Panel=>0,Self::Desktop=>1}
    }
    pub(super) fn band(self)->melania_native::layer_surface_layout::ShellLayer {
        use melania_native::layer_surface_layout::ShellLayer;
        match self {Self::Panel=>ShellLayer::Top,Self::Desktop=>ShellLayer::Background}
    }
    pub(super) fn remove_from(self, output:u32)->melania_native::continuous_kms_stream::DirectGpuUpdate {
        melania_native::continuous_kms_stream::DirectGpuUpdate::RemoveLayer{output,layer:self.band()}
    }
    pub(super) fn label(self)->&'static str {
        match self {Self::Panel=>"PANEL",Self::Desktop=>"DESKTOP"}
    }
    fn payload(self) -> ShellPayload {
        SHELL_PAYLOADS.into_iter().find(|payload| payload.role == self)
            .expect("every server-owned shell role has one payload")
    }
}

pub(super) struct NativeShellChild(Child);

impl NativeShellChild {
    pub(super) fn spawn(socket: &std::ffi::OsStr) -> Result<Self, Box<dyn Error>> {
        Self::spawn_role(socket, ShellRole::Panel)
    }

    pub(super) fn spawn_role(socket: &std::ffi::OsStr, role: ShellRole)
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
        if role == ShellRole::Desktop {
            // The disposable account's HOME is this private directory.
            // Provide an empty, real Desktop without touching the host.
            fs::DirBuilder::new().mode(0o700).create(work.join("Desktop"))?;
        }
        let log = OpenOptions::new().write(true).create_new(true).mode(0o600)
            .open(work.join(payload.log))?;
        let mut command = Command::new(executable);
        command.env_clear();
        let retained_mode=std::env::var("MELANIA_NATIVE_QEMU_RETAINED_PANEL");
        if role == ShellRole::Panel && (retained_mode.as_deref()==Ok("INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU") ||
            (retained_mode.as_deref()==Ok("INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU") &&
             std::env::var("MELANIA_NATIVE_QEMU_DESKTOP_POINTER").as_deref()==Ok("YES_DISPOSABLE_QEMU")))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_targets_only_the_admitted_role_on_its_own_connector() {
        use melania_native::{continuous_kms_stream::DirectGpuUpdate,layer_surface_layout::ShellLayer};
        assert!(matches!(ShellRole::Panel.remove_from(36),
            DirectGpuUpdate::RemoveLayer{output:36,layer:ShellLayer::Top}));
        assert!(matches!(ShellRole::Desktop.remove_from(43),
            DirectGpuUpdate::RemoveLayer{output:43,layer:ShellLayer::Background}));
    }

    #[test]
    fn each_owned_shell_role_has_a_separate_immutable_payload_and_private_paths() {
        let panel = ShellRole::Panel.payload();
        let desktop = ShellRole::Desktop.payload();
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
