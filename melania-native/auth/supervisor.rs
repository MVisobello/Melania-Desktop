//! Experimental isolated worker lifecycle. Nothing in the active Wayland
//! bridge creates this supervisor or uses its receipt to resume a session.

use std::{
    fs, io::{self, Write}, net::Shutdown, num::NonZeroU64,
    os::{fd::OwnedFd, unix::{fs::MetadataExt, net::UnixStream}},
    path::{Path, PathBuf}, process::{Command, Stdio},
    sync::{Arc, atomic::{AtomicBool, Ordering, compiler_fence}},
    thread::{self, JoinHandle}, time::{Duration, Instant},
};

#[path = "replay.rs"]
pub mod replay;

#[path = "prompt_entry.rs"]
pub(crate) mod prompt_entry;

const VERIFIER: &str = "/usr/libexec/melania/pam-verifier";
const DEADLINE: Duration = Duration::from_secs(8);
const MAX_PASSWORD: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WakeScope {
    pub sleep: NonZeroU64,
    pub lock: NonZeroU64,
    pub lease: NonZeroU64,
    pub topology: NonZeroU64,
}

/// Independent scope for ordinary locking. There is deliberately no sleep
/// generation here, and a wake receipt has a different Rust type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct SessionReauthScope {
    pub(crate) lock: NonZeroU64,
    pub(crate) seat: NonZeroU64,
    pub(crate) lease: NonZeroU64,
    pub(crate) topology: NonZeroU64,
}

// The compositor owns this buffer. The caller must likewise clear any
// original editor/input storage and must never log the password.
pub struct Password(Box<[u8]>);

impl Password {
    #[cfg(test)]
    #[allow(dead_code)] // The standalone PAM supervisor test excludes keyboard tests.
    pub(crate) fn matches_test_bytes(&self, expected:&[u8])->bool {
        &*self.0==expected
    }

    pub fn from_owned(bytes: Box<[u8]>) -> Option<Self> {
        let value = Self(bytes);
        (!value.0.is_empty() && value.0.len() <= MAX_PASSWORD &&
            !value.0.contains(&0)).then_some(value)
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        wipe_bytes(&mut self.0);
    }
}

fn wipe_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: this is a uniquely borrowed live byte.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

struct Pending<S> {
    serial: u64,
    scope: S,
    deadline: Instant,
    cancel: Arc<AtomicBool>,
    worker: JoinHandle<bool>,
    diagnostic: bool,
    observed_poll: bool,
}

/// Deliberately non-cloneable and constructible only by the owning supervisor.
pub struct ScopedReceipt<S> {
    supervisor: Arc<()>,
    scope: S,
    serial: u64,
}

pub enum ScopedAttemptStatus<S> {
    Idle,
    Waiting,
    Denied,
    Verified(ScopedReceipt<S>),
}

pub struct ScopedAuthSupervisor<S> {
    owner: Arc<()>,
    serial: u64,
    pending: Option<Pending<S>>,
    issued: Option<(S, u64, Instant)>,
}

pub type WakeAuthSupervisor = ScopedAuthSupervisor<WakeScope>;
pub type Receipt = ScopedReceipt<WakeScope>;
pub type AttemptStatus = ScopedAttemptStatus<WakeScope>;
pub(crate) type SessionAuthSupervisor = ScopedAuthSupervisor<SessionReauthScope>;
pub(crate) type SessionAuthReceipt = ScopedReceipt<SessionReauthScope>;

impl<S> Default for ScopedAuthSupervisor<S> {
    fn default() -> Self {
        Self { owner: Arc::new(()), serial: 0, pending: None, issued: None }
    }
}

impl ScopedAuthSupervisor<WakeScope> {
    pub fn begin(&mut self, scope: WakeScope, password: Password) -> io::Result<()> {
        self.start(scope, password, PathBuf::from(VERIFIER), DEADLINE, true)
    }
}

impl ScopedAuthSupervisor<SessionReauthScope> {
    /// Only the future session-owned protected editor may call this, after
    /// checking that this seat and lock are still live. The worker applies
    /// the same pinned system PAM policy, not a result from the wake path.
    pub(crate) fn begin_session(&mut self, scope: SessionReauthScope, password: Password)
        -> io::Result<()> {
        self.start(scope, password, PathBuf::from(VERIFIER), DEADLINE, true)
    }

    /// The caller must independently verify the disposable combined lock
    /// fixture. This only records fixed phase receipts, never credential data.
    pub(crate) fn begin_session_vm_receipts(&mut self, scope: SessionReauthScope, password: Password)
        -> io::Result<()> {
        self.start_reported(scope, password, PathBuf::from(VERIFIER), DEADLINE, true, true)
    }
}

impl<S: Copy + Eq> ScopedAuthSupervisor<S> {
    fn start(
        &mut self, scope: S, password: Password, path: PathBuf,
        timeout: Duration, require_installed: bool,
    ) -> io::Result<()> {
        self.start_reported(scope, password, path, timeout, require_installed, false)
    }

    fn start_reported(
        &mut self, scope: S, password: Password, path: PathBuf,
        timeout: Duration, require_installed: bool, diagnostic: bool,
    ) -> io::Result<()> {
        if self.pending.is_some() {
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }
        self.issued = None;
        self.serial = self.serial.checked_add(1)
            .ok_or_else(|| io::Error::other("authentication counter exhausted"))?;
        let deadline = Instant::now().checked_add(timeout)
            .ok_or_else(|| io::Error::other("invalid authentication deadline"))?;
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let serial = self.serial;
        let worker = thread::Builder::new().name("melania-pam-auth".into())
            .spawn(move || {
                let report = |stage: &str| {
                    if diagnostic {println!("MELANIA_NATIVE_VM_PAM_WORKER={serial} {stage}");}
                };
                report("started");
                if require_installed && !trusted_helper(&path) {
                    report("helper_refused");
                    return false;
                }
                let success = run_worker(&path, password, deadline, &cancelled, report);
                report(if success {"verified"} else {"not_verified"});
                success
            })?;
        self.pending = Some(Pending { serial, scope, deadline, cancel, worker,
            diagnostic, observed_poll:false });
        Ok(())
    }

    // Revocation never waits for the worker and never frees the attempt slot
    // while an old child could still be running.
    pub fn revoke(&mut self) {
        self.issued = None;
        if let Some(attempt) = &self.pending {
            attempt.cancel.store(true, Ordering::Release);
        }
    }

    pub fn poll(&mut self, scope: S) -> ScopedAttemptStatus<S> {
        let Some(attempt) = self.pending.as_mut() else { return ScopedAttemptStatus::Idle };
        if attempt.diagnostic && !attempt.observed_poll {
            println!("MELANIA_NATIVE_VM_PAM_POLL={} first",attempt.serial);
            attempt.observed_poll=true;
        }
        if scope != attempt.scope || Instant::now() >= attempt.deadline {
            attempt.cancel.store(true, Ordering::Release);
        }
        if !attempt.worker.is_finished() {
            return ScopedAttemptStatus::Waiting;
        }
        let attempt = self.pending.take().expect("checked pending worker");
        let success = attempt.worker.join().unwrap_or(false);
        if attempt.diagnostic {
            println!("MELANIA_NATIVE_VM_PAM_POLL={} completed",attempt.serial);
        }
        if !success || attempt.cancel.load(Ordering::Acquire) ||
            scope != attempt.scope || Instant::now() >= attempt.deadline {
            return ScopedAttemptStatus::Denied;
        }
        self.issued = Some((scope, attempt.serial, attempt.deadline));
        ScopedAttemptStatus::Verified(ScopedReceipt {
            supervisor: self.owner.clone(), scope, serial: attempt.serial,
        })
    }

    // This only permits starting authenticated scene replay. Ordinary input
    // must still wait for verified current-generation scanout on all heads.
    pub fn consume(&mut self, receipt: ScopedReceipt<S>, current: S) -> bool {
        if !Arc::ptr_eq(&receipt.supervisor, &self.owner) || receipt.scope != current {
            return false;
        }
        let Some((scope, serial, deadline)) = self.issued else { return false };
        if receipt.scope != scope || receipt.serial != serial {
            return false;
        }
        self.issued = None;
        Instant::now() < deadline
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn isolated_receipt_for_sleep_tests(
    supervisor:&mut WakeAuthSupervisor,scope:WakeScope,
)->Receipt {
    supervisor.serial+=1;
    supervisor.issued=Some((scope,supervisor.serial,Instant::now()+DEADLINE));
    Receipt{supervisor:supervisor.owner.clone(),scope,serial:supervisor.serial}
}

impl<S> Drop for ScopedAuthSupervisor<S> {
    fn drop(&mut self) {
        if let Some(attempt) = &self.pending {
            attempt.cancel.store(true, Ordering::Release);
        }
    }
}

fn trusted_helper(path: &Path) -> bool {
    if path != Path::new(VERIFIER) { return false; }
    for (index, part) in path.ancestors().enumerate() {
        let Ok(m) = fs::symlink_metadata(part) else { return false };
        let mode = m.mode();
        if m.uid() != 0 || mode & 0o022 != 0 ||
            (index == 0 && (!m.is_file() || mode & 0o111 == 0 || mode & 0o6000 != 0)) ||
            (index > 0 && !m.is_dir()) {
            return false;
        }
    }
    true
}

pub(crate) fn installed_session_policy_ready()->bool {
    trusted_helper(Path::new(VERIFIER)) &&
        Path::new("/etc/pam.d/melania-native-lock").ancestors().enumerate().all(|(index,part)|{
            fs::symlink_metadata(part).is_ok_and(|metadata|metadata.uid()==0 &&
                metadata.mode()&0o022==0 &&
                if index==0 {metadata.is_file()} else {metadata.is_dir()})
        })
}

#[cfg(test)]
#[test]
fn installed_policy_is_never_admitted_without_the_canonical_trusted_helper() {
    assert!(!trusted_helper(Path::new("/usr/libexec/melania/other-verifier")));
    if !trusted_helper(Path::new(VERIFIER)) {
        assert!(!installed_session_policy_ready());
    } else if installed_session_policy_ready() {
        let policy=fs::symlink_metadata("/etc/pam.d/melania-native-lock").unwrap();
        assert!(policy.is_file() && policy.uid()==0 && policy.mode()&0o022==0);
    }
}

fn run_worker(path: &Path, password: Password, deadline: Instant, cancel: &AtomicBool,
    report: impl Fn(&str),
) -> bool {
    let expired = || cancel.load(Ordering::Acquire) || Instant::now() >= deadline;
    if expired() { return false; }
    let Ok((mut parent, child_socket)) = UnixStream::pair() else { return false };
    let child_fd: OwnedFd = child_socket.into();
    let mut command = Command::new(path);
    command.env_clear().current_dir("/")
        .stdin(Stdio::from(child_fd)).stdout(Stdio::null()).stderr(Stdio::null());
    let Ok(mut child) = command.spawn() else { report("spawn_failed"); return false };
    report("spawned");
    // Command still owns a duplicate child endpoint after spawn.
    drop(command);
    let remaining = deadline.saturating_duration_since(Instant::now());
    let delivered = !expired() && parent.set_write_timeout(Some(remaining)).is_ok() &&
        parent.write_all(&(password.0.len() as u16).to_be_bytes()).is_ok() &&
        parent.write_all(&password.0).is_ok() && parent.shutdown(Shutdown::Write).is_ok();
    drop(password);
    drop(parent);
    report(if delivered {"frame_delivered"} else {"frame_failed"});
    if delivered {
        while !expired() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    report(if status.success() {"helper_exit_success"} else {"helper_exit_failure"});
                    return status.success() && !expired();
                },
                Ok(None) => thread::sleep(Duration::from_millis(5)),
                Err(_) => break,
            }
        }
    }
    // This is the private worker thread, never the compositor reactor.
    report("retire");
    let _ = child.kill();
    let _ = child.wait();
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::PermissionsExt, sync::atomic::AtomicU32};

    #[test]
    fn ordinary_and_wake_use_separate_receipt_types() {
        use std::any::TypeId;
        // The standalone PAM build also checks that the two entry points
        // accept only their own scope type without starting a worker here.
        let _: fn(&mut SessionAuthSupervisor, SessionReauthScope, Password) -> io::Result<()> =
            SessionAuthSupervisor::begin_session;
        let _: fn(&mut WakeAuthSupervisor, WakeScope, Password) -> io::Result<()> =
            WakeAuthSupervisor::begin;
        assert_ne!(TypeId::of::<Receipt>(), TypeId::of::<SessionAuthReceipt>());
        let scope = SessionReauthScope {
            lock: NonZeroU64::MIN, seat: NonZeroU64::MIN,
            lease: NonZeroU64::MIN, topology: NonZeroU64::MIN,
        };
        let mut ordinary = SessionAuthSupervisor::default();
        ordinary.revoke();
        assert!(matches!(ordinary.poll(scope), ScopedAttemptStatus::Idle));
    }

    static NEXT: AtomicU32 = AtomicU32::new(1);

    struct Fixture(PathBuf);
    impl Fixture {
        fn new(script: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "melania-supervisor-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            let script_path = path.join("check");
            fs::write(&script_path, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700)).unwrap();
            Self(path)
        }

        fn start(&self, auth: &mut WakeAuthSupervisor, scope: WakeScope, timeout: Duration) {
            let password = Password::from_owned(b"abc".to_vec().into_boxed_slice()).unwrap();
            auth.start(scope, password, self.0.join("check"), timeout, false).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    fn scope(lock: u64) -> WakeScope {
        WakeScope {
            sleep: NonZeroU64::MIN, lock: NonZeroU64::new(lock).unwrap(),
            lease: NonZeroU64::MIN, topology: NonZeroU64::MIN,
        }
    }

    fn await_result(auth: &mut WakeAuthSupervisor, current: WakeScope) -> AttemptStatus {
        let limit = Instant::now() + Duration::from_secs(3);
        loop {
            let result = auth.poll(current);
            if !matches!(result, AttemptStatus::Waiting) { return result; }
            assert!(Instant::now() < limit, "worker did not reap");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn exact_private_frame_and_child_status_bind_a_single_receipt() {
        let fixture = Fixture::new(
            r#"test "$(/usr/bin/od -An -v -tx1 | /usr/bin/tr -d ' \n')" = 0003616263"#);
        let mut auth = WakeAuthSupervisor::default();
        fixture.start(&mut auth, scope(1), Duration::from_secs(2));
        let AttemptStatus::Verified(receipt) = await_result(&mut auth, scope(1)) else {
            panic!("real child did not acknowledge the exact frame")
        };
        assert!(auth.consume(receipt, scope(1)));
        assert!(matches!(auth.poll(scope(1)), AttemptStatus::Idle));
    }

    #[test]
    fn a_new_lock_cannot_receive_an_old_success() {
        let fixture = Fixture::new("/usr/bin/cat >/dev/null; exit 0");
        let mut auth = WakeAuthSupervisor::default();
        fixture.start(&mut auth, scope(1), Duration::from_secs(2));
        assert!(matches!(await_result(&mut auth, scope(2)), AttemptStatus::Denied));
    }

    #[test]
    fn expired_child_is_reaped_without_accepting_other_work_early() {
        let fixture = Fixture::new("exec /bin/sleep 15");
        let mut auth = WakeAuthSupervisor::default();
        fixture.start(&mut auth, scope(1), Duration::from_millis(100));
        let password = Password::from_owned(b"abc".to_vec().into_boxed_slice()).unwrap();
        assert_eq!(auth.begin(scope(2), password).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(matches!(await_result(&mut auth, scope(1)), AttemptStatus::Denied));
    }

    #[test]
    fn revoked_and_foreign_receipts_do_not_authorize_replay() {
        let fixture = Fixture::new("/usr/bin/cat >/dev/null; exit 0");
        let mut auth = WakeAuthSupervisor::default();
        let mut other = WakeAuthSupervisor::default();
        fixture.start(&mut auth, scope(1), Duration::from_secs(2));
        let AttemptStatus::Verified(receipt) = await_result(&mut auth, scope(1)) else { panic!() };
        assert!(!other.consume(receipt, scope(1)));
        fixture.start(&mut auth, scope(1), Duration::from_secs(2));
        let AttemptStatus::Verified(receipt) = await_result(&mut auth, scope(1)) else { panic!() };
        auth.revoke();
        assert!(!auth.consume(receipt, scope(1)));
    }

    fn outputs() -> [replay::Route; 2] {
        let route = |connector, crtc| replay::Route {
            connector: std::num::NonZeroU32::new(connector).unwrap(),
            crtc: std::num::NonZeroU32::new(crtc).unwrap(),
            mode: NonZeroU64::MIN,
        };
        [route(15, 51), route(22, 52)]
    }

    fn current() -> replay::ReplayScope {
        scope(1)
    }

    fn frame(route: replay::Route, buffer: u32) -> replay::Presentation {
        replay::Presentation { route, front: std::num::NonZeroU32::new(buffer).unwrap(), flip: NonZeroU64::MIN }
    }

    fn fixture_replay() -> replay::ReplayGate {
        let fixture = Fixture::new("/usr/bin/cat >/dev/null; exit 0");
        let mut auth = WakeAuthSupervisor::default();
        fixture.start(&mut auth, scope(1), Duration::from_secs(2));
        let AttemptStatus::Verified(receipt) = await_result(&mut auth, scope(1)) else { panic!() };
        replay::ReplayGate::begin(&mut auth, receipt, current(), &outputs()).unwrap()
    }

    fn check_both_heads(mut gate: replay::ReplayGate) {
        let [a, b] = outputs();
        assert!(!gate.input_ready(current()));
        let front = frame(a, 81);
        let token = gate.queue(current(), front).unwrap();
        assert!(!gate.confirm(current(), token, front).unwrap());
        assert!(!gate.input_ready(current()));
        let front = frame(b, 82);
        let token = gate.queue(current(), front).unwrap();
        assert!(gate.confirm(current(), token, front).unwrap());
        assert!(gate.input_ready(current()));
        gate.invalidate();
        assert!(!gate.input_ready(current()));
    }

    #[test]
    fn authentication_is_not_enough_without_both_current_first_frames() {
        check_both_heads(fixture_replay());
    }

    #[test]
    fn incorrect_front_and_foreign_ticket_fail_closed() {
        let mut gate = fixture_replay();
        let route = outputs()[0];
        let ticket = gate.queue(current(), frame(route, 81)).unwrap();
        assert_eq!(gate.confirm(current(), ticket, frame(route, 82)),
                   Err(replay::ReplayError::IncorrectAcknowledgement));
        assert!(matches!(gate.queue(current(), frame(route, 81)), Err(replay::ReplayError::StaleOrExpired)));

        let mut gate = fixture_replay();
        let mut other = fixture_replay();
        let front = frame(route, 81);
        gate.queue(current(), front).unwrap();
        let foreign = other.queue(current(), front).unwrap();
        assert_eq!(gate.confirm(current(), foreign, front),
                   Err(replay::ReplayError::IncorrectAcknowledgement));
        assert!(!gate.input_ready(current()));
    }

    #[test]
    fn topology_change_also_invalidates_the_authentication_before_first_frame() {
        let fixture = Fixture::new("/usr/bin/cat >/dev/null; exit 0");
        let mut auth = WakeAuthSupervisor::default();
        fixture.start(&mut auth, scope(1), Duration::from_secs(2));
        let AttemptStatus::Verified(receipt) = await_result(&mut auth, scope(1)) else { panic!() };
        let changed = replay::ReplayScope { topology: NonZeroU64::new(2).unwrap(), ..current() };
        assert!(matches!(replay::ReplayGate::begin(&mut auth, receipt, changed, &outputs()),
                         Err(replay::ReplayError::AuthenticationDenied)));
    }

    #[test]
    fn topology_change_revokes_pending_replay_even_when_the_old_head_returns() {
        let mut gate = fixture_replay();
        let front = frame(outputs()[0], 81);
        let ticket = gate.queue(current(), front).unwrap();
        let changed = replay::ReplayScope { topology: NonZeroU64::new(2).unwrap(), ..current() };
        assert_eq!(gate.confirm(changed, ticket, front), Err(replay::ReplayError::StaleOrExpired));
        assert!(!gate.input_ready(current()));
    }

    #[test]
    #[ignore = "requires the isolated libpam fixture built by the Python test"]
    fn real_pam_worker_with_private_fixture() {
        let path = PathBuf::from(std::env::var_os("MELANIA_PAM_FIXTURE_BINARY").unwrap());
        assert!(path.is_absolute());
        let mut auth = WakeAuthSupervisor::default();
        for (bytes, expected) in [(b"incorrect".as_slice(), false), (b"melania-ci-only", true)] {
            let password = Password::from_owned(bytes.to_vec().into_boxed_slice()).unwrap();
            auth.start(scope(1), password, path.clone(), Duration::from_secs(3), false).unwrap();
            match await_result(&mut auth, scope(1)) {
                AttemptStatus::Verified(receipt) => {
                    assert!(expected);
                    let gate = replay::ReplayGate::begin(&mut auth, receipt, current(), &outputs()).unwrap();
                    check_both_heads(gate);
                }
                AttemptStatus::Denied => assert!(!expected),
                _ => panic!("worker produced no final result"),
            }
        }
    }

    #[test]
    #[ignore = "requires a disposable non-root system account and a pam_unix policy"]
    fn real_unix_account_worker() {
        use std::io::Read;
        let path = PathBuf::from(std::env::var_os("MELANIA_PAM_FIXTURE_BINARY").unwrap());
        assert!(path.is_absolute());

        // The randomly generated test credential is inherited only on
        // stdin, not in arguments, environment, assertions, or logs.
        let mut secret = Vec::new();
        std::io::stdin().take((MAX_PASSWORD + 1) as u64).read_to_end(&mut secret).unwrap();
        let correct = Password::from_owned(secret.into_boxed_slice()).expect("fixture credential");
        let wrong = Password::from_owned(b"not-the-random-test-credential".to_vec().into_boxed_slice()).unwrap();
        let locked = std::env::var_os("MELANIA_EXPECT_LOCKED_ACCOUNT").is_some();
        let mut auth = WakeAuthSupervisor::default();

        for (password, expected) in [(wrong, false), (correct, !locked)] {
            auth.start(scope(1), password, path.clone(), DEADLINE, false).unwrap();
            let limit = Instant::now() + Duration::from_secs(10);
            loop {
                match auth.poll(scope(1)) {
                    AttemptStatus::Waiting => {
                        assert!(Instant::now() < limit, "PAM attempt did not finish");
                        thread::sleep(Duration::from_millis(5));
                    }
                    AttemptStatus::Verified(receipt) => {
                        assert!(expected, "unexpected PAM admission");
                        let gate = replay::ReplayGate::begin(&mut auth, receipt, current(), &outputs()).unwrap();
                        check_both_heads(gate);
                        break;
                    }
                    AttemptStatus::Denied => {
                        assert!(!expected, "the account's configured credential was denied");
                        break;
                    }
                    AttemptStatus::Idle => panic!("missing PAM attempt"),
                }
            }
        }
    }

    #[test]
    fn failed_exec_and_child_denial_are_not_receipts() {
        let fixture = Fixture::new("/usr/bin/cat >/dev/null; exit 1");
        let mut auth = WakeAuthSupervisor::default();
        fixture.start(&mut auth, scope(1), Duration::from_secs(2));
        assert!(matches!(await_result(&mut auth, scope(1)), AttemptStatus::Denied));
        let password = Password::from_owned(b"abc".to_vec().into_boxed_slice()).unwrap();
        auth.start(scope(1), password, fixture.0.join("nonexistent"), DEADLINE, false).unwrap();
        assert!(matches!(await_result(&mut auth, scope(1)), AttemptStatus::Denied));
    }
}
