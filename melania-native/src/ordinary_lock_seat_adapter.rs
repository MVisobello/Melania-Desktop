//! Unwired present-only adapter. Built by the dedicated integration-test target.
//! Never authenticates, admits a locker, updates the lock policy or reopens input.
//! This is one borrowed GPU, with non-atomic (per-CRTC) page flips. No protected
//! visibility or rollback semantics follow from such a cohort. Logind polling
//! does not fence an unseen change out and back; real integration needs serialized
//! seat/udev/logind invalidation and signed-off lock UI and rendering ownership.
#[path = "ordinary_lock_launch_snapshot.rs"]
mod launch_snapshot;
#[path = "ordinary_lock_verifier_binding.rs"]
mod verifier_binding;

use crate::seat_drm_lease::OwnedSeatCard;
use drm::control::{connector, framebuffer, Device as ControlDevice};
use futures_lite::future;
use melania_native::{
    native_output_dispatch::{
        MultiOutputFlipReceipt, MultiOutputScanoutEpoch, NativeMultiOutputFlips,
    },
    native_output_topology::{inspect_stable_active_outputs_with_timings, ActiveOutputRoute},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    num::{NonZeroU32, NonZeroU64},
    os::fd::{AsFd, BorrowedFd},
    time::{Duration, Instant},
};
use zbus::{
    fdo::DBusProxy,
    names::{BusName, OwnedUniqueName},
    proxy::CacheProperties,
    zvariant::OwnedObjectPath,
    Connection, Proxy,
};

const SYSTEM_BUS: &str = "unix:path=/run/dbus/system_bus_socket";
const LOGIN: &str = "org.freedesktop.login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const SEAT: &str = "org.freedesktop.login1.Seat";
const PATH: &str = "/org/freedesktop/login1";
const LIMIT: Duration = Duration::from_millis(500);
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

// No serialized/exported credential or numerical stand-in for a trusted locker.
#[derive(Clone, Debug, Eq, PartialEq)]
struct SessionPin {
    service: OwnedUniqueName,
    path: OwnedObjectPath,
    id: String,
    pid: u32,
    uid: NonZeroU32,
    seat: String,
    seat_path: OwnedObjectPath,
    kind: String,
    vt: u32,
}

async fn proxy<'c>(
    bus: &'c Connection,
    destination: &'c str,
    path: &'c str,
    interface: &'static str,
) -> Result<Proxy<'c>> {
    Ok(zbus::proxy::Builder::new(bus)
        .destination(destination)?
        .path(path)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?)
}

async fn system_connection() -> Result<Connection> {
    Ok(zbus::connection::Builder::address(SYSTEM_BUS)?
        .method_timeout(LIMIT)
        .build()
        .await?)
}

async fn snapshot(
    bus: &Connection,
    pid: u32,
    uid: NonZeroU32,
    seat_name: &str,
) -> Result<SessionPin> {
    let names = DBusProxy::new(bus).await?;
    let owner = names.get_name_owner(BusName::try_from(LOGIN)?).await?;
    if names
        .get_connection_unix_user(BusName::try_from(owner.as_str())?)
        .await?
        != 0
    {
        return Err("logind owner is not a privileged system-bus peer".into());
    }
    let mgr = proxy(bus, owner.as_str(), PATH, MANAGER).await?;
    let path: OwnedObjectPath = mgr.call("GetSessionByPID", &(pid,)).await?;
    let session = proxy(bus, owner.as_str(), path.as_str(), SESSION).await?;
    let id: String = session.get_property("Id").await?;
    let user: (u32, OwnedObjectPath) = session.get_property("User").await?;
    let seat: (String, OwnedObjectPath) = session.get_property("Seat").await?;
    let class: String = session.get_property("Class").await?;
    let kind: String = session.get_property("Type").await?;
    let vt: u32 = session.get_property("VTNr").await?;
    let active: bool = session.get_property("Active").await?;
    let remote: bool = session.get_property("Remote").await?;
    if id.is_empty()
        || user.0 != uid.get()
        || seat.0 != seat_name
        || !active
        || remote
        || class != "user"
    {
        return Err("PID does not belong to the active local nonroot user on this libseat".into());
    }
    let seat_proxy = proxy(bus, owner.as_str(), seat.1.as_str(), SEAT).await?;
    let session_ref: (String, OwnedObjectPath) = seat_proxy.get_property("ActiveSession").await?;
    let again: OwnedObjectPath = mgr.call("GetSessionByPID", &(pid,)).await?;
    if session_ref != (id.clone(), path.clone())
        || again != path
        || names.get_name_owner(BusName::try_from(LOGIN)?).await? != owner
    {
        return Err("session ownership changed during the local seat snapshot".into());
    }
    Ok(SessionPin {
        service: owner,
        path,
        id,
        pid,
        uid,
        seat: seat.0,
        seat_path: seat.1,
        kind,
        vt,
    })
}

struct SeatDrm<'a> {
    owner: &'a OwnedSeatCard,
    raw: BorrowedFd<'a>,
    name: String,
    pin: SessionPin,
    bus: Connection,
}
impl AsFd for SeatDrm<'_> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.raw
    }
}
impl drm::Device for SeatDrm<'_> {}
impl ControlDevice for SeatDrm<'_> {}

impl<'a> SeatDrm<'a> {
    async fn bind(owner: &'a OwnedSeatCard) -> Result<Self> {
        let raw = owner.live_fd()?.as_fd();
        let name = owner.live_seat_name()?;
        let (pid, uid) = credentials()?;
        let lookup = async {
            let bus = system_connection().await?;
            let pin = snapshot(&bus, pid, uid, &name).await?;
            Ok((bus, pin))
        };
        let (bus, pin) = bounded(lookup, LIMIT).await?;
        owner.live_fd()?;
        if owner.live_seat_name()? != name {
            return Err("libseat changed during logind bind".into());
        }
        Ok(Self {
            owner,
            raw,
            name,
            pin,
            bus,
        })
    }

    fn verify_card(&self) -> Result<()> {
        use std::os::fd::AsRawFd;
        if self.owner.live_fd()?.as_raw_fd() != self.raw.as_raw_fd()
            || self.owner.live_seat_name()? != self.name
        {
            return Err("pinned libseat descriptor/seat changed".into());
        }
        Ok(())
    }

    async fn verify_session(&self, remaining: Duration) -> Result<()> {
        self.verify_card()?;
        let (pid, uid) = credentials()?;
        let pin = bounded(
            snapshot(&self.bus, pid, uid, &self.name),
            remaining.min(LIMIT),
        )
        .await?;
        self.verify_card()?;
        if pin != self.pin {
            return Err("pinned system session changed".into());
        }
        Ok(())
    }
}

fn ordinary_uid(real: u32, effective: u32, saved: u32) -> Result<NonZeroU32> {
    if real != effective || real != saved {
        return Err("refusing changed process UID credentials".into());
    }
    NonZeroU32::new(real).ok_or_else(|| "refusing a root session owner".into())
}

fn credentials() -> Result<(u32, NonZeroU32)> {
    let (mut real, mut effective, mut saved) = (0, 0, 0);
    // SAFETY: all three output pointers have the correct uid_t type, lifetime,
    // and distinct writable storage; zeroed values are not used on error.
    if unsafe { libc::getresuid(&mut real, &mut effective, &mut saved) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok((std::process::id(), ordinary_uid(real, effective, saved)?))
}

async fn bounded<T>(work: impl Future<Output = Result<T>>, limit: Duration) -> Result<T> {
    if limit.is_zero() {
        return Err("seat observation deadline elapsed".into());
    }
    let end = Instant::now()
        .checked_add(limit)
        .ok_or("seat deadline overflow")?;
    let out = future::race(work, async {
        async_io::Timer::at(end).await;
        Err("seat observation timed out".into())
    })
    .await?;
    if Instant::now() >= end {
        return Err("seat observation timed out".into());
    }
    Ok(out)
}

type Targets = BTreeMap<u32, framebuffer::Handle>;
struct ReceiptSet {
    expected: BTreeMap<u32, ActiveOutputRoute>,
    targets: Targets,
    seen: BTreeMap<u32, MultiOutputFlipReceipt>,
    generation: u64,
}
impl ReceiptSet {
    fn observe(&mut self, r: MultiOutputFlipReceipt) -> Result<()> {
        if r.generation != self.generation
            || self.targets.get(&u32::from(r.connector)) != Some(&r.framebuffer)
            || self.expected.get(&u32::from(r.connector)).map(|r| r.crtc) != Some(r.crtc)
            || self.seen.contains_key(&u32::from(r.connector))
        {
            return Err("missing, stale, foreign or duplicate KMS route receipt".into());
        }
        self.seen.insert(r.connector.into(), r);
        Ok(())
    }

    fn complete(&self) -> bool {
        !self.expected.is_empty() && self.seen.len() == self.expected.len()
    }
}

// Keep this borrowed and unconstructible outside the adapter. This intentionally
// does not expose a lock-policy Front: readback alone cannot prove FrameUse.
struct KernelCohort<'a> {
    seat: &'a SessionPin,
    epoch: MultiOutputScanoutEpoch,
    covered: BTreeSet<crate::ordinary_lock_lifecycle::Route>,
    routes: BTreeMap<u32, MultiOutputFlipReceipt>,
}

struct PresentOnly<'a, 'session> {
    view: &'a SeatDrm<'session>,
    flips: NativeMultiOutputFlips<'a, SeatDrm<'session>>,
    epoch: MultiOutputScanoutEpoch,
    counter: u64,
}

impl<'a, 'session> PresentOnly<'a, 'session> {
    fn adopt(
        view: &'a SeatDrm<'session>,
        swapchains: &[(connector::Handle, [framebuffer::Handle; 2])],
    ) -> Result<Self> {
        view.verify_card()?;
        // Normal native constructor, not a QEMU counter policy or synthetic page-flip helper.
        let flips = NativeMultiOutputFlips::capture(view, swapchains)?;
        let epoch = flips
            .presentation_epoch()
            .ok_or("missing native presentation epoch")?;
        Ok(Self {
            view,
            flips,
            epoch,
            counter: 0,
        })
    }

    // Current only at return; caller must process VT/udev on the same loop,
    // call again after invalidation, and never create/trust a new input permit.
    async fn present(&mut self, targets: Targets, budget: Duration) -> Result<KernelCohort<'_>> {
        let result = self.present_inner(targets, budget).await;
        let routes = match result {
            Ok(routes) => routes,
            Err(error) => {
                self.flips.revoke();
                return Err(error);
            }
        };
        let covered = match policy_routes(self.view.owner.identity().rdev(), &routes) {
            Ok(covered) => covered,
            Err(e) => {
                self.flips.revoke();
                return Err(e);
            }
        };
        Ok(KernelCohort {
            seat: &self.view.pin,
            epoch: self.epoch,
            covered,
            routes,
        })
    }

    async fn present_inner(
        &mut self,
        targets: Targets,
        budget: Duration,
    ) -> Result<BTreeMap<u32, MultiOutputFlipReceipt>> {
        let until = Instant::now()
            .checked_add(budget.min(LIMIT))
            .ok_or("present deadline overflow")?;
        self.view.verify_session(remaining(until)?).await?;
        if self.flips.presentation_epoch() != Some(self.epoch)
            || !self.flips.verify_quiescent_topology()?
        {
            return Err("DRM epoch revoked or busy before submission".into());
        }
        let (topology, _) = inspect_stable_active_outputs_with_timings(self.view)?;
        let expected: BTreeMap<_, _> = topology
            .active
            .into_iter()
            .map(|r| (u32::from(r.connector), r))
            .collect();
        if expected.is_empty() || !expected.keys().eq(targets.keys()) {
            return Err("no complete active target cohort".into());
        }
        let generation = self
            .counter
            .checked_add(1)
            .ok_or("receipt sequence exhausted")?;
        let mut batch = ReceiptSet {
            expected,
            targets,
            seen: BTreeMap::new(),
            generation,
        };
        self.counter = generation;
        for (&conn, &fb) in &batch.targets {
            self.view.verify_card()?;
            self.flips.queue(
                batch.expected[&conn].connector,
                fb,
                generation,
                remaining(until)?,
            )?;
        }
        while !batch.complete() {
            let time = remaining(until)?;
            // Only dispatch on actual readiness of the exact acquired fd. Runtime
            // must instead register the descriptor in its serialized event loop.
            let async_fd = async_io::Async::new_nonblocking(self.view.raw)?;
            bounded(
                async {
                    async_fd.readable().await?;
                    Ok(())
                },
                time,
            )
            .await?;
            self.view.verify_card()?;
            for r in self.flips.receive_ready()? {
                batch.observe(r)?;
            }
        }
        self.view.verify_session(remaining(until)?).await?;
        if self.flips.presentation_epoch() != Some(self.epoch)
            || !self.flips.verify_quiescent_topology()?
        {
            return Err("DRM epoch revoked or still busy after all receipts".into());
        }
        self.view.verify_card()?;
        remaining(until)?;
        Ok(batch.seen)
    }
}

fn remaining(until: Instant) -> Result<Duration> {
    until
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| "expired native KMS cohort".into())
}

fn policy_routes(
    device: u64,
    input: &BTreeMap<u32, MultiOutputFlipReceipt>,
) -> Result<BTreeSet<crate::ordinary_lock_lifecycle::Route>> {
    use crate::ordinary_lock_lifecycle::Route;
    let device = NonZeroU64::new(device).ok_or("unbound DRM identity")?;
    let mut live = BTreeSet::new();
    let mut crtcs = BTreeSet::new();
    for (connector, r) in input {
        if *connector != u32::from(r.connector) || !crtcs.insert(u32::from(r.crtc)) {
            return Err("receipt route aliases an active connector/CRTC".into());
        }
        live.insert(Route {
            device,
            connector: NonZeroU32::new(r.connector.into()).ok_or("invalid connector")?,
            crtc: NonZeroU32::new(r.crtc.into()).ok_or("invalid CRTC")?,
        });
    }
    if live.is_empty() {
        return Err("no verified live KMS routes".into());
    }
    Ok(live)
}

#[cfg(test)]
mod tests {
    use super::*;
    use drm::control::from_u32;
    fn conn(id: u32) -> connector::Handle {
        from_u32(id).unwrap()
    }
    fn route(i: u32) -> ActiveOutputRoute {
        ActiveOutputRoute {
            connector: conn(i),
            crtc: from_u32(10 + i).unwrap(),
            original_encoder: from_u32(20 + i).unwrap(),
            original_fb: from_u32(50 + i).unwrap(),
            width: 1024,
            height: 768,
        }
    }
    fn receipt(i: u32) -> MultiOutputFlipReceipt {
        MultiOutputFlipReceipt {
            connector: conn(i),
            crtc: route(i).crtc,
            framebuffer: from_u32(60 + i).unwrap(),
            generation: 42,
            vblank: 200 + i,
        }
    }
    fn set() -> ReceiptSet {
        let expected = [(1, route(1)), (2, route(2))].into_iter().collect();
        let targets = [(1, receipt(1).framebuffer), (2, receipt(2).framebuffer)]
            .into_iter()
            .collect();
        ReceiptSet {
            expected,
            targets,
            generation: 42,
            seen: BTreeMap::new(),
        }
    }

    #[test]
    fn both_exact_receipts_required_and_driver_event_order_may_vary() {
        let mut set = set();
        set.observe(receipt(2)).unwrap();
        assert!(!set.complete());
        set.observe(receipt(1)).unwrap();
        assert!(set.complete());
        assert_eq!(policy_routes(226 * 256, &set.seen).unwrap().len(), 2);
    }

    #[test]
    fn stale_foreign_duplicated_wrong_head_and_old_fb_never_count() {
        let mut set = set();
        set.observe(receipt(1)).unwrap();
        let r = receipt(2);
        for wrong in [
            receipt(1),
            receipt(3),
            MultiOutputFlipReceipt {
                generation: 41,
                ..r
            },
            MultiOutputFlipReceipt {
                crtc: receipt(1).crtc,
                ..r
            },
            MultiOutputFlipReceipt {
                framebuffer: route(2).original_fb,
                ..r
            },
        ] {
            assert!(set.observe(wrong).is_err());
            assert!(!set.complete());
        }
        set.observe(r).unwrap();
        assert!(set.complete());
    }

    #[test]
    fn work_stops_at_deadline_and_drained_socket_never_implies_a_receipt() {
        async_io::block_on(async {
            let expired = bounded(future::pending::<Result<()>>(), Duration::from_millis(1)).await;
            assert!(expired.unwrap_err().to_string().contains("timed out"));
            assert!(remaining(Instant::now()).is_err());
            assert!(!set().complete());
        });
    }

    #[test]
    fn policy_route_rejects_unbound_device_and_aliases_even_same_numeric_handle() {
        let mut set = set();
        set.observe(receipt(1)).unwrap();
        set.observe(receipt(2)).unwrap();
        assert!(policy_routes(0, &set.seen).is_err());
        set.seen.get_mut(&2).unwrap().crtc = receipt(1).crtc;
        assert!(policy_routes(226 * 256, &set.seen).is_err());
    }
}
