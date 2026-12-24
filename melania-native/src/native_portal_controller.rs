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
// The preflight is a short broker read, not a service launch. GTK may
// spend longer initializing the display on a slow multi-head guest.
// Bound the complete admission by a single monotonic deadline; a new
// phase may not replenish it. Exact owner/PID/UID/seat proofs and the
// per-query two-second expiration are unchanged.
const PREFLIGHT: Duration = Duration::from_secs(8);
const OWNER_SOFT: Duration = Duration::from_secs(8);
const OWNER_HARD: Duration = Duration::from_secs(15);
const STARTUP_TOTAL: Duration = Duration::from_secs(30);
fn admission_deadline(now: Instant, overall: Instant, allowance: Duration) -> Instant {
    (now + allowance).min(overall)
}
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
    startup_limit: Instant,
    owner_soft: Option<Instant>,
    next_query: Instant,
    // If worker timeout or error is observed, do not spawn another query.
    // Cleanup may still signal/reap our exact children, but cannot certify
    // normal retirement after a lost observation.
    proof_unavailable: bool,
    shutdown_requested: bool,
    health_role: Role,
    health_quiesced: bool,
    socket_stamp: PortalSocketStamp,
}
impl PortalController {
    pub(super) fn new(now: Instant, socket_stamp:PortalSocketStamp) -> Self {
        Self {
            gtk: Slot::default(), frontend: Slot::default(),
            phase: Phase::Preflight(Role::Gtk), query: None, generation: 1,
            deadline: now + PREFLIGHT, startup_limit: now + STARTUP_TOTAL,
            owner_soft:None, next_query: now, proof_unavailable: false,
            shutdown_requested: false, health_role: Role::Gtk, health_quiesced:false, socket_stamp,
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

    // Suspend is a deliberate long interval without controller ticks. Drain the
    // single in-flight health read before releasing the sleep inhibitor; do
    // not leave an expired observation queued across protected PAM. This is
    // retention only: no new child, socket, owner or presentation authority.
    pub(super) fn quiesce_health_for_sleep(&mut self, now: Instant) -> Result<bool> {
        if self.phase != Phase::Ready || self.shutdown_requested || self.proof_unavailable {
            return Err("native portals not ready for deliberate sleep".into());
        }
        if self.health_quiesced { return Ok(true); }
        if let Some(query)=self.query.take() {
            match query {
                Query::Health(role,pid,q)=>match q.poll(self.generation,now) {
                    Ok(None)=>{self.query=Some(Query::Health(role,pid,q));return Ok(false);}
                    Ok(Some(true)) if self.slot(role).child.as_mut().and_then(|c|c.live_pid().ok().flatten())==Some(pid)=>{},
                    _=>{self.fail_at(now,"sleep_health_drain_failed");return Err("native portal health could not be drained before sleep".into());}
                },
                other=>{self.query=Some(other);return Err("unexpected native portal query before sleep".into());}
            }
        }
        self.health_quiesced=true;
        println!("MELANIA_NATIVE_PORTAL_HEALTH_QUIESCED_FOR_SLEEP=true");
        Ok(true)
    }

    pub(super) fn resume_health_after_sleep(&mut self, now:Instant) -> Result<()> {
        if self.phase!=Phase::Ready || !self.health_quiesced || self.shutdown_requested || self.query.is_some() {
            return Err("invalid native portal retained sleep transition".into());
        }
        self.health_quiesced=false;
        self.next_query=now;
        println!("MELANIA_NATIVE_PORTAL_HEALTH_RESUMED_AFTER_SLEEP=true");
        Ok(())
    }

    fn fail_at(&mut self, now:Instant, reason:&'static str)->Progress {
        println!("MELANIA_NATIVE_PORTAL_DIAGNOSTIC={reason}");
        self.fail(now)
    }

    fn begin_retirement(&mut self, role: Role, now: Instant) {
        self.phase = Phase::Retiring(role);
        self.generation = self.generation.saturating_add(1);
        self.deadline = now + STOP;
        self.owner_soft=None;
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
        println!("MELANIA_NATIVE_PORTAL_STAGE={}",if role==Role::Gtk {"gtk_spawned"} else {"frontend_spawned"});
        self.generation = self.generation.saturating_add(1);
        self.deadline = admission_deadline(now,self.startup_limit,OWNER_HARD);
        self.owner_soft=Some(admission_deadline(now,self.deadline,OWNER_SOFT));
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
            println!("MELANIA_NATIVE_PORTAL_DIAGNOSTIC=wayland_socket_changed");
            self.request_stop(now);
        }
        if let Phase::Starting(role)=self.phase {
            if !self.shutdown_requested && self.owner_soft.is_some_and(|soft|now>=soft) &&
                now<self.deadline {
                // Receipt only: never a new timeout, admission or ownership
                // witness. Continue polling the same live owned child.
                self.owner_soft=None;
                println!("MELANIA_NATIVE_PORTAL_STARTUP_WAIT={}",if role==Role::Gtk {"gtk_slow"} else {"frontend_slow"});
            }
        }
        if let Some(query) = self.query.take() {
            match query {
                Query::Absent(role, q) => match q.poll(self.generation, now) {
                    Ok(None) => { self.query = Some(Query::Absent(role,q)); return Progress::Waiting; }
                    Ok(Some(absent)) => {
                        if self.shutdown_requested || now>=self.deadline || !absent {
                            if self.shutdown_requested {println!("MELANIA_NATIVE_PORTAL_DIAGNOSTIC=absence_after_stop");}
                            else if now>=self.deadline {println!("MELANIA_NATIVE_PORTAL_DIAGNOSTIC=absence_after_deadline");}
                            if !absent {println!("MELANIA_NATIVE_PORTAL_DIAGNOSTIC={}",if role==Role::Gtk {"gtk_preflight_occupied"} else {"frontend_preflight_occupied"});}
                            self.request_stop(now);
                            return Progress::Waiting;
                        }
                        if self.spawn(shell,seat,socket,role,now).is_err() {
                            return self.fail_at(now,if role==Role::Gtk {"gtk_spawn_failed"} else {"frontend_spawn_failed"});
                        }
                    }
                    Err(_) => return self.fail_at(now,if role==Role::Gtk {"gtk_absence_query_failed"} else {"frontend_absence_query_failed"}),
                },
                Query::Owner(role, pid, q) => match q.poll(self.generation,now) {
                    Ok(None) => { self.query=Some(Query::Owner(role,pid,q)); return Progress::Waiting; }
                    Ok(Some(result)) => {
                        if self.phase!=Phase::Starting(role) || now>=self.deadline {
                            println!("MELANIA_NATIVE_PORTAL_DIAGNOSTIC={}",if self.phase!=Phase::Starting(role) {"owner_wrong_phase"} else {"owner_after_deadline"});
                            self.request_stop(now);
                            return Progress::Waiting;
                        }
                        // Check exact direct child a second time after the
                        // asynchronous D-Bus response; reject PID reuse.
                        if self.slot(role).child.as_mut().and_then(|c|c.live_pid().ok().flatten()) != Some(pid) {
                            return self.fail_at(now,if role==Role::Gtk {"gtk_child_not_live_after_owner"} else {"frontend_child_not_live_after_owner"});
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
                                    return self.fail_at(now,"startup_witness_changed");
                                }
                                println!("MELANIA_NATIVE_PORTAL_STAGE={}",if role==Role::Gtk {"gtk_owner_verified"} else {"frontend_owner_verified"});
                                if self.shutdown_requested { self.request_stop(now); }
                                else if self.phase == Phase::Starting(Role::Gtk) {
                                    self.phase=Phase::Preflight(Role::Frontend);
                                    self.deadline=admission_deadline(now,self.startup_limit,PREFLIGHT);
                                    self.owner_soft=None;
                                    self.next_query=now;
                                } else if self.phase == Phase::Starting(Role::Frontend) {
                                    self.phase=Phase::Ready;
                                    self.owner_soft=None;
                                    self.next_query=now+Duration::from_secs(1);
                                    return Progress::ShellMayStart;
                                } else {return self.fail_at(now,"unexpected_owner_phase");}
                            }
                            _ => { println!("MELANIA_NATIVE_PORTAL_DIAGNOSTIC={}",if role==Role::Gtk {"gtk_owner_not_exact"} else {"frontend_owner_not_exact"}); self.request_stop(now); return Progress::Waiting; }
                        }
                    }
                    Err(_) => return self.fail_at(now,if role==Role::Gtk {"gtk_owner_query_failed"} else {"frontend_owner_query_failed"}),
                },
                Query::Health(role,pid,q)=>match q.poll(self.generation,now) {
                    Ok(None)=>{self.query=Some(Query::Health(role,pid,q));return Progress::Waiting;}
                    Ok(Some(true))=>{
                        // Read-only retained scope: no spawn, no new witness,
                        // no authorization to re-enable input or rendering.
                        if self.phase!=Phase::Ready ||
                            self.slot(role).child.as_mut().and_then(|c|c.live_pid().ok().flatten())!=Some(pid) {
                            return self.fail_at(now,"retained_child_not_live");
                        }
                        if self.shutdown_requested {self.request_stop(now);}
                        else {
                            self.health_role=if role==Role::Gtk {Role::Frontend} else {Role::Gtk};
                            self.next_query=now+Duration::from_secs(1);
                        }
                    }
                    Ok(Some(false))=>{println!("MELANIA_NATIVE_PORTAL_DIAGNOSTIC=retained_owner_changed");self.request_stop(now);return Progress::Waiting;}
                    Err(error)=>{
                        // Fixed categories only; no broker address, raw
                        // connection details, or private login metadata.
                        let detail=match error.to_string().as_str() {
                            "expired native portal observation"=>"deadline",
                            "native portal ownership could not be verified"=>"unverified",
                            "native portal observation worker disconnected"=>"disconnected",
                            _=>"other",
                        };
                        println!("MELANIA_NATIVE_PORTAL_HEALTH_FAILURE_DETAIL={detail}");
                        return self.fail_at(now,"retained_health_query_failed");
                    },
                },
                Query::Release(role,q) => match q.poll(self.generation,now) {
                    Ok(None) => { self.query=Some(Query::Release(role,q));return Progress::Waiting; }
                    Ok(Some(true)) => return self.advance_retirement(role,now),
                    Ok(Some(false)) => self.next_query=now+BACKOFF,
                    Err(_) => {
                        println!("MELANIA_NATIVE_PORTAL_DIAGNOSTIC=release_query_failed");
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
            println!("MELANIA_NATIVE_PORTAL_DIAGNOSTIC=startup_deadline");
            self.request_stop(now);
        }
        match self.phase {
            Phase::Preflight(role) if now>=self.next_query => match shell.query_portal_absent(role,self.generation) {
                Ok(q)=>self.query=Some(Query::Absent(role,q)), Err(_)=>return self.fail_at(now,"absence_worker_start_failed"),
            },
            Phase::Starting(role) if now>=self.next_query => {
                let Some(pid)=self.slot(role).child.as_mut().and_then(|c|c.live_pid().ok().flatten()) else {
                    return self.fail_at(now,if role==Role::Gtk {"gtk_child_not_live_before_owner"} else {"frontend_child_not_live_before_owner"});
                };
                match shell.query_portal_owner(role,pid,self.generation) {
                    Ok(q)=>self.query=Some(Query::Owner(role,pid,q)),Err(_)=>return self.fail_at(now,"owner_worker_start_failed"),
                }
            }
            Phase::Ready if !self.health_quiesced && now>=self.next_query => {
                let role=self.health_role;
                let Some(pid)=self.slot(role).child.as_mut().and_then(|c|c.live_pid().ok().flatten()) else {
                    return self.fail_at(now,"ready_child_not_live");
                };
                let Some(witness)=self.slot(role).witness.clone() else {return self.fail_at(now,"ready_witness_missing");};
                match shell.query_retained_portal_health(witness,pid,self.generation) {
                    Ok(q)=>self.query=Some(Query::Health(role,pid,q)),Err(_)=>return self.fail_at(now,"health_worker_start_failed"),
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
                        _=>return self.fail_at(now,"release_child_unrecorded"),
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portal_startup_budget_allows_slow_owner_but_never_replenishes_total() {
        let start=Instant::now();
        let limit=start+STARTUP_TOTAL;
        assert_eq!(admission_deadline(start,limit,PREFLIGHT),start+PREFLIGHT);
        let spawn=start+Duration::from_secs(4);
        let hard=admission_deadline(spawn,limit,OWNER_HARD);
        let soft=admission_deadline(spawn,hard,OWNER_SOFT);
        assert!(soft<hard);
        assert!(spawn+Duration::from_secs(9)<hard);
        let late=start+Duration::from_secs(26);
        assert_eq!(admission_deadline(late,limit,OWNER_HARD),limit);
        assert_eq!(admission_deadline(late,limit,PREFLIGHT),limit);
        assert!(admission_deadline(limit,limit,OWNER_HARD)<=limit);
    }
}
