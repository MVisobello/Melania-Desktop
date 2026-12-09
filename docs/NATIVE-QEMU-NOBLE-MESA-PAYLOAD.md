# Reviewed offline Mesa dependency plan for the disposable Noble guest

Base: immutable Canonical 20261017 AMD64 image and its exact manifest.
The stock signed protected-black proof does not include GBM/EGL/GLES or
the Mesa DRI vendor modules. This plan has no guest or CI wiring, apt install,
postinst, host-device reads, primary-node opens, or renderer execution.

- Metadata for noble, noble-updates and noble-security **main** amd64 from
  [Ubuntu’s timestamped snapshot](https://snapshot.ubuntu.com/ubuntu/20261017T000000Z/).
  Noble release index is invariant and byte-for-byte authenticated against
  the official archive. The complete historical Release/index hashes and
  individual package hashes are in the adjacent JSON plan. Verify using
  the [official Ubuntu Archive signing key fingerprint](https://documentation.ubuntu.com/security/software-integrity/image-verification/),
  not the mirror domain; archive or snapshot file availability never relaxes
  exact SHA256/size/architecture/version/filename. The 20-package closure
  adds matching Mesa/Gallium 25.2.8-0ubuntu0.24.04.4, GLVND 1.7.0-1build1,
  LLVM20 and their dependencies. It does not replace any base-manifest package.
- Store metadata as `noble.manifest` and `{noble,noble-updates,noble-security}.{InRelease,main.xz}`.
  Also provide `noble-image-SHA256SUMS` and its detached `.gpg` signature
  plus the published [separate Cloud Image key](https://ubuntu.com/docs/public-images/public-images-how-to/verify-image-checksum/).
  Save all matching archives under their signed filenames, and use the exact
  plan with `scripts/check-qemu-noble-mesa-payload.py`. It rechecks archive
  signature, signed index hash, exact package SHA/size, dependency and
  Pre-Depends closure, then extracts via `dpkg-deb -x` into a fresh private
  prefix. Neither extracted package maintainer code nor any runtime device path
  is used. It checks confinement of the vendor JSON and module symlinks,
  amd64 ELF architecture/SONAMEs, GBM/EGL/GLES exports, and Mesa DRI
  entrypoints. An optional reference loader-resolution check requires
  separately extracted signed base ABI packages: the exact installed versions
  pinned in `base_abi_packages`, never guest payload or host installations.
  `--base-abi-packages ... --new-base-abi-prefix ...` validates them against
  the signed cloud manifest and package indexes then runs their own loader
  `--inhibit-cache --library-path ... --list` on all graphics libraries and
  DRI modules. Every mapped SONAME must resolve in those two prefixes,
  not host caches. This is a package ABI reference check, not a byte
  measurement of the actual guest root filesystem or Mesa initialization.
- Future guest staging must verify the hashes again and extract only into
  that runner's existing fresh private directory. Use exclusively the prefix
  lib search path, its exact `50_mesa.json` through
  `__EGL_VENDOR_LIBRARY_FILENAMES` and its DRI directory through
  `LIBGL_DRIVERS_PATH`; do not modify `/etc/ld.so*` or load a host driver.
  Preserve the inherited exact clean boot, driver custody, libseat, KMS,
  blank-output and independent QMP gates. Missing loader/module symbols
  remain hard failures before mutation in that future wiring.
- Mesa can legitimately pick a software renderer (e.g. llvmpipe), especially
  with this unchanged virtual virtio-vga fixture. Report actual `GL_RENDERER`
  and do not claim hardware acceleration from availability or a black frame.

## Local fixture wiring and reproducible disposable CI design

From reviewed exact source, a disposable Ubuntu runner can first fetch inputs
with `python3 scripts/fetch-qemu-noble-mesa-inputs.py --plan
docs/NATIVE-QEMU-NOBLE-MESA-PAYLOAD.json --new-inputs <clean private dir>`.
That fetcher uses HTTPS only, bounded per-object reads and signed exact package
size plus SHA. Availability failures stop; never substitute latest packages.
Provide the directory via `MELANIA_QEMU_MESA_SOURCE_ROOT` only with the explicit
`MELANIA_QEMU_FRESH_RENDERER=YES_DISPOSABLE_QEMU` and
`MELANIA_QEMU_FRESH_BLACK_BOOT=PINNED_NOBLE_NO_FBDEV` opt-ins. The launcher
rechecks everything and exact ABI paths before overlay creation or target VM
launch; supplemental seed tar bytes must be deterministic and hash-matched.
Archive `mesa-host-preflight.txt` and `mesa-payload.sha256` along with the exact
prior embedded kernel/initrd, ELF helper and independent QMP receipts.

Build the isolated helper in Noble with normal signed host development
packages and `-DMELANIA_FIXTURE_FRESH_GLES`/GBM/EGL/GLESv2 linker flags from
the renderer design. Host tools are only on the short-lived CI runner. The
existing offline guest seed supplies the exact 20 addition debs, lock and
no development or base ABI debs. It expands regular tar members only;
per-package hashes are checked again before `dpkg-deb -x` private extraction.
The child loader symbol checks use absolute verified provider/DRI paths;
actual helper has explicit private `LD_LIBRARY_PATH`, GLVND vendor JSON and
Mesa DRI path. There is no package installation, root filesystem modification
outside the private fixture directory, added network, or external script in
the guest. Any guest loader error stops before the guarded driver detach.
The second KMS/independent QMP capture deadlines are unchanged; only the outer
guest command reserves bounded time for offline extraction before custody.
No workflow was created/updated, and no new VM was started in this patch.

## Historical source transfer bounds

The transport retry proved the signed updates Release itself and saw HTTP
200 for the exact 1,397,344-byte updates index, but curl's 22-second cutoff
discarded a 1,374,469-byte transfer. The local acquisition-only replacement
sizes its time budget from the exact observed metadata length or package
size signed by the fixed Release/index chain. The unchanged historical
SHA256, signer, suite/arches, ABI/closure and deterministic tar checks still
control all acceptance.

- Predict a conservative 32 KiB/s with 15 seconds startup allowance, at
  least 30s and at most 180s per attempt. Expect 58s for the updates index
  and 50s for security; normal transfers return sooner. A transport timeout
  with HTTP 200 may retry from byte zero only. No ranges or partial content
  are resumed, passed forward or used to create/arm a guest.
- One 600-second monotonic budget is shared by all official URL attempts,
  signature/index verification and at most eight package workers.
  A process timer also covers local cryptography and parsing. Each
  subprocess shares the smaller remaining budget, so per-file retry sums
  cannot extend the stage. Preserve expected size, actual bytes, timeout,
  remaining time, HTTP/exit and the public attempted source in the report.
- The existing workflow's outer fetch watchdog is 18 minutes, leaving
  an 8-minute safety margin versus this stage's own ten-minute limit.
  Conservatively adding 3m whole-ABI preflight, 4m separate read-only boot
  file checksum appliance, 4m target runner boot extraction and 21m
  target VM pin gives 42m, leaving 5m of the 47m job for setup and other
  host proof; image download and setup have their own bounds and can
  exhaust that margin, in which case the job cap must fail, not relax
  any guest protections. The common path is much shorter. No QEMU or
  hosted retry was run for this code change.

## Transport-only cache for the small signed envelopes

The only repo cache is the two ~126 KiB original public historical Canonical
`InRelease` messages in `tests/fixtures/qemu-noble-mesa-snapshot-20261017/`.
This removes the historically unreliable Release HTTP transfer while leaving
the exact pin, canonical signer and historical metadata verification policy
unchanged. Package indices, all DEBs and the renderer payload are still
independently obtained and checked against the exact signed archive, and
nothing boots if the entire acquisition and ABI validation is incomplete.
