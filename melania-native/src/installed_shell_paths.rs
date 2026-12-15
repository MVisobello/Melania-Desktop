//! Package-owned shell assets for an ordinary native launch.
//! Resolving a package is read-only and does not authorize or spawn a child.
use std::{
    fs,
    io,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

const PACKAGE: &str = "/usr/lib/melania-desktop-preview";
const BINARIES: &str = "target/debug";
const PRIVATE_LIBRARY: &str =
    "target/melania-labwc-session/lib/libgtk4-layer-shell.so.0";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InstalledShellPaths {
    pub(crate) data: PathBuf,
    pub(crate) bin_directory: PathBuf,
    pub(crate) panel: PathBuf,
    pub(crate) desktop: PathBuf,
    pub(crate) settings: PathBuf,
    pub(crate) private_library: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Directory,
    Executable,
    Library,
}

#[derive(Clone, Copy)]
struct Entry {
    directory: bool,
    regular: bool,
    uid: u32,
    mode: u32,
}

fn entry(path: &Path) -> io::Result<Entry> {
    let m = fs::symlink_metadata(path)?;
    Ok(Entry {
        directory: m.file_type().is_dir(),
        regular: m.file_type().is_file(),
        uid: m.uid(),
        mode: m.mode() & 0o7777,
    })
}

fn trusted(entry: Entry, kind: Kind) -> bool {
    if entry.uid != 0 || entry.mode & 0o7022 != 0 {
        return false;
    }
    match kind {
        Kind::Directory => entry.directory && entry.mode & 0o001 != 0,
        Kind::Executable => entry.regular && entry.mode & 0o001 != 0,
        Kind::Library => entry.regular && entry.mode & 0o004 != 0,
    }
}

fn verify_path(
    path: &Path,
    kind: Kind,
    inspect: &mut impl FnMut(&Path) -> io::Result<Entry>,
) -> io::Result<()> {
    if !path.is_absolute()
        || path.components().any(|c| !matches!(c, Component::RootDir | Component::Normal(_)))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid installed shell path"));
    }
    // A non-root user must not be able to replace a checked binary through
    // an ancestor. Walk from the root, never follow links, and require the
    // real package paths rather than searching caller-controlled PATH.
    let mut ancestry: Vec<_> = path.ancestors().collect();
    ancestry.reverse();
    for ancestor in ancestry {
        let expected = if ancestor == path { kind } else { Kind::Directory };
        if !trusted(inspect(ancestor)?, expected) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("unsafe installed shell path: {}", ancestor.display()),
            ));
        }
    }
    Ok(())
}

pub(crate) fn resolve_installed_shell() -> io::Result<InstalledShellPaths> {
    resolve(&mut entry)
}

fn resolve(inspect: &mut impl FnMut(&Path) -> io::Result<Entry>) -> io::Result<InstalledShellPaths> {
    let data = PathBuf::from(PACKAGE);
    let bin_directory = data.join(BINARIES);
    let panel = bin_directory.join("melania-panel");
    let desktop = bin_directory.join("melania-desktop-surface");
    let settings = bin_directory.join("melania-settings");
    for path in [&panel, &desktop, &settings] {
        verify_path(path, Kind::Executable, inspect)?;
    }
    let library_path = data.join(PRIVATE_LIBRARY);
    // The path walk stops at a missing optional component only after
    // checking every existing ancestor; unsafe paths never fall back.
    let private_library = match verify_path(&library_path, Kind::Library, inspect) {
        Ok(()) => Some(library_path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    Ok(InstalledShellPaths { data, bin_directory, panel, desktop, settings, private_library })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packaged(p: &Path) -> io::Result<Entry> {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let directory = !matches!(
            name, "melania-panel" | "melania-desktop-surface" | "melania-settings" |
                "libgtk4-layer-shell.so.0"
        );
        Ok(Entry { directory, regular: !directory, uid: 0,
            mode: if directory || !name.ends_with(".so.0") {0o755} else {0o644} })
    }

    #[test]
    fn exact_packaged_roles_and_library_are_independent() {
        let p = resolve(&mut packaged).unwrap();
        assert_eq!(p.panel, Path::new(PACKAGE).join("target/debug/melania-panel"));
        assert_ne!(p.panel, p.desktop);
        assert_ne!(p.desktop, p.settings);
        assert_eq!(p.private_library, Some(Path::new(PACKAGE).join(PRIVATE_LIBRARY)));
    }

    #[test]
    fn refuses_writable_replaced_or_link_like_package_assets() {
        for target in ["/usr/lib", PACKAGE, "/usr/lib/melania-desktop-preview/target/debug/melania-panel"] {
            for mode in [0o777, 0o775, 0o4755] {
                assert_eq!(resolve(&mut |path| {
                    let mut e = packaged(path)?;
                    if path == Path::new(target) { e.mode = mode; }
                    Ok(e)
                }).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            }
        }
        assert_eq!(resolve(&mut |path| {
            let mut e = packaged(path)?;
            if path.ends_with("melania-settings") { e.regular = false; e.uid = 1000; }
            Ok(e)
        }).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn missing_private_library_is_not_a_permission_failure() {
        let p = resolve(&mut |path| {
            if path.ends_with(PRIVATE_LIBRARY) { return Err(io::ErrorKind::NotFound.into()); }
            packaged(path)
        }).unwrap();
        assert!(p.private_library.is_none());
        assert_eq!(resolve(&mut |path| {
            let mut e = packaged(path)?;
            if path.ends_with("melania-labwc-session") { e.directory = false; }
            if path.ends_with(PRIVATE_LIBRARY) { return Err(io::ErrorKind::NotFound.into()); }
            Ok(e)
        }).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(resolve(&mut |path| {
            if path.ends_with("melania-settings") { return Err(io::ErrorKind::NotFound.into()); }
            packaged(path)
        }).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn read_only_real_fs_path_rejects_noncanonical_targets() {
        assert!(resolve_installed_shell().is_err() || Path::new(PACKAGE).is_dir());
        assert!(verify_path(Path::new("not-absolute"), Kind::Executable, &mut entry).is_err());
    }
}
