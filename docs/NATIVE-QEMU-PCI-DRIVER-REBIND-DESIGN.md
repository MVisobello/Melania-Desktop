# Disposable positive driver-rebind design (not run)

This elaborates the c7c54c7 fresh-device policy. The earlier successful
2b0862d5 control removed the entire PCI function and proved safe termination,
not reacquisition. That removal destroys the parent custody witness and must
continue to reject recovery, even when the same visible address is reused.

Linux's [driver bind/unbind implementation](https://github.com/torvalds/linux/blob/v6.8/drivers/base/bus.c)
detaches or attaches a driver to an already registered device, unlike
[removing the PCI function](https://docs.kernel.org/PCI/sysfs-pci.html).
The upstream Linux 6.8 [virtio PCI remove/probe path](https://github.com/torvalds/linux/blob/v6.8/drivers/virtio/virtio_pci_common.c)
unregisters and registers its virtio child respectively. The
[virtio GPU remove/probe path](https://github.com/torvalds/linux/blob/v6.8/drivers/gpu/drm/virtio/virtgpu_drv.c)
unplugs or allocates/registers its DRM device. Thus PCI transport driver
unbind/rebind is a plausible way for the PCI kobject to survive while the
DRM generation is retired. This is a source-based inference, not a result
on the chosen guest kernel/image: record the actual pinned image/kernel and
require every observation below. Do not retry if the parent is deleted.

1. In a separate disposable VM with one named virtio GPU, independent serial
   and QMP, verify before acting: dedicated VT, DMI, root-only guest
   orchestration, guest-only private proof channel, exact single primary
   descended from the expected PCI parent, its QMP device, actual original
   client scanout, and seat/video ownership. Hold a nofollow directory FD to
   the canonical kernel PCI path, verify the live udev alias and read vendor
   and device via relative openat. Retain the same parent FD, guest boot/
   mount namespace and independent kernel-event monitor for the whole run.
   Capture fresh kernel unbind/bind and DRM remove/add, ordered and scoped to
   this lineage; PCI parent remove/add, monitor errors/loss or ambiguous
   inventory means terminal failure. A pathname, BDF, dev_t, driver/model
   or later-reopened directory alone never identifies the returning GPU.
2. While the client receipt is held, detach only the transport in the guest
   without removing its PCI function. Verify driver absent, old DRM
   character node and sysfs primary absent, old pinned DRM kobject stale,
   and simultaneously confirm a fresh lookup and live attributes from the
   original pinned PCI parent. Finish old terminal cancellation and join;
   no stale callback, inputs, imports or KMS writes. Independently confirm
   the previous active DRM FD reached ENODEV, compositor/client ended and
   seatd closed its old FD. A directory FD is only an identity observation,
   not an old DRM handle or ownership permission.
3. Rebind once; show parent continuity and exact expected driver link again.
   Require a newly registered descendant DRM kobject via the independent
   event sequence; it can receive the same number without inheriting state.
   Start a separate protected-only presenter, never re-arm the old guard.
   Fresh active libseat acquisition on the same permitted seat/VT; match FD
   fstat and current node lstat twice, verify true DRM master before and
   after topology discovery and atomic operations. Use new scanout BOs,
   renderer, EGL objects and import namespace. Do not publish a Wayland
   client endpoint or enable input/clipboard during this proof. No reuse of
   old framebuffer IDs, syncobjs, DMA-BUF, callbacks, xdg or X11 authorities.
4. Stage black for all verified heads (first proof may use the one actual
   known output, not overlook an additional active output). For the exact
   candidate lease and CRTC/connector/mode/FB inventory, actual atomic
   TEST_ONLY then protective commit, verified exact CRTC route and live FB
   readback. Independently capture every entire QMP PPM while black is
   held behind the bounded barrier; require exact dimensions and zero
   nonblack RGB. Ensure it is a fresh programmed black FB, not a disabled
   screen or stale console (real current route, matched nonzero new FB/BO
   and scanout receipt). Restore only still-owned modes, close new lease
   and end the diagnostic. No native session readiness and no app recovery.
5. Reject full PCI removal/replacement with numerically identical labels,
   missing detach, early/duplicate/stale event and original FD use, wrong
   seat/driver/parent, second primary, failed test/commit, nonblack or
   incomplete readback, route change, and expiry. Never continue on a
   mismatch or substitute a blank unplugged capture for black scanout.

The Python helper only rehearses a narrow read-only parent observation:
one continuously held directory, independently reopened canonical path and
live attributes, exact bound driver before and after, and absence in between.
Its tempfile tests are not Linux kernel event, DRM generation, identity
attestation, fresh master, or protected raster evidence. No unbind/rebind
writer or runtime adapter is included. The separate kernel event and FD/
KMS checks are mandatory in any later real guest proof.

## First observer fixture for review (no run)

The separate guest-only `qemu-drm-driver-rebind-guest.py` exercises only
the proposed identity/device lifetime. It requires exact disposable opt-in,
guest root, real sysfs in PID 1's mount namespace, exact fixture-specific
QEMU SMBIOS vendor/product, no display
environment, the exact virtual PCI function and driver, and host arming
from the private virtio serial port `org.melania.qemu.drm-parent-rebind`.
A future host workflow must provision that port in a fresh guest and send
one byte `R` only for this known disposable fixture. No workflow or host
writer is supplied in this patch.

It records independent kernel multicast evidence for the selected primary
and render nodes disappearing/reappearing around PCI driver-only detach/
attach, refuses dropped/truncated/synthetic/foreign or unordered evidence,
and treats a parent remove/add as fatal. The held **render-node** FD proves
DRM_IOCTL_VERSION returns ENODEV both during the gap and after rebind; the
fresh render node must respond on a new FD and fresh DRM sysfs objects.
Using only render nodes keeps KMS, master and libseat admission out of the
experiment entirely. No input, client, protected framebuffer, app recovery
or readiness result is produced; the complete positive scanout proof above
remains future work. On failure it reports, closes all observed descriptors
and makes no second bind attempt. Discard the VM even on failure.

## Host launcher for review (not run)

`run-qemu-drm-driver-rebind.sh` takes exactly a local x86-64 Ubuntu Noble
QCOW2 image, the separately reviewed expected SHA256 and a **new** report
directory. It refuses to open an unpinned image or overwrite a report. The
QEMU instance has no NIC, package downloads, host device passthrough, shared
folders or input devices. Use an image with Python and libdrm2 already
installed. The [Ubuntu Noble cloud image checksum listing](https://cloud-images.ubuntu.com/noble/current/SHA256SUMS)
and [companion image manifest](https://cloud-images.ubuntu.com/noble/current/noble-server-cloudimg-amd64.manifest)
document the candidate; newly built images must not silently replace the
approved digest. The reviewed launcher records source and image digests,
checkout and QEMU version; guest logs include the actual guest kernel release.

The private host watcher sends one literal byte only after both the exact
QMP PCI inventory and a complete LF-framed guest request match. No monitor
device commands are issued. The independent archival verifier checks old
render ENODEV at both stages, distinct sysfs/FD generations and successful
new renderer device-version query, same parent identity at every stage,
line-framed kernel transition order, no parent replacement and clean success
of the guest witness. It checks logged facts rather than authenticating the
guest's kernel; archive custody and exact image/checkouts are separate
reproducibility requirements. This is still not a primary node/master, KMS,
app, protected framebuffer or session readiness proof.
