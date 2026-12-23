//! Candidate runtime controller; called by the native compositor timer.
//! It owns only the two exact direct children. No activation environment
//! import, service restart, or forceful replacement of a foreign name owner.
use super::native_shell_child::{
    NativePortalRole as Role, PackagedShell, PortalBusQuery, PortalSocketStamp,
    PortalObservation, PortalOwner,
};
use super::native_portal_child::{OwnedNativePortal, Retirement};
use std::{error::Error, ffi::OsStr, sync::Arc, time::{Duration, Instant}};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const START: Duration = Duration::from_secs(8);
const STOP: Duration = Duration::from_secs(7);
const BACKOFF: Duration = Duration::from_millis(100);
enum Query {
    Absent(Role, PortalBusQuery<bool>),
    Owner(Role, u32, PortalBusQuery<PortalObservation>),
    Health(Role,u32,PortalBusQuery<bool>),
    Release(Role, PortalBusQuery<bool>),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Preflight(Role), Starting(Role), Ready,
    Retiring(Role), Retired, Failed }
pub(super) enum Progress { Waiting, ShellMayStart, Retired, Failed }

#[derive(Default)]
struct Slot {
    child: Option<OwnedNativePortal>,
    pid: Option<u32>,
    // Once set, do not overwrite with another unique-connection witness.
    witness: Option<Arc<PortalOwner>>,
    reaped: bool,
}
pub(super) struct PortalController {
    gtk: Slot,
    frontend: Slot,
    phase: Phase,
    query: Option<Query>,
    generation: u64,
    deadline: Instant,
    next_query: Instant,
    // If worker timeout or error is observed, do not spawn another query.
    // Cleanup may still signal/reap our exact children, but cannot certify
    // normal retirement after a lost observation.
    proof_unavailable: bool,
    shutdown_requested: bool,
    health_role: Role,
    socket_stamp: PortalSocketStamp,
}
impl PortalController {
    pub(super) fn new(now: Instant, socket_stamp:PortalSocketStamp) -> Self {
        Self {
            gtk: Slot::default(), frontend: Slot::default(),
            phase: Phase::Preflight(Role::Gtk), query: None, generation: 1,
            deadline: now + START, next_query: now, proof_unavailable: false,
            shutdown_requested: false, health_role: Role::Gtk, socket_stamp,
        }
    }

    fn slot(&mut self, role: Role) -> &mut Slot {
        match role { Role::Gtk => &mut self.gtk, Role::Frontend => &mut self.frontend }
    }

    // Before the shell registers, permit only ordinary clients from the
    // exact current GTK pidfd-backed child. Caller also checks kernel UID
    // and current session/seat; no privileged protocol role is granted.
    pub(super) fn gtk_peer_pid(&mut self) -> Option<u32> {
        if self.shutdown_requested || matches!(self.phase, Phase::Retiring(_) | Phase::Retired | Phase::Failed) {
            return None;
        }
        self.gtk.child.as_mut()?.live_pid().ok().flatten()
    }

    // Do not discard an active worker on ordinary shutdown: wait within its
    // existing 2s bound; discard its observation and start retirement after
    // it completes. On timeout, mark proof unavailable and never enqueue
    // another query. This avoids an unbounded worker queue.
    pub(super) fn request_stop(&mut self, now: Instant) {
        self.shutdown_requested = true;
        if self.query.is_none() && !matches!(self.phase, Phase::Retiring(_) | Phase::Retired | Phase::Failed) {
            self.begin_retirement(Role::Frontend, now);
        }
    }

    fn begin_retirement(&mut self, role: Role, now: Instant) {
        self.phase = Phase::Retiring(role);
        self.generation = self.generation.saturating_add(1);
        self.deadline = now + STOP;
        self.next_query = now;
        if let Some(child) = self.slot(role).child.as_mut() {
            if child.begin_retirement(now).is_err() { self.proof_unavailable = true; }
        }
    }

    fn advance_retirement(&mut self, role: Role, now: Instant) -> Progress {
        if role == Role::Frontend {
            self.begin_retirement(Role::Gtk, now);
            Progress::Waiting
        } else if self.proof_unavailable {
            self.phase = Phase::Failed;
            Progress::Failed
        } else {
            self.phase = Phase::Retired;
            Progress::Retired
        }
    }

    fn fail(&mut self, now: Instant) -> Progress {
        self.proof_unavailable = true;
        self.query = None;
        self.shutdown_requested = true;
        if !matches!(self.phase, Phase::Retiring(_)) {
            self.begin_retirement(Role::Frontend, now);
        }
        Progress::Waiting
    }

    fn spawn(&mut self, shell: &PackagedShell, seat: &str, socket: &OsStr,
             role: Role, now: Instant) -> Result<()> {
        // Query::Absent was freshly authenticated on the worker. Recheck
        // the pinned runtime and exact installed executable locally at the
        // spawn boundary; avoid another synchronous D-Bus roundtrip here.
        let mut command = shell.prepare_portal_after_absence(seat, socket, role, self.socket_stamp)?;
        let mut child = OwnedNativePortal::spawn(&mut command)?;
        let pid = child.live_pid()?.ok_or("portal child exited at startup")?;
        let slot = self.slot(role);
        slot.pid = Some(pid);
        slot.child = Some(child);
        self.phase = Phase::Starting(role);
        self.generation = self.generation.saturating_add(1);
        self.deadline = now + START;
        self.next_query = now;
        Ok(())
    }

    // Call at each timer tick; no D-Bus wait on the rendering thread.
    // Result is never a substitute for native frame/KMS/input proof.
    pub(super) fn tick(&mut self, shell: &PackagedShell, seat: &str,
                       socket: &OsStr, now: Instant) -> Progress {
        if !self.shutdown_requested && !matches!(self.phase, Phase::Retiring(_) | Phase::Retired | Phase::Failed) &&
            shell.capture_portal_socket(socket).ok()!=Some(self.socket_stamp) {
            // Invalidate launch permission, but retain an in-flight worker
            // until its normal bounded completion via request_stop.
            self.request_stop(now);
        }
        if let Some(query) = self.query.take() {
            match query {
                Query::Absent(role, q) => match q.poll(self.generation, now) {
                    Ok(None) => { self.query = Some(Query::Absent(role,q)); return Progress::Waiting; }
                    Ok(Some(absent)) => {
                        if self.shutdown_requested || now>=self.deadline || !absent {
                            self.request_stop(now);
                            return Progress::Waiting;
                        }
                        if self.spawn(shell,seat,socket,role,now).is_err() { return self.fail(now); }
                    }
                    Err(_) => return self.fail(now),
                },
                Query::Owner(role, pid, q) => match q.poll(self.generation,now) {
                    Ok(None) => { self.query=Some(Query::Owner(role,pid,q)); return Progress::Waiting; }
                    Ok(Some(result)) => {
                        if self.phase!=Phase::Starting(role) || now>=self.deadline {
                            self.request_stop(now);
                            return Progress::Waiting;
                        }
                        // Check exact direct child a second time after the
                        // asynchronous D-Bus response; reject PID reuse.
                        if self.slot(role).child.as_mut().and_then(|c|c.live_pid().ok().flatten()) != Some(pid) {
                            return self.fail(now);
                        }
                        match result {
                            PortalObservation::Pending if !self.shutdown_requested => {
                                self.next_query=now+BACKOFF;
                            }
                            PortalObservation::Owned(w) => {
                                let slot=self.slot(role);
                                // Retain original witness. A future health
                                // query must compare exact old unique owner;
                                // cannot silently accept a replacement.
                                if slot.witness.is_none() { slot.witness=Some(Arc::new(w)); }
                                else if !slot.witness.as_ref().unwrap().same_connection(&w) {
                                    return self.fail(now);
                                }
                                if self.shutdown_requested { self.request_stop(now); }
                                else if self.phase == Phase::Starting(Role::Gtk) {
                                    self.phase=Phase::Preflight(Role::Frontend);
                                    self.deadline=now+START;
                                    self.next_query=now;
                                } else if self.phase == Phase::Starting(Role::Frontend) {
                                    self.phase=Phase::Ready;
                                    self.next_query=now+Duration::from_secs(1);
                                    return Progress::ShellMayStart;
                                } else {return self.fail(now);}
                            }
                            _ => { self.request_stop(now); return Progress::Waiting; }
                        }
                    }
                    Err(_) => return self.fail(now),
                },
                Query::Health(role,pid,q)=>match q.poll(self.generation,now) {
                    Ok(None)=>{self.query=Some(Query::Health(role,pid,q));return Progress::Waiting;}
                    Ok(Some(true))=>{
                        // Read-only retained scope: no spawn, no new witness,
                        // no authorization to re-enable input or rendering.
                        if self.phase!=Phase::Ready ||
                            self.slot(role).child.as_mut().and_then(|c|c.live_pid().ok().flatten())!=Some(pid) {
                            return self.fail(now);
                        }
                        if self.shutdown_requested {self.request_stop(now);}
                        else {
                            self.health_role=if role==Role::Gtk {Role::Frontend} else {Role::Gtk};
                            self.next_query=now+Duration::from_secs(1);
                        }
                    }
                    Ok(Some(false))=>{self.request_stop(now);return Progress::Waiting;}
                    Err(_)=>return self.fail(now),
                },
                Query::Release(role,q) => match q.poll(self.generation,now) {
                    Ok(None) => { self.query=Some(Query::Release(role,q));return Progress::Waiting; }
                    Ok(Some(true)) => return self.advance_retirement(role,now),
                    Ok(Some(false)) => self.next_query=now+BACKOFF,
                    Err(_) => {
                        self.proof_unavailable=true;
                        return self.advance_retirement(role,now);
                    }
                },
            }
        }
        if self.shutdown_requested && !matches!(self.phase,Phase::Retiring(_) | Phase::Retired | Phase::Failed) {
            self.begin_retirement(Role::Frontend,now);
        }
        if matches!(self.phase,Phase::Preflight(_) | Phase::Starting(_)) && now>=self.deadline {
            self.request_stop(now);
        }
        match self.phase {
            Phase::Preflight(role) if now>=self.next_query => match shell.query_portal_absent(role,self.generation) {
                Ok(q)=>self.query=Some(Query::Absent(role,q)), Err(_)=>return self.fail(now),
            },
            Phase::Starting(role) if now>=self.next_query => {
                let Some(pid)=self.slot(role).child.as_mut().and_then(|c|c.live_pid().ok().flatten()) else {
                    return self.fail(now);
                };
                match shell.query_portal_owner(role,pid,self.generation) {
                    Ok(q)=>self.query=Some(Query::Owner(role,pid,q)),Err(_)=>return self.fail(now),
                }
            }
            Phase::Ready if now>=self.next_query => {
                let role=self.health_role;
                let Some(pid)=self.slot(role).child.as_mut().and_then(|c|c.live_pid().ok().flatten()) else {
                    return self.fail(now);
                };
                let Some(witness)=self.slot(role).witness.clone() else {return self.fail(now);};
                match shell.query_retained_portal_health(witness,pid,self.generation) {
                    Ok(q)=>self.query=Some(Query::Health(role,pid,q)),Err(_)=>return self.fail(now),
                }
            }
            Phase::Retiring(role) => {
                let deadline=self.deadline;
                let slot=self.slot(role);
                if let Some(child)=slot.child.as_mut() {
                    if !slot.reaped {
                        match child.poll_retirement(now) {
                            Ok(Retirement::Reaped(_))=>slot.reaped=true,
                            Ok(Retirement::Waiting) if now<deadline=>return Progress::Waiting,
                            _=>{
                                // Drop sends SIGKILL only via the owned pidfd
                                // and arranges an asynchronous reaper. Never
                                // treat this exceptional path as a clean reap.
                                slot.child.take();
                                self.proof_unavailable=true;
                                return self.advance_retirement(role,now);
                            }
                        }
                    }
                } else {
                    return self.advance_retirement(role,now);
                }
                if self.proof_unavailable || now>=self.deadline {
                    self.proof_unavailable=true;
                    return self.advance_retirement(role,now);
                }
                if now>=self.next_query {
                    let slot=self.slot(role);
                    let witness=slot.witness.clone();
                    let pid=slot.pid;
                    let result=match (witness,pid) {
                        (Some(w),Some(p))=>shell.query_portal_release(w,p,self.generation),
                        (None,Some(_))=>shell.query_unwitnessed_release(role,self.generation),
                        _=>return self.fail(now),
                    };
                    match result {
                        Ok(q)=>self.query=Some(Query::Release(role,q)),
                        Err(_)=>{self.proof_unavailable=true;return self.advance_retirement(role,now);}
                    }
                }
            }
            Phase::Retired=>return Progress::Retired,
            Phase::Failed=>return Progress::Failed,
            _=>{}
        }
        Progress::Waiting
    }
}
