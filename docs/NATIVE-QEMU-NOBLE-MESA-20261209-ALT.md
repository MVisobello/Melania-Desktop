# Separate Noble Mesa diagnostic candidate, 9 December 2026

This is **not** the historical Mesa .4 probe and is not authorized by any
existing workflow. The only candidate difference to the package cohort is
the four jointly versioned packages libegl-mesa0, libgbm1, libgl1-mesa-dri
and mesa-libgallium, all Mesa 25.2.8-0ubuntu0.24.04.5. The 16 remaining
additive DEBs match historical signed tuples byte-for-byte. The existing
image identity (Noble 20261017 signed image and manifest) is unchanged.
The dependency solver accepted all 20 additive packages against the
unchanged signed manifest, with none replacing an image package.
That does **not** prove actual ELF ABI or package-byte availability.

## Frozen metadata and read-only checker

The reviewed lock records the SHA256 and exact length of each complete
Canonical OpenPGP InRelease envelope and matching compressed main amd64
index. It pins the whole twenty-package selection (file path, source pocket,
version, architecture, exact compressed byte length and SHA256); the
checksum of that lock is embedded in the separate checker. Index and
package signing rules still come from the original verifier. The profile
does not edit the historical scripts, lock, image, QEMU or GPG trust.

Observed official metadata sources:

* Noble: archive.ubuntu.com noble/InRelease and main/binary-amd64/by-hash/SHA256/ as pinned.
* Noble updates: archive.ubuntu.com noble-updates/InRelease (2026-12-09 09:13:05 UTC) and natural main/binary-amd64/Packages.xz returned exactly the locked bytes; the by-hash route returned HTTP 404 in one read.
* Noble security: security.ubuntu.com noble-security/InRelease (2026-12-09 11:23:59 UTC) and main/binary-amd64/by-hash/SHA256/ as pinned.
* Official Ubuntu Cloud build 20261017 signed SHA256SUMS + detached signature + amd64 manifest (same existing base). Current Cloud Image also advertised these exact image/manifest hashes.

A dated snapshot.ubuntu.com/ubuntu/20261209T120000Z probe returned zero bytes
with 503 on both changed InRelease and their by-hash files. The label
“observed” therefore does not assert availability at that snapshot.
Rolling origins are discovery/transport only. A reproducible VM job would
need a durable authorized byte-exact copy of the complete public signed
input metadata, or new proof that official immutable routes serve all six
locked files, and still reverify the locked signer, hashes and lengths.
Never follow the newest rolling candidates on a hosted run. Nothing in
this commit vendors compressed metadata, DEBs or VM bytes.

Run the separate checker with private, freshly authenticated metadata
files (noble*.InRelease, noble*.main.xz, noble.manifest, and
noble-image-SHA256SUMS{,.gpg}), trusted key candidates checked against
the known Canonical fingerprints, and a private GPG home:

    python3 scripts/check-qemu-noble-mesa-20261209-alt.py \
      --metadata /private/exact-noble-meta --keyring /private/ubuntu-archive.gpg \
      --cloud-keyring /private/ubuntu-cloud.gpg --gpg-home /private/gnupg \
      --metadata-only

With a directory of exactly twenty DEBs, substitute
--packages /private/exact-additives; the checker authenticates actual
archive bytes but executes/extracts nothing. A same-length wrong digest,
missing member, extra member or symlink is rejected. Its receipt always
says actual_image_abi_verified=false and target_guest_ran=false.
The actual exact archive bytes were not downloaded in this preparation.

## Next sealed ABI preflight, not implemented here

1. Reverify Canonical cloud-image signature plus the **full original**
   QCOW2 hash and manifest. Do not mount writable. Separately verify the
   installed manifest/version inventory from the image dpkg/status,
   plus exact kernel/initrd bytes from that same image using the existing
   read-only direct-boot admission. Use guestfish --ro --format=qcow2
   in a private appliance on the disposable runner, fixed file roles
   and no guest-network requirement. No downloaded replacement base
   package can stand in for the actual image. The rolling indices no
   longer carry seven current image reference packages as exact rows
   in their historical pockets.
2. Copy (never execute while resolving paths) the actual loader/base
   ELF closure into a fresh private reference directory. Start with ELF
   PT_INTERP and DT_NEEDED from the exact helper, libgbm, GLVND EGL/GLES,
   Mesa EGL vendor, and DRI/Gallium modules. Follow only expected
   regular amd64 ELF files / approved symlinks under /lib64,
   /lib/x86_64-linux-gnu or /usr/lib/x86_64-linux-gnu inside the
   verified image. Resolve symlinks with a bounded traversal rooted in
   the guest, reject devices/host escapes/cycles/ambiguity, require
   ownership by exact installed packages, and record a fixed sorted
   set of file roles/path/size/SHA256/SONAME/symbol versions. Terminate
   fail-closed if the closure cannot be completely sealed; do not
   silently load libraries from the runner.
3. For each of the 20 independently authenticated DEBs check archive
   entry path/kind and package control tuple, extract only allowlisted
   additions into a private prefix (no postinst or base writes).
   Reuse equivalent existing ELF/PT_INTERP/DT_NEEDED/ABI/vendor JSON
   checks (including EGL/GLES export/DRI modules and symbol versions).
   The dynamic loader --inhibit-cache --library-path --list check must
   resolve every actual mapped dependency to one of the two exact
   prefixes. Record reproducible distinct additive TAR digest; then
   treat it as additive read-only guest payload. Explicit guest paths
   select Mesa additions and the exact installed base, with no NIC or
   package manager.
4. Only after independent review and complete sealed inputs, a
   separately identified disposable run can reuse the same q35 TCG
   virtio-vga fixture, SMBIOS/private QMP/serial, no fbdev_emulation
   and exact kernel/initrd/pinned no-NIC admission. Keep held fresh
   libseat/master, first black dumb FB TEST_ONLY+real commit/readback
   and independent full zero PPM; second truly new EGL/GBM FB
   TEST_ONLY+real commit/readback and independent full zero PPM;
   restore verified first black, protected disable and exact lease/VT
   teardown. Log actual renderer; software fallback is not hardware
   acceleration. Neither the old blocked historical test nor physical,
   compositor/client, or production recovery is inferred.

### Implemented inventory-only seam (host, not a graphics run)

Run scripts/inventory-qemu-noble-mesa-base.py with --image pointing to the
exact official QCOW2, plus --metadata, --cloud-keyring and a private
--gpg-home as above. It independently reauthenticates the Cloud Image
manifest, hashes the full exact image around both read-only guestfish
queries, rejects a QCOW2 backing/data-file relationship, and uses the
same held original read-only file descriptor for both probes. It
expects local direct/TCG libguestfs and no guest-network setting.
Only the fixed guest role /var/lib/dpkg/status is copied to a fresh
private host staging location. Every path ancestor must really be a
directory, the status file must be a regular, single-link file with
bounded size, and the complete installed version set must match the
signed manifest. No data enters the base image, no arbitrary path is
accepted, and the status staging copy is not retained. The receipt is
inventory-only. Tests use a fake tool protocol and must not be reported
as evidence on the actual signed disk, its guest package inventory, or
its ELF ABI. No existing workflow invokes this code.
