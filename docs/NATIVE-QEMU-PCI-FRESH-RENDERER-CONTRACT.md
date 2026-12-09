
## Local live-fixture candidate: second protected renderer frame only

The new test-only compile mode links the unchanged native seat/KMS core with
`qemu-drm-fresh-gles.c` using `-DMELANIA_FIXTURE_FRESH_GLES`. Both this compile
flag and the separate disposable runner environment
`MELANIA_QEMU_FRESH_RENDERER=YES_DISPOSABLE_QEMU` are required; the latter also
requires the signed-image `PINNED_NOBLE_NO_FBDEV` profile and guest preflight.
Stock build and stock guest/host single frame still act only on the first B.

- Hold the same newly acquired true seatd VT8 master through both captures.
  First normal dumb all-black KMS front stays visible during fresh GBM device,
  EGL display/context/surface, and GLES initialization. Verify a red canary
  inside the new unattached render surface then clear and verify every RGB
  byte through genuine GL readback before the first eglSwapBuffers.
- Create a new scanout-grade XRGB GBM buffer and distinct primary FB;
  test-only plane replace must leave the proven original black front
  unchanged. Blocking atomic real plane change is followed by exact kernel
  connector-to-CRTC, mode blob/full timing, plane/FB, and exclusive master
  checks. The fixed route must match first; only the primary FB changes.
- QMP host independently validates full named head0 black raster for both
  distinct KMS receipts. First permits B; second permits G only with an
  exact new framebuffer, image receipt and separate strict capture digest.
  Identical bytes are expected, but no first receipt/raster replay can stand
  for the second authority. Logs keep hex-safe actual GL renderer identity;
  software acceleration is not excluded by the fixture.
- On completion or second-stage failure while still usable, restore the
  original owned protected black FB with atomic/readback, then disable and
  verify no front as before. On revocation/no master no stale-lease recovery
  ioctl or renderer destructor; close and rely on disposable process/FD
  teardown. Both capture waits are two seconds; existing whole-helper and
  guest deadlines constrain blocking library/ioctl and failure cleanup.
- No client, input, DMA-BUF carryover, visible old SHM, GPU output readiness
  or physical test. This patch does not touch runtime compositor or workflow.

Compile dependencies: matching amd64 libdrm/libseat/GBM/EGL/GLESv2 development
headers/SONAMEs, including Khronos `KHR/khrplatform.h`. Guest dynamic ABI adds
`libgbm.so.1`, `libEGL.so.1`, `libGLESv2.so.2`, plus runtime EGL vendor/GBM
driver support (e.g. Mesa). These must be present in the pinned guest image
or supplied by a separately reviewed signed offline dependency bundle.
Pure link and receipt contracts do not prove any guest EGL/DRI support.

The immutable [Canonical 20261017 image manifest](https://cloud-images.ubuntu.com/noble/20261017/noble-server-cloudimg-amd64.manifest)
contains libdrm2 and LLVM but did not list libgbm1, libegl1, libegl-mesa0,
libgles2 or libgl1-mesa-dri in the archive inspected. Do not start a GPU
VM test until a signed, exact Noble Mesa/GLVND runtime closure is staged
beside the existing pinned seat payload. No existing guest package was
installed or changed for this patch.
