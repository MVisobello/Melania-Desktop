# The next disposable Noble .5 diagnostic: actual loader, no rendering

This is an isolated source plan, not a workflow or real result. Input is the
exact .5 archive seed, never a .4 seed, and the same externally authenticated
Canonical 20261017 AMD64 image and 6.8.0-147 direct boot artifacts. All launch
hashes must be supplied by a reviewed exact wrapper: bundle, policy, helper and
the two-line independent source boot hash record. Missing or drifted inputs
fail before the test guest starts. The old protected renderer runner is
unchanged.

1. Produce the separately staged, signed 20-package .5 USTAR and receipt.
   Compile the exact fresh-graphics helper with trusted Noble headers and the
   signed three-package seat cohort. Preserve only the reviewed hash and
   inspect the executable without executing its entrypoint. A current bundle
   digest must be supplied by review, not inferred from the old .4 seed.
2. Run `inventory-qemu-noble-loader-seat-closure.py` on the same signed and
   unchanged read-only QCOW with the authenticated role/owner aperture.
   `libseat.so.1` is actually observed to need `libsystemd.so.0` and
   `LIBSYSTEMD_209/213/221/237/238`. The specific exact base owner is
   `libsystemd0:amd64 255.4-1ubuntu8.18`, listed in the pinned manifest.
   The four additional SONAME ceilings and installed exact owners/versions are
   explicit in that verifier; only observed reachable providers enter its
   receipt. Original signed inventory/image hashes, stock guestfish read-only
   setup, symlink/owner bounds, and static ELF version checks still apply.
   An actual missing/new systemd dependency fails; the allowlist is not a
   claim they all exist in `DT_NEEDED`.
3. Prepare one pinned `noble-alt-loader-only` policy with
   `prepare-qemu-noble-alt-loader-policy.py`. Use the real .5 ELF-graph and
   actual 24-provider base proof, plus the compact sealed seat-extension and
   staged seed receipts. From private read-only inputs, supply a fresh
   `--private-extracted` directory with `mesa` and `seat` children;
   layout/contents must match the pinned packages. The helper/seat actual ELF
   records must reproduce the staged seed. Exact per-root transitive names,
   staged and canonical paths, and content hashes become the guest allowlist;
   no ambient host libraries are in it.
4. Invoke `run-qemu-noble-alt-loader-only.sh` through a separately pinned
   reviewed disposable workflow. It uses QEMU TCG, no NIC, private overlay,
   no external file mounting, stock no-fbdev direct boot, unique scoped DMI,
   and no candidate rebind or QMP command. Guest input is a private seed where
   even the helper is not executable. After matching kernel, cmdline,
   framebuffer absence and offline network, it extracts only exact packages,
   with no package hooks. The actual immutable guest loader runs
   `--inhibit-cache --glibc-hwcaps-mask '' --list` in a clean environment
   against each of 11 roles (helper, two seat targets, EGL/GLVND, GLES, GBM,
   and three named DRI driver roles). All selections must match the expected
   closure, canonical on-disk role and byte SHA. Stdout, stderr, wrong SONAME,
   version or path, digest drift, and missing EOF/exit success are strict
   failures; malformed serial results are not repaired.

No renderer API, daemon entrypoint, VT activation, client, DRM rebind,
KMS-frame presentation, pixels, acceleration or production mode is exercised
after a successful loader-only verdict. Lazy driver loading, fresh display
lease and actual renderer frames are subsequent independent evidence.
