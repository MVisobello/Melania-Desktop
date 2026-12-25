//! Separate, fail-closed admission permit for a future physical preview.
//!
//! The VM fixture markers remain unrelated. A successful permit check is
//! not a login, PAM approval, DRM lease or frame proof. A physical launcher
//! must ALSO pin and recheck the authenticated active local logind seat,
//! VT, verified installed package, lock support and renderer ownership.
//! This module does not register any session entry or open a DRM device.
use std::{fs::{self, File, OpenOptions}, io::Read, os::{fd::{AsRawFd, FromRawFd}, unix::fs::{MetadataExt, OpenOptionsExt}}, path::Path};

const PERMIT_DIR: &str = "/run/melania-native-physical-preview";
const MAX_PERMIT: usize = 320;

#[derive(Debug, PartialEq, Eq)]
pub struct PhysicalPreviewPermit {
    uid: u32,
    seat: String,
    session: String,
    vt: u32,
    boot_id: String,
    package_commit: String,
}

fn seat_valid(seat: &str) -> bool {
    seat.starts_with("seat") && seat.len() > 4 && seat.len() <= 32 &&
        seat.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn session_valid(session: &str) -> bool {
    !session.is_empty() && session.len()<=64 &&
        session.as_bytes()[0].is_ascii_alphanumeric() &&
        session.bytes().all(|c|c.is_ascii_alphanumeric() || c==b'_' || c==b'-')
}

fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn boot_valid(boot: &str) -> bool {
    let mut parts = boot.split('-');
    [8, 4, 4, 4, 12].into_iter().all(|len| parts.next().is_some_and(|p| lower_hex(p, len))) &&
        parts.next().is_none()
}

fn directory_trusted(uid: u32, mode: u32) -> bool {
    uid == 0 && mode & 0o022 == 0
}

fn file_trusted(uid: u32, mode: u32, links: u64) -> bool {
    uid == 0 && mode & 0o7777 == 0o444 && links == 1
}

const INSTALLED_DIR: &str = "/usr/lib/melania-native-diagnostic";
const INSTALLED_EXE: &str = "/usr/lib/melania-native-diagnostic/melania-native";

fn package_file_trusted(uid: u32, mode: u32, links: u64, expected_mode: u32) -> bool {
    uid == 0 && mode & 0o7777 == expected_mode && links == 1
}

fn parse_installed_commit(bytes: &[u8]) -> Result<String, &'static str> {
    let commit = std::str::from_utf8(bytes).map_err(|_| "invalid installed commit encoding")?
        .strip_suffix('\n').ok_or("missing installed commit terminator")?;
    if !lower_hex(commit, 40) { return Err("invalid installed package commit"); }
    Ok(commit.to_owned())
}

fn open_pinned_regular(root: &File, name: &'static [u8]) -> std::io::Result<File> {
    let fd = unsafe {
        libc::openat(root.as_raw_fd(), name.as_ptr().cast(),
                     libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
    };
    if fd < 0 { return Err(std::io::Error::last_os_error()); }
    Ok(unsafe {File::from_raw_fd(fd)})
}

/// Read only the root-owned installed package and pin the actual running
/// executable's inode. A command-line or environment-supplied commit is
/// not trusted, and a process left running across package replacement is
/// not admitted. No DRM access or session launch occurs here.
fn read_verified_installed_commit() -> Result<String, Box<dyn std::error::Error>> {
    let root = OpenOptions::new().read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(Path::new(INSTALLED_DIR))?;
    let dir = root.metadata()?;
    if !dir.is_dir() || !directory_trusted(dir.uid(), dir.mode()) {
        return Err("untrusted installed diagnostic package directory".into());
    }
    let exe = open_pinned_regular(&root, b"melania-native\0")?;
    let installed = exe.metadata()?;
    if !installed.is_file() || !package_file_trusted(installed.uid(), installed.mode(), installed.nlink(), 0o755) ||
        fs::read_link("/proc/self/exe")? != Path::new(INSTALLED_EXE) {
        return Err("untrusted installed native executable".into());
    }
    let running = File::open("/proc/self/exe")?.metadata()?;
    if running.dev() != installed.dev() || running.ino() != installed.ino() {
        return Err("running native executable is no longer the installed package".into());
    }
    let file = open_pinned_regular(&root, b"COMMIT\0")?;
    let before = file.metadata()?;
    if !before.is_file() || !package_file_trusted(before.uid(), before.mode(), before.nlink(), 0o644) || before.len() != 41 {
        return Err("untrusted installed commit file".into());
    }
    let mut bytes=Vec::new();
    (&file).take(42).read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    if before.dev()!=after.dev() || before.ino()!=after.ino() ||
        before.len()!=bytes.len() as u64 || before.len()!=after.len() ||
        before.mtime()!=after.mtime() || before.mtime_nsec()!=after.mtime_nsec() ||
        !package_file_trusted(after.uid(), after.mode(), after.nlink(), 0o644) {
        return Err("installed commit changed while being read".into());
    }
    let current_exe = open_pinned_regular(&root, b"melania-native\0")?.metadata()?;
    let current_commit = open_pinned_regular(&root, b"COMMIT\0")?.metadata()?;
    let current_dir = fs::symlink_metadata(INSTALLED_DIR)?;
    if current_exe.dev()!=installed.dev() || current_exe.ino()!=installed.ino() ||
        current_commit.dev()!=before.dev() || current_commit.ino()!=before.ino() ||
        current_dir.dev()!=dir.dev() || current_dir.ino()!=dir.ino() ||
        !current_dir.is_dir() || !directory_trusted(current_dir.uid(),current_dir.mode()) {
        return Err("installed package replaced during admission".into());
    }
    Ok(parse_installed_commit(&bytes)?)
}

impl PhysicalPreviewPermit {
    fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.is_empty() || bytes.len() > MAX_PERMIT || !bytes.ends_with(b"\n") {
            return Err("invalid physical permit length");
        }
        let text = std::str::from_utf8(bytes).map_err(|_| "invalid physical permit encoding")?;
        let mut lines = text.split_terminator('\n');
        if lines.next() != Some("melania-native-physical-preview-v2") {
            return Err("invalid physical permit version");
        }
        let uid_text = lines.next().and_then(|v| v.strip_prefix("uid="))
            .ok_or("missing physical permit uid")?;
        let uid: u32 = uid_text.parse().map_err(|_| "invalid physical permit uid")?;
        if uid == 0 || uid.to_string() != uid_text {
            return Err("physical preview must bind a non-root canonical user");
        }
        let seat = lines.next().and_then(|v| v.strip_prefix("seat="))
            .filter(|s| seat_valid(s)).ok_or("invalid physical permit seat")?;
        let session=lines.next().and_then(|v|v.strip_prefix("session="))
            .filter(|s|session_valid(s)).ok_or("invalid physical permit session")?;
        let vt_text=lines.next().and_then(|v|v.strip_prefix("vt=")).ok_or("missing physical permit VT")?;
        let vt:u32=vt_text.parse().map_err(|_|"invalid physical permit VT")?;
        if !(1..=63).contains(&vt) || vt.to_string()!=vt_text {
            return Err("invalid physical permit canonical local VT");
        }
        let boot_id = lines.next().and_then(|v| v.strip_prefix("boot_id="))
            .filter(|s| boot_valid(s)).ok_or("invalid physical permit boot")?;
        let package_commit = lines.next().and_then(|v| v.strip_prefix("commit="))
            .filter(|s| lower_hex(s, 40)).ok_or("invalid physical permit commit")?;
        if lines.next().is_some() {
            return Err("unexpected physical permit data");
        }
        Ok(Self{uid, seat:seat.to_owned(), session:session.to_owned(), vt, boot_id:boot_id.to_owned(), package_commit:package_commit.to_owned()})
    }

    fn matches(&self,uid:u32,seat:&str,session:&str,vt:u32,boot_id:&str,commit:&str)->bool {
        self.uid==uid && self.seat==seat && self.session==session && self.vt==vt &&
            self.boot_id==boot_id && self.package_commit==commit
    }

    /// The caller must pass the independently authenticated active logind
    /// identity and the exact trusted installed-package commit, never
    /// values from arbitrary environment variables or client requests.
    /// The file is read anew at every admission, is bound to this boot,
    /// and is not sufficient to authorize a physical renderer by itself.
    pub fn read_for_verified_login(uid:u32,seat:&str,session:&str,vt:u32,commit:&str)
        -> Result<Self, Box<dyn std::error::Error>> {
        if uid == 0 || unsafe {libc::getuid()} != uid || unsafe {libc::geteuid()} != uid ||
            !seat_valid(seat) || !session_valid(session) || !(1..=63).contains(&vt) || !lower_hex(commit,40) {
            return Err("physical preview requires exactly the authenticated non-root package user".into());
        }
        // /run is kernel/administrator controlled. Refuse a symlink at
        // the private directory and file boundaries, and use openat on
        // the pinned directory rather than following a mutable path.
        let root = OpenOptions::new().read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(Path::new(PERMIT_DIR))?;
        let dir = root.metadata()?;
        if !dir.is_dir() || !directory_trusted(dir.uid(), dir.mode()) {
            return Err("untrusted physical preview permit directory".into());
        }
        let fd = unsafe {
            libc::openat(root.as_raw_fd(), b"permit\0".as_ptr().cast(),
                         libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        };
        if fd < 0 {return Err(std::io::Error::last_os_error().into());}
        let file = unsafe {File::from_raw_fd(fd)};
        let before = file.metadata()?;
        if !before.is_file() || !file_trusted(before.uid(), before.mode(), before.nlink()) ||
            before.len() > MAX_PERMIT as u64 {
            return Err("untrusted physical preview permit file".into());
        }
        let mut bytes=Vec::new();
        (&file).take((MAX_PERMIT+1) as u64).read_to_end(&mut bytes)?;
        let after = file.metadata()?;
        if before.dev()!=after.dev() || before.ino()!=after.ino() ||
            before.len()!=bytes.len() as u64 || before.len()!=after.len() ||
            before.mtime()!=after.mtime() || before.mtime_nsec()!=after.mtime_nsec() ||
            !file_trusted(after.uid(), after.mode(), after.nlink()) {
            return Err("physical preview permit changed while being read".into());
        }
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
        let boot = boot.strip_suffix('\n').ok_or("untrusted live boot id")?;
        if !boot_valid(boot) {return Err("invalid live boot id".into());}
        let permit=Self::parse(&bytes)?;
        if !permit.matches(uid,seat,session,vt,boot,commit) {
            return Err("physical preview permit does not match the live login, boot and package".into());
        }
        // A root administrator can revoke this opt-in by unlinking or
        // replacing it. Reopen through the pinned directory and separately
        // verify the live directory path; a removed old inode is not enough.
        let current_file=open_pinned_regular(&root,b"permit\0")?.metadata()?;
        let current_dir=fs::symlink_metadata(PERMIT_DIR)?;
        if !current_file.is_file() || !file_trusted(current_file.uid(),current_file.mode(),current_file.nlink()) ||
            current_file.dev()!=after.dev() || current_file.ino()!=after.ino() ||
            current_file.len()!=after.len() || current_file.mtime()!=after.mtime() ||
            current_file.mtime_nsec()!=after.mtime_nsec() || current_file.ctime()!=after.ctime() ||
            current_file.ctime_nsec()!=after.ctime_nsec() ||
            !current_dir.is_dir() || !directory_trusted(current_dir.uid(),current_dir.mode()) ||
            current_dir.dev()!=dir.dev() || current_dir.ino()!=dir.ino() {
            return Err("physical preview permit replaced during admission".into());
        }
        Ok(permit)
    }

    /// Future installer admission: bind to the exact running root-owned
    /// package rather than a caller-supplied revision, before any device
    /// is opened. Still requires verified login, PAM and DRM authority.
    pub fn read_for_verified_installed_login(uid:u32,seat:&str,session:&str,vt:u32)
        -> Result<Self, Box<dyn std::error::Error>> {
        let commit=read_verified_installed_commit()?;
        let permit=Self::read_for_verified_login(uid,seat,session,vt,&commit)?;
        permit.recheck_verified_installed_login()?;
        Ok(permit)
    }

    pub fn recheck_verified_installed_login(&self) -> Result<(), Box<dyn std::error::Error>> {
        if read_verified_installed_commit()?!=self.package_commit {
            return Err("installed native package changed since admission".into());
        }
        self.recheck()
    }

    /// Allow a launcher to revalidate the original admission after a
    /// potentially blocking setup step. Does not grant frame authority.
    pub fn recheck(&self) -> Result<(), Box<dyn std::error::Error>> {
        let current=Self::read_for_verified_login(self.uid,&self.seat,&self.session,self.vt,&self.package_commit)?;
        if &current != self {return Err("physical preview opt-in has changed".into());}
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const BOOT:&str="01234567-89ab-cdef-0123-456789abcdef";
    const COMMIT:&str="0123456789abcdef0123456789abcdef01234567";
    fn text() -> String {
        format!("melania-native-physical-preview-v2\nuid=1000\nseat=seat0\nsession=c1\nvt=2\nboot_id={BOOT}\ncommit={COMMIT}\n")
    }

    #[test]
    fn physical_preview_permit_matches_only_exact_identity() {
        let p=PhysicalPreviewPermit::parse(text().as_bytes()).unwrap();
        assert!(p.matches(1000,"seat0","c1",2,BOOT,COMMIT));
        assert!(!p.matches(1000,"seat0","c2",2,BOOT,COMMIT));
        assert!(!p.matches(1000,"seat0","c1",3,BOOT,COMMIT));
        assert!(!p.matches(1001,"seat0","c1",2,BOOT,COMMIT));
        assert!(!p.matches(1000,"seat1","c1",2,BOOT,COMMIT));
        assert!(!p.matches(1000,"seat0","c1",2,"different-boot",COMMIT));
        assert!(!p.matches(1000,"seat0","c1",2,BOOT,"different-commit"));
    }

    #[test]
    fn physical_preview_permit_rejects_bad_scope() {
        for invalid in [text().replace("uid=1000","uid=0"),
            text().replace("uid=1000","uid=01000"),text().replace("seat=seat0","seat=../seat0"),
            text().replace("session=c1","session=../c1"), text().replace("vt=2","vt=02"),
            text().replace("vt=2","vt=0"),text().replace("preview-v2","preview-v1"),
            text().replace(BOOT,"old-boot"),text().replace(COMMIT,&COMMIT.to_uppercase()),
            text().replace("commit=","commit= "),format!("{}extra=yes\n",text()),
            text().trim_end().to_owned(),format!("{}\n",text())] {
            assert!(PhysicalPreviewPermit::parse(invalid.as_bytes()).is_err());
        }
        assert!(PhysicalPreviewPermit::parse(&[0xff;MAX_PERMIT+1]).is_err());
    }

    #[test]
    fn physical_preview_permit_requires_pinned_installed_commit() {
        assert_eq!(parse_installed_commit(format!("{COMMIT}\n").as_bytes()).unwrap(), COMMIT);
        for invalid in [COMMIT.to_owned(), format!("{}\n",COMMIT.to_uppercase()),
            format!("{COMMIT}\n\n"), format!(" {COMMIT}\n"), "other\n".to_owned()] {
            assert!(parse_installed_commit(invalid.as_bytes()).is_err());
        }
        assert!(package_file_trusted(0,0o644,1,0o644));
        assert!(package_file_trusted(0,0o755,1,0o755));
        assert!(!package_file_trusted(1000,0o644,1,0o644));
        assert!(!package_file_trusted(0,0o664,1,0o644));
        assert!(!package_file_trusted(0,0o4755,1,0o755));
        assert!(!package_file_trusted(0,0o644,2,0o644));
    }

    #[test]
    fn physical_preview_permit_requires_root_owned_immutable_scope() {
        assert!(directory_trusted(0,0o755));
        assert!(!directory_trusted(1000,0o755));
        assert!(!directory_trusted(0,0o775));
        assert!(file_trusted(0,0o444,1));
        assert!(!file_trusted(1000,0o444,1));
        assert!(!file_trusted(0,0o644,1));
        assert!(!file_trusted(0,0o444,2));
    }
}
