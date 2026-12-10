//! Proposed disposable credential handoff, not wired to the hold-only
//! profile. No path, argv, environment string, listener, or password log.
#![allow(dead_code)]
use crate::native_wake_auth::Password;
use std::{fs::File,io::{self,Read},os::{fd::{AsRawFd,OwnedFd},unix::fs::FileTypeExt},time::Instant};

const STORED_GREETD_TEST_SECRET_LEN:usize=48;

/// Unconstructible for now. A later *distinct* auth runner must first
/// independently prove both current optical heads while holding the same
/// exact wire lock, then verify root-admitted scope before opening this
/// boundary. Neither stdout markers nor a delay may construct the permit.
pub(crate) struct PostOpticalAuthPermit {
    _unissued:std::convert::Infallible,
}

pub(crate) struct InstalledTestPasswords {
    pub(crate) intentionally_wrong:Password,
    pub(crate) stored_correct:Password,
}

fn wipe(bytes:&mut [u8]) {
    for byte in bytes {
        // SAFETY: this is a uniquely owned writable byte.
        unsafe{std::ptr::write_volatile(byte,0);}
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

fn exact_stored(mut read:impl Read)->io::Result<InstalledTestPasswords>{
    let mut slot=vec![0u8;STORED_GREETD_TEST_SECRET_LEN].into_boxed_slice();
    let mut tail=[0u8];
    let input=read.read_exact(&mut slot).and_then(|_|read.read(&mut tail));
    let valid=matches!(input,Ok(0)) && slot.iter().all(|b|b.is_ascii_digit() || (b'a'..=b'f').contains(b));
    wipe(&mut tail);
    if !valid {
        wipe(&mut slot);
        return Err(io::Error::other("invalid private stored-test credential frame"));
    }
    let stored_correct=Password::from_owned(slot).ok_or_else(||io::Error::other("invalid credential frame"))?;
    // Guaranteed unequal to any canonical generated hexadecimal secret.
    // The test input is not a copy of the stored credential.
    let intentionally_wrong=Password::from_owned(vec![b'!';STORED_GREETD_TEST_SECRET_LEN].into_boxed_slice())
        .ok_or_else(||io::Error::other("invalid negative-test credential"))?;
    Ok(InstalledTestPasswords{intentionally_wrong,stored_correct})
}

fn anonymous_pipe_name(name:&std::ffi::OsStr)->bool {
    use std::os::unix::ffi::OsStrExt;
    name.as_bytes().strip_prefix(b"pipe:[").and_then(|b|b.strip_suffix(b"]"))
        .is_some_and(|id|!id.is_empty() && id.iter().all(u8::is_ascii_digit))
}

pub(crate) fn read_scoped_inherited_pipe(fd:OwnedFd,_permit:PostOpticalAuthPermit,deadline:Instant)
    ->io::Result<InstalledTestPasswords>{
    if Instant::now()>=deadline {return Err(io::Error::other("private credential scope expired"));}
    let file=File::from(fd);
    let actual=std::fs::read_link(format!("/proc/self/fd/{}",file.as_raw_fd()))?;
    if !file.metadata()?.file_type().is_fifo() || !anonymous_pipe_name(actual.as_os_str()){
        return Err(io::Error::other("expected inherited anonymous credential pipe"));
    }
    // SAFETY: only query this live owned descriptor's flags.
    let status=unsafe{libc::fcntl(file.as_raw_fd(),libc::F_GETFL)};
    let access=unsafe{libc::fcntl(file.as_raw_fd(),libc::F_GETFD)};
    if status<0 || access<0 || status&libc::O_ACCMODE!=libc::O_RDONLY ||
        status&libc::O_NONBLOCK==0 || access&libc::FD_CLOEXEC==0 {
        return Err(io::Error::other("credential pipe flags do not match one-shot scope"));
    }
    let pair=exact_stored(file)?;
    if Instant::now()>=deadline {return Err(io::Error::other("private credential scope expired"));}
    Ok(pair)
}

#[cfg(test)]
#[test]
fn exact_framing_has_no_suffix_truncation_or_ambiguous_canary(){
    let fake=vec![b'a';STORED_GREETD_TEST_SECRET_LEN];
    for wrong in ["/tmp/pipe:[1]","pipe:[]","pipe:[11] (deleted)","pipe:[not-a-number]","socket:[101]"] {
        assert!(!anonymous_pipe_name(std::ffi::OsStr::new(wrong)));
    }
    assert!(anonymous_pipe_name(std::ffi::OsStr::new("pipe:[1024]")));
    assert!(exact_stored(fake.as_slice()).is_ok());
    assert!(exact_stored(&fake[..fake.len()-1]).is_err());
    let mut extra=fake.clone();extra.push(b'z');
    assert!(exact_stored(extra.as_slice()).is_err());
    for bad in [b'!',0,b'A',b'\n'] {
        let mut bad_frame=fake.clone();bad_frame[0]=bad;
        assert!(exact_stored(bad_frame.as_slice()).is_err());
    }
}
