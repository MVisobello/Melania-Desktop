# Local diagnostic candidate: fresh DRM primary and protected black only

Base: signed custody run 48273969297, source 9e4fe55e. It proves that
the original virtio PCI parent stayed held while both DRM nodes were
recreated and the old render FD returned ENODEV. It did not open a
DRM primary FD or establish graphics recovery. Connector names changed
from card0-Virtual-1 to card1-Virtual-2 and are not identity evidence.

## What this patch contains

- Standalone test-only C helper. Not installed, not called from an existing
  launcher, not compiled by the product, and not wired to CI. Opens the
  primary node only through a newly active seat0 through libseat's seatd backend.
  Exact reopened live primary is checked against the selected current sysfs
  directory and lease FD character-node inode/rdev, with DRM master while active.
- Single-output strict fixture: it enumerates resources anew, requires one
  connected connector and one CRTC, checks encoder compatibility and resolves
  exactly one compatible unused XRGB primary plane. It refuses to inherit
  a baseline already enabled by fbcon or needing foreign FB restore.
- A new black XRGB dumb scanout; no import, KMS IDs or FBs from any old
  epoch. TEST_ONLY followed by unchanged kernel front; a blocking atomic
  commit followed by connector, CRTC full mode/FB and primary-plane readback.
  The announced held state is **not readiness**. No Wayland server, client,
  input, clipboard, lock or production path is started.
- Separately callable host parser and exact all-pixel QEMU P6 validator.
  The independently observed new character-device inode is required, not the
  logged sysfs inode. Strict ordered receipts are mandatory; startup/held/close
  markers are not a substitute for the actual capture.
- Two-second in-helper hold for independent capture. Expected completion
  disables the test connector, plane and CRTC via atomic commit and readback
  of the originally disabled state, then closes the libseat device and
  session. After known revoke/no master/identity change it refuses rollback
  ioctls and closes instead; no terminal marker on any failure. A disposable
  host watchdog is still required for blocking kernel/seatd calls.

## Review and next runner wiring (not enabled here)

1. Preserve exact reviewed Noble image hash, stamped guest-only SMBIOS, fixed
   Q35/TCG one-GPU BDF, no NIC/host passthrough, original private arm channel,
   verified kernel event ordering, dead old FD, and live same parent before
   proceeding. Independent host loss/regression proof stays unchanged.
2. Stage a trusted Noble-ABI helper and pinned seatd package into the private
   seed, install dependencies only there from offline content, retain package
   hashes and the executable hash. Host needs QEMU with named-device screendump,
   cloud-localds, and private transient report/overlay. Do not fetch in guest.
3. Before any mutation, ensure the test can boot with no primary holder or
   fbcon modeset (otherwise abort; any boot-profile change separately review).
   After custody, keep held parent open, revalidate the canonical driver and
   sole fully new card/render generation using same live sysfs directory FDs.
   Lstat the new primary devtmpfs node; record its inode separately and
   verify major/minor against held card sysfs, and new boot identity against
   original witness. Start a fresh per-run seatd in root-only 0700 directory
   with dedicated VM seat/VT; do not use a physical seat or ambient socket.
   Exec the helper with only held parent directory fd 3, newly opened card
   directory fd 4, explicit argv, minimal environment and the same exact
   private serial port as stdin, keeping old render and other fd CLOEXEC.
4. Host receives one exact LF-terminated held marker, checks it against the
   custody-observed new char inode, and verifies QMP inventory again. Issue
   screendump for precisely the approved virtio display/head zero; require
   exact dimensions and all RGB bytes zero in the full P6 image and retain
   digest/bytes. Only then send one B byte on private channel; no retry or
   inference from console black before the held marker. Wait for close
   marker, guest exit 0 and private seatd teardown, with no remaining primary
   FD. If capture, readback or any lease check fails, collect negative
   artifacts and destroy overlay; do not assert valid display readiness.
5. Reject wrong QMP head, stale inode even under same name, duplicate marker
   or barrier, nonzero RGB (even one component), timeout, baseline owner,
   no-master, and ambiguity. No full-VM device/seat operation is performed
   by the current local tests.

This work stops at protected black. It does not re-admit a compositor,
reuse old windows, change Labwc, alter login, or prove physical GPU recovery.

## Local runner implementation (pending review, not run)

`MELANIA_QEMU_FRESH_BLACK=YES_DISPOSABLE_QEMU bash scripts/run-qemu-drm-fresh-black.sh IMAGE SEAT_PACKAGE_DIR HELPER HELPER_SHA256 NEW_REPORT_DIRECTORY`
is separate from the existing custody-only launcher. The committed image
hash is for the same immutable official `noble/20261017` image. The runner
requires the exact amd64 Noble `seatd` and `libseat1` 0.8.0-1 debs under
`seatd.deb` and `libseat1.deb`, a reviewed x86-64 helper SHA256, and Python,
QEMU (TCG and named-device QMP screendump), cloud-localds, dpkg-deb, readelf
and the standard shell tools. No guest NIC, no external guest repos and no
package postinsts. Guest libc/systemd and libdrm runtime come from the pinned
image; helper needs GLIBC 2.38 or older symbol versions.

Seatd package provenance: Ubuntu's [published 2018 archive fingerprint](https://documentation.ubuntu.com/security/software-integrity/image-verification/)
`F6ECB3762474EDA9D21B7022871920D1991BC93C` verified the official Noble
[InRelease](https://archive.ubuntu.com/ubuntu/dists/noble/InRelease).
The matching signed SHA256 for `universe/binary-amd64/Packages.xz` is
`ba9057fa1b91438cc8a1d26808d00c85389fe101d0c1496254df97236405599a`.
The actual downloaded package bytes match their stanzas: seatd
`63e1380bc564cb5e55e730e811d62b08bb6d1f9e5a4bb04ae22760dbc78adf6a`
and libseat1
`d6b1e6f19609044a6fc5f69a01305f3b869b588927ab3074e8a1dcea8d1c394f`.
These are checked on both host and guest; no install on the host.

Noble seatd has no custom socket option. The runner extracts only inside the
guest and binds a private 0700 directory as `/run` in seatd's own mount
namespace before executing the unmodified packaged daemon. Its standard
socket lands in that private directory, not the guest's ordinary socket.
It uses real active dedicated guest VT8 (not an unbound fake seat), refuses
an existing primary owner, restores the original active VT and checks that
the daemon, socket and primary FD are gone. It retains the strict refusal
of an inherited enabled framebuffer/CRTC, even if fbcon owns no process
FD. Whether the exact pinned image yields a disabled fresh primary after
bind is not yet established; the runner deliberately does not change
kernel parameters, detach fbcon or restore a foreign front to obtain a pass.

## Do not write the runtime fbdev parameter when an old helper exists

Linux v6.8 builds [drm_fb_helper into drm_kms_helper](https://github.com/torvalds/linux/blob/v6.8/drivers/gpu/drm/Makefile#L89-L111).
The [0600 Boolean setter](https://github.com/torvalds/linux/blob/v6.8/drivers/gpu/drm/drm_fb_helper.c#L45-L48)
does not itself unbind the live console, but it affects the already-existing
helper: its [finalizer](https://github.com/torvalds/linux/blob/v6.8/drivers/gpu/drm/drm_fb_helper.c#L544-L569)
returns early if the flag became false, skipping normal async-work cancellation
and fb-info cleanup. The driver's next probe calls
[generic fbdev setup](https://github.com/torvalds/linux/blob/v6.8/drivers/gpu/drm/virtio/virtgpu_drv.c#L92-L114),
whose modeset is skipped by [initial_config](https://github.com/torvalds/linux/blob/v6.8/drivers/gpu/drm/drm_fb_helper.c#L1788-L1817)
when the flag is false. It is not safe to treat a live toggle as “disable only
the new generation” on the basis of writable permissions. Canonical lists
the exact guest as [Noble 6.8.0-147.147](https://packages.ubuntu.com/noble/linux-source);
a downstream source difference that made a runtime toggle safe was not
established. Never write the sysfs parameter in this fixture.

The local alternative is separately opt-in via
`MELANIA_QEMU_FRESH_BLACK_BOOT=PINNED_NOBLE_NO_FBDEV`. The same hash-checked
qcow2 is the only source for both original `/boot/vmlinuz-6.8.0-147-generic`
and matching initrd. Host `guestfish --ro --format=qcow2 -a ... -i` runs in its
direct TCG-backed inspection appliance, only downloads both files, and
records their hashes and the exact fixed direct-QEMU command line.
There is no kernel/initrd argument from the caller, no host block device,
no writable host mount, no GRUB edit, and no new guest NIC. Stock boot
remains unchanged when the second opt-in is absent.

The explicitly armed guest must see exact kernel release and full command
line, read-only canonical sysfs Boolean `N`, and no `fbN` entries both before
custody mutation and after fresh bind. The host checks both ordered
receipts and rejects any intervening framebuffer add. No partial
readiness claim and no relaxation of the helper's disabled CRTC, empty
front, exact active master, image, DMI, QMP, kernel custody or rollback gates.
The source archive showed old-stock fb0 removal/recreation; this alternative
does not try to undo it while live. It starts another disposable overlay
pristine with no fbdev helper attached from boot. No runtime proof of
the new profile was obtained in this local patch.
