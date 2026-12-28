//! Notification preferences are deliberately independent of quiet mode.
//! Only a verified executable path can identify a muteable sender.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub const MAX_APPLICATIONS: usize = 64;
pub const MAX_EXECUTABLE: usize = 512;
const MAX_RULE_BYTES: u64 = 128 * 1024;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Exact absolute executable path, never a caller-provided application name,
/// desktop-entry hint, basename, wildcard, or command line.
pub fn eligible_executable(executable: &str) -> bool {
    if executable.len() > MAX_EXECUTABLE || executable.is_empty() ||
       executable.chars().any(|c| c.is_control()) {
        return false;
    }
    let path=Path::new(executable);
    if !path.is_absolute() ||
       path.components().any(|c|matches!(c,Component::ParentDir|Component::CurDir)) ||
       executable.ends_with(" (deleted)") {
        return false;
    }
    // Multiple applications share these launchers, runtimes and helpers.
    // System/authentication components are also never individually muted.
    let Some(name)=path.file_name().and_then(|n|n.to_str()) else{return false;};
    let name=name.to_ascii_lowercase();
    let protected=["notify-send","gdbus","busctl","dbus-send","flatpak","bwrap","snap",
        "sh","dash","bash","zsh","fish","busybox","env","wine","wine64","electron",
        "node","nodejs","java","gio","xdg-open","pkexec","sudo","doas","xdg-desktop-portal"];
    !protected.contains(&name.as_str()) &&
        !["python","perl","ruby","php","systemd","polkit","policykit","pam_","gnome-keyring",
          "gcr-","kwallet","gdm","lightdm","sddm","login","sshd","upower","udisks",
          "networkmanager","nm-applet","blueman","gnome-shell","kwin","melania-",
          "xdg-desktop-portal","pinentry","ssh-askpass","gpg-agent"]
            .iter().any(|prefix|name.starts_with(prefix)) &&
        !["polkit","policykit","askpass"].iter().any(|part|name.contains(part)) &&
        !executable.starts_with("/usr/lib/systemd/") &&
        !executable.starts_with("/usr/libexec/polkit") &&
        !executable.starts_with("/usr/lib/polkit")
}

/// A missing urgency hint is ordinary by specification. Unrecognised/malformed
/// urgency and system/security/authentication categories fail open.
pub fn ordinary_notification(urgency: Option<u8>, category: Option<&str>) -> bool {
    if urgency.is_some_and(|u|u>1) {return false;}
    if let Some(category)=category {
        let category=category.to_ascii_lowercase();
        let kind=category.split('.').next().unwrap_or("");
        if ["system","device","power","network"].contains(&kind) ||
           category.split(|c|c=='.'||c=='-'||c=='_').any(|part|
                ["security","auth","authentication","policy"].contains(&part)) {
            return false;
        }
    }
    true
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplicationRules {
    #[serde(default)]
    pub blocked: BTreeSet<String>,
}

impl ApplicationRules {
    pub fn is_blocked(&self, executable:&str, ordinary:bool)->bool {
        ordinary && eligible_executable(executable) && self.blocked.contains(executable)
    }
    fn validate(&self)->io::Result<()> {
        if self.blocked.len()>MAX_APPLICATIONS || self.blocked.iter().any(|key|!eligible_executable(key)) {
            return Err(io::Error::new(io::ErrorKind::InvalidData,"Regole delle notifiche non valide"));
        }
        Ok(())
    }
}

pub fn rules_path()->io::Result<PathBuf>{
    let base=match std::env::var_os("XDG_CONFIG_HOME").filter(|p|!p.is_empty()){
        Some(p)=>PathBuf::from(p),
        None=>PathBuf::from(std::env::var_os("HOME").ok_or_else(||
            io::Error::new(io::ErrorKind::NotFound,"HOME mancante"))?).join(".config"),
    };
    if !base.is_absolute(){return Err(io::Error::new(io::ErrorKind::InvalidInput,"XDG_CONFIG_HOME non assoluto"));}
    Ok(base.join("melania").join("notification-rules").join("blocked.json"))
}
fn private_dir(dir:&Path,create:bool)->io::Result<()>{
    let parent=dir.parent().ok_or_else(||io::Error::new(io::ErrorKind::InvalidInput,"Directory mancante"))?;
    if create {fs::create_dir_all(parent)?;}
    let uid=unsafe{libc::geteuid()};
    let meta=fs::symlink_metadata(parent)?;
    if !meta.is_dir() || meta.uid()!=uid {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied,"Directory Melania non sicura"));
    }
    if create{
        use std::os::unix::fs::DirBuilderExt;
        match fs::DirBuilder::new().mode(0o700).create(dir){
            Ok(())=>(),
            Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>(),
            Err(e)=>return Err(e),
        }
    }
    let meta=fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid()!=uid || meta.permissions().mode()&0o077!=0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied,"Directory regole non privata"));
    }
    Ok(())
}
pub fn read_rules(path:&Path)->io::Result<ApplicationRules>{
    let dir=path.parent().ok_or_else(||io::Error::new(io::ErrorKind::InvalidInput,"Directory mancante"))?;
    match private_dir(dir,false){
        Ok(())=>(),
        Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(ApplicationRules::default()),
        Err(e)=>return Err(e),
    }
    let file=match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK).open(path){
        Ok(f)=>f,
        Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(ApplicationRules::default()),
        Err(e)=>return Err(e),
    };
    let meta=file.metadata()?;
    if !meta.is_file() || meta.uid()!=unsafe{libc::geteuid()} || meta.nlink()!=1 ||
       meta.permissions().mode()&0o077!=0 || meta.len()>MAX_RULE_BYTES{
        return Err(io::Error::new(io::ErrorKind::PermissionDenied,"File regole non privato"));
    }
    let mut bytes=Vec::new();
    file.take(MAX_RULE_BYTES+1).read_to_end(&mut bytes)?;
    if bytes.len() as u64>MAX_RULE_BYTES {return Err(io::Error::new(io::ErrorKind::InvalidData,"Regole troppo grandi"));}
    let rules:ApplicationRules=serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    rules.validate()?;
    Ok(rules)
}

/// This page is the sole writer; reload the complete current set before every
/// change and replace atomically, without touching unrelated settings.
pub fn set_blocked(path:&Path,executable:&str,blocked:bool)->io::Result<ApplicationRules>{
    if !eligible_executable(executable){return Err(io::Error::new(io::ErrorKind::InvalidInput,"Applicazione non silenziabile"));}
    let dir=path.parent().ok_or_else(||io::Error::new(io::ErrorKind::InvalidInput,"Directory mancante"))?;
    private_dir(dir,true)?;
    let mut rules=read_rules(path)?;
    if blocked{rules.blocked.insert(executable.to_owned());}else{rules.blocked.remove(executable);}
    rules.validate()?;
    let temp=dir.join(format!(".rules-{}-{}.tmp",std::process::id(),NEXT_TEMP.fetch_add(1,Ordering::Relaxed)));
    let result=(||->io::Result<()>{
        let mut file=OpenOptions::new().write(true).create_new(true).mode(0o600)
            .custom_flags(libc::O_NOFOLLOW).open(&temp)?;
        serde_json::to_writer(&mut file,&rules).map_err(io::Error::other)?;
        file.flush()?;
        file.sync_all()?;
        fs::rename(&temp,path)?;
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    })();
    if result.is_err(){let _=fs::remove_file(&temp);}
    result?;
    Ok(rules)
}

/// The kernel resolves the executable, not the notification's display name.
/// Cross-mount-namespace and other-user processes remain unfilterable as their
/// paths are not necessarily meaningful in this session's filesystem.
pub fn executable_for_process(pid:u32,uid:u32)->Option<String>{
    if pid==0 || uid==0 || uid!=unsafe{libc::geteuid()} {return None;}
    let root=PathBuf::from(format!("/proc/{pid}"));
    let ours=fs::metadata("/proc/self/ns/mnt").ok()?;
    let theirs=fs::metadata(root.join("ns/mnt")).ok()?;
    if ours.dev()!=theirs.dev() || ours.ino()!=theirs.ino(){return None;}
    // Ensure real/effective/saved/fs user IDs still correspond to the caller.
    let status=fs::read_to_string(root.join("status")).ok()?;
    let ids=status.lines().find(|line|line.starts_with("Uid:"))?
        .split_whitespace().skip(1).map(|id|id.parse::<u32>().ok()).collect::<Option<Vec<_>>>()?;
    if ids.len()!=4 || ids.iter().any(|id|*id!=uid){return None;}
    let exe=fs::read_link(root.join("exe")).ok()?.into_os_string().into_string().ok()?;
    eligible_executable(&exe).then_some(exe)
}

#[cfg(test)]
mod tests{
    use super::*;
    fn test_path()->PathBuf{
        std::env::temp_dir().join(format!("melania-app-rules-{}-{}",std::process::id(),
            NEXT_TEMP.fetch_add(1,Ordering::Relaxed))).join("notification-rules").join("blocked.json")
    }
    #[test]fn ordinary_and_protected(){
        let mut r=ApplicationRules::default();r.blocked.insert("/usr/bin/mail".into());
        assert!(r.is_blocked("/usr/bin/mail",ordinary_notification(None,None)));
        assert!(!r.is_blocked("/usr/bin/mail",ordinary_notification(Some(2),None)));
        assert!(!r.is_blocked("/usr/bin/mail",ordinary_notification(None,Some("security.auth"))));
        assert!(!r.is_blocked("/usr/bin/mail",ordinary_notification(None,Some("device.error"))));
        assert!(!r.is_blocked("/opt/mail",true));
        for key in ["/usr/bin/notify-send","/usr/bin/python3","/usr/libexec/polkit-agent",
            "/usr/bin/melania-panel","/usr/bin/systemd-oomd","mail","/usr/bin/../bin/mail","/usr/bin/mail (deleted)"]{
            assert!(!eligible_executable(key),"{key}");
        }
    }
    #[test]fn persistence_is_private_atomic_and_exact(){
        let path=test_path();
        assert_eq!(read_rules(&path).unwrap(),ApplicationRules::default());
        let first=set_blocked(&path,"/usr/bin/mail",true).unwrap();
        assert_eq!(first,read_rules(&path).unwrap());
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode()&0o777,0o600);
        assert!(set_blocked(&path,"/usr/bin/calendar",true).unwrap().blocked.len()==2);
        assert_eq!(set_blocked(&path,"/usr/bin/mail",false).unwrap().blocked.into_iter().collect::<Vec<_>>(),["/usr/bin/calendar"]);
        assert!(set_blocked(&path,"/usr/bin/pkexec",true).is_err());
        fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).unwrap();
    }
    #[test]fn refuses_symlink_or_untrusted_file(){
        let path=test_path();set_blocked(&path,"/usr/bin/mail",true).unwrap();
        let target=path.with_file_name("target");
        fs::rename(&path,&target).unwrap();
        std::os::unix::fs::symlink(&target,&path).unwrap();
        assert!(read_rules(&path).is_err());
        assert!(set_blocked(&path,"/usr/bin/mail",false).is_err());
        fs::remove_file(&path).unwrap();
        fs::rename(&target,&path).unwrap();
        fs::set_permissions(&path,fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_rules(&path).is_err());
        fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).unwrap();
    }
}
