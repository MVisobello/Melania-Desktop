//! Private, local-only XWayland authority for a verified native session.
//!
//! The compositor must keep the lease for the lifetime of the X server, confirm
//! readiness for the exact display and pass credentials only to eligible children.
//! Constructing an authority does not start a server or grant a native session.
use std::{ffi::OsStr, fs::{self, DirBuilder, File, OpenOptions}, io::{self, Read, Write},
    os::unix::{fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt}},
    path::{Path, PathBuf}, process::Command};

fn refuse() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid local X11 display or private authority directory")
}

fn field(file: &mut File, data: &[u8]) -> io::Result<()> {
    let length = u16::try_from(data.len()).map_err(|_| refuse())?;
    file.write_all(&length.to_be_bytes())?;
    file.write_all(data)
}

fn write_authority(directory: &Path, display: u16) -> io::Result<()> {
    let properties = fs::symlink_metadata(directory)?;
    if !directory.is_absolute() || !properties.is_dir()
        || properties.uid() != unsafe { libc::geteuid() }
        || properties.mode() & 0o777 != 0o700 {
        return Err(refuse());
    }
    let mut hostname = [0u8; 256];
    if unsafe { libc::gethostname(hostname.as_mut_ptr().cast(), hostname.len()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let length = hostname.iter().position(|byte| *byte == 0).filter(|n| *n > 0).ok_or_else(refuse)?;
    let mut cookie = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut cookie)?;
    let number = display.to_string();
    let path = directory.join("Xauthority");
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600)
        .custom_flags(libc::O_NOFOLLOW).open(&path)?;
    let result = (|| {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        // Xauthority FamilyLocal, host + exact display, not a wildcard.
        file.write_all(&256u16.to_be_bytes())?;
        field(&mut file, &hostname[..length])?;
        field(&mut file, number.as_bytes())?;
        field(&mut file, b"MIT-MAGIC-COOKIE-1")?;
        field(&mut file, &cookie)?;
        file.sync_all()
    })();
    if result.is_err() { let _ = fs::remove_file(path); }
    result
}

pub struct LocalXAuthority {
    directory: PathBuf,
    path: PathBuf,
    display: u16,
}

impl LocalXAuthority {
    /// Create a private, per-display credential lease beneath the session runtime.
    pub fn prepare(runtime: &Path, display: u16) -> io::Result<Self> {
        let attributes = fs::symlink_metadata(runtime)?;
        if !runtime.is_absolute() || !attributes.is_dir()
            || attributes.uid() != unsafe { libc::geteuid() }
            || attributes.mode() & 0o777 != 0o700 {
            return Err(refuse());
        }
        let mut nonce = [0u8; 16];
        File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        let suffix: String = nonce.iter().map(|n| format!("{n:02x}")).collect();
        let directory = runtime.join(format!("melania-xauth-{suffix}"));
        DirBuilder::new().mode(0o700).create(&directory)?;
        let path = directory.join("Xauthority");
        let authority = Self { directory, path, display };
        fs::set_permissions(&authority.directory, fs::Permissions::from_mode(0o700))?;
        write_authority(&authority.directory, display)?;
        Ok(authority)
    }

    /// Explicit arguments for a local-only, authenticated XWayland server.
    pub fn local_server_args(&self) -> [&OsStr; 4] {
        [OsStr::new("-nolisten"), OsStr::new("tcp"), OsStr::new("-auth"),
            self.path.as_os_str()]
    }

    /// Configure only the supplied child, after the caller validates WM readiness.
    /// A mismatched display leaves the command unchanged.
    pub fn configure_child(&self, reported_display: u32, child: &mut Command) -> io::Result<()> {
        if reported_display != u32::from(self.display) {
            return Err(refuse());
        }
        child.env("DISPLAY", format!(":{}", self.display));
        child.env("XAUTHORITY", &self.path);
        Ok(())
    }
}

impl Drop for LocalXAuthority {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_dir(&self.directory);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Runtime(PathBuf);
    impl Runtime {
        fn new() -> Self {
            let suffix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let path = std::env::temp_dir().join(format!(
                "melania-authority-test-{}-{suffix}", std::process::id()
            ));
            DirBuilder::new().mode(0o700).create(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            Self(path)
        }
    }
    impl Drop for Runtime {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn exact_display_scope_exclusive_file_and_cleanup() {
        let runtime = Runtime::new();
        let lease = LocalXAuthority::prepare(&runtime.0, 317).unwrap();
        let path = lease.path.clone();
        let directory = lease.directory.clone();
        assert_eq!(fs::metadata(&directory).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(lease.local_server_args(), [
            OsStr::new("-nolisten"), OsStr::new("tcp"),
            OsStr::new("-auth"), path.as_os_str(),
        ]);
        let original = fs::read(&path).unwrap();
        assert_eq!(&original[..2], &256u16.to_be_bytes());
        let mut fields = &original[2..];
        fn take_field<'a>(input: &mut &'a [u8]) -> &'a [u8] {
            let length = usize::from(u16::from_be_bytes(input[..2].try_into().unwrap()));
            let (field, rest) = input[2..].split_at(length);
            *input = rest;
            field
        }
        assert!(!take_field(&mut fields).is_empty());
        assert_eq!(take_field(&mut fields), b"317");
        assert_eq!(take_field(&mut fields), b"MIT-MAGIC-COOKIE-1");
        assert_eq!(take_field(&mut fields).len(), 16);
        assert!(fields.is_empty());
        assert!(write_authority(&directory, 317).is_err());
        assert!(fs::read(&path).unwrap() == original, "exclusive write changed authority");

        let mut command = Command::new("unused-test-client");
        assert!(lease.configure_child(318, &mut command).is_err());
        assert_eq!(command.get_envs().count(), 0);
        lease.configure_child(317, &mut command).unwrap();
        assert!(command.get_envs().any(|(key, value)|
            key == "DISPLAY" && value == Some(OsStr::new(":317"))));
        assert!(command.get_envs().any(|(key, value)|
            key == "XAUTHORITY" && value == Some(path.as_os_str())));
        drop(lease);
        assert!(!path.exists());
        assert!(!directory.exists());
    }

    #[test]
    fn refuses_shared_relative_or_symlink_runtime() {
        let runtime = Runtime::new();
        let shared = runtime.0.join("shared");
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(LocalXAuthority::prepare(&shared, 317).is_err());
        assert!(LocalXAuthority::prepare(Path::new("."), 317).is_err());
        let alias = runtime.0.join("alias");
        symlink(&runtime.0, &alias).unwrap();
        assert!(LocalXAuthority::prepare(&alias, 317).is_err());
        assert_eq!(fs::read_dir(shared).unwrap().count(), 0);
    }
}
