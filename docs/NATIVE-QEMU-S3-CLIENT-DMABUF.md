# Isolated same-client DMA-BUF after protected S3

This is a proposed additional Forky/QEMU retained-dual case. The ordinary
SHM-only and local-import cases are unchanged. The new proof must never be
accepted for shipping desktop, XWayland, or physical GPU readiness.

The transport and scope helpers are only used by the explicitly opted-in fixture. No shipping login or desktop readiness is granted by this evidence.

## Isolated hardware presentation milestone

With `MELANIA_QEMU_SLEEP_CLIENT_PROTOCOL=enabled`, the retained right
client stages old async params before sleep. After genuine Forky S3,
both black fronts, PAM denial/acceptance and scoped input, it checks that
old params fail nonfatally, then attaches a distinct GPU buffer to the
same surface. This **replaces**, not follows, the post-wake SHM redraw
so the QMP oracle's expected new pixels cannot originate from SHM.
The protocol import is checked for the exact object, then the live KMS
renderer samples those same DMA-BUF planes directly. Neither ordinary
input nor the ordinary DMA-BUF presenter can be reopened.

The dedicated host marker `MELANIA_QEMU_S3_SAME_CLIENT_DMABUF_KMS_PASS`
requires a distinct right DRM front, routed flip, both-head independent
QMP capture, and exactly one subsequent release and callback for the
new buffer's client transaction. The old left front remains byte-for-byte
unchanged across the two scene captures. The protocol-only milestone
remains available as the earlier commit `57654999` and is not sufficient
for this marker. Executable acceptance lives in the Forky sleep runner.

## Verification and coverage

The regular `qemu-native-system-sleep.yml` workflow adds a separate Forky
job for the same-client GPU proof; the protected SHM and compositor-local
fresh import jobs still run independently. Wire tests use local Wayland
sockets without opening a GPU. The QEMU job requires actual ACPI S3, PAM
denial and acceptance with black scanout, and a fresh right-head DRM flip
with independently sampled QMP pixels before the bounded client ACK.

The pre-S3 retained scene is SHM. This proof demonstrates a new accelerated
client submission after wake, not acceleration before suspend, application
compatibility generally, or GPU behavior on physical hardware. Normal
session input and the ordinary DMA-BUF global stay revoked.

## Complementary before-and-after case

MELANIA_QEMU_SLEEP_PRE_DMA=enabled adds an independent Forky job. The same retained client presents an orange GPU frame on the right before S3 and a newly allocated magenta frame after protected PAM wake. The worker verifies and restores its original SHM backing, then retires the old resource and EGL importer before enabling sleep. The host validator checks route, identity, callback order and all eight independently captured heads. Numeric Wayland buffer IDs may be recycled; the resource retirement and new scoped export distinguish the objects. This is not GPU allocation retention, XWayland, or a hardware readiness claim.
