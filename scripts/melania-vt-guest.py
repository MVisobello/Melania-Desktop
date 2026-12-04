#!/usr/bin/env python3
"""Guest-only, no-DRM-writes QEMU virtual-console round-trip validation.

Requires actual /dev/tty0 and QEMU DMI. Does not open or modify a DRM card.
The surrounding disposable VM test captures serial output as evidence.
"""
import fcntl
import os
import pathlib
import subprocess
import stat
import struct
import sys
import tempfile
import time

VT_GETSTATE = 0x5603
VT_ACTIVATE = 0x5606
VT_WAITACTIVE = 0x5607


def dmi_is_qemu():
    names = []
    for file in ("/sys/class/dmi/id/sys_vendor", "/sys/class/dmi/id/product_name"):
        try:
            names.append(pathlib.Path(file).read_text().strip().lower())
        except OSError:
            pass
    return any(word in value for value in names for word in ("qemu", "bochs", "kvm"))


def active_vt(fd):
    state = bytearray(6)
    fcntl.ioctl(fd, VT_GETSTATE, state, True)
    return struct.unpack_from("H", state)[0]


def switch_vt(fd, number):
    fcntl.ioctl(fd, VT_ACTIVATE, number)
    fcntl.ioctl(fd, VT_WAITACTIVE, number)
    got = active_vt(fd)
    if got != number:
        raise RuntimeError(f"requested VT{number}, found VT{got}")


def drm_card_present():
    return any(stat.S_ISCHR(path.stat().st_mode)
               for path in pathlib.Path("/dev/dri").glob("card[0-9]*"))


def virtual_vga_present():
    # QEMU's std VGA PCI controller can provide Linux VTs even when the
    # guest kernel has no bochs/virtio DRM driver loaded.
    for device_class in pathlib.Path("/sys/bus/pci/devices").glob("*/class"):
        try:
            if device_class.read_text().strip().lower().startswith(("0x0300", "0x0302")):
                return True
        except OSError:
            continue
    return False


def native_vt_roundtrip(executable):
    """Drive the kernel VT, never synthesize libseat pause/resume receipts."""
    if not dmi_is_qemu() or os.geteuid() != 0:
        raise RuntimeError("native VT roundtrip requires a disposable root QEMU guest")
    # Keep the actuator tied to the immutable payload staged by the native
    # guest harness. Do not execute arbitrary programs with guest privileges.
    if executable != "/mnt/melania-native/melania-native":
        raise RuntimeError("native VT roundtrip requires the staged native binary")
    fd = os.open("/dev/tty0", os.O_RDONLY | os.O_CLOEXEC)
    try:
        if active_vt(fd) != 1:
            raise RuntimeError("native roundtrip requires original VT1 to be active")
        with open("/dev/tty1", "rb") as tty1, tempfile.TemporaryFile() as log:
            env = dict(os.environ, MELANIA_NATIVE_QEMU_VT_PROOF="YES_DISPOSABLE_QEMU")
            with subprocess.Popen([executable, "--experimental-vt-reacquire"],
                                  stdin=tty1, stdout=log, stderr=subprocess.STDOUT,
                                  env=env) as child:
                def await_line(marker, seconds=12):
                    deadline = time.monotonic() + seconds
                    while time.monotonic() < deadline:
                        # pread does not move the log's shared write offset.
                        content = os.pread(log.fileno(), 65536, 0).decode(errors="replace")
                        if marker in content.splitlines():
                            return
                        if child.poll() is not None:
                            break
                        time.sleep(.04)
                    raise RuntimeError("native VT proof missing " + marker)

                try:
                    await_line("MELANIA_NATIVE_VT_GBM_EGL_DMA_BUF_REBUILT=1 frames=2")
                    try:
                        switch_vt(fd, 2)
                        print("MELANIA_QEMU_NATIVE_VT_SWITCHED_AWAY=true", flush=True)
                        await_line("MELANIA_NATIVE_VT_READONLY_PAUSED=true")
                    finally:
                        switch_vt(fd, 1)
                    print("MELANIA_QEMU_NATIVE_VT_SWITCHED_BACK=true", flush=True)
                    await_line("MELANIA_NATIVE_QEMU_VT_RESUME_GBM_VERIFIED=true")
                    if child.wait(timeout=5) != 0:
                        raise RuntimeError("native VT probe failed after resumption")
                finally:
                    if child.poll() is None:
                        child.terminate()
                        try:
                            child.wait(timeout=2)
                        except subprocess.TimeoutExpired:
                            child.kill()
                            child.wait()
                    print(os.pread(log.fileno(), 65536, 0).decode(errors="replace"),
                          end="", flush=True)
        if active_vt(fd) != 1:
            raise RuntimeError("original VT not restored after native VT proof")
        print("MELANIA_QEMU_NATIVE_VT_GBM_ROUNDTRIP_PASS=true", flush=True)
    finally:
        os.close(fd)


def main():
    if not dmi_is_qemu():
        raise RuntimeError("QEMU DMI hardware gate failed")
    if not virtual_vga_present():
        raise RuntimeError("QEMU virtual PCI VGA controller unavailable")
    print("MELANIA_QEMU_VGA_ENUMERATED=true", flush=True)
    require_drm = os.environ.get("MELANIA_QEMU_GUEST_REQUIRE_DRM") == "1"
    if require_drm:
        # A cloud image may ship the driver as a module rather than loading
        # it automatically. Probe only the disposable guest, never the host.
        try:
            modprobe = subprocess.run(
                ["modprobe", "virtio_gpu"], capture_output=True, text=True,
                timeout=12, check=False,
            )
            print(f"MELANIA_QEMU_VIRTIO_MODPROBE_RC={modprobe.returncode}", flush=True)
            if modprobe.returncode:
                print(f"MELANIA_QEMU_VIRTIO_MODPROBE_ERROR={modprobe.stderr.strip()[:220]}", flush=True)
        except (OSError, subprocess.TimeoutExpired) as exc:
            print(f"MELANIA_QEMU_VIRTIO_MODPROBE_ERROR={exc}", flush=True)
        for _ in range(12):
            if drm_card_present():
                break
            time.sleep(0.25)
    drm = drm_card_present()
    print(f"MELANIA_QEMU_DRM_ENUMERATED={str(drm).lower()}", flush=True)
    if require_drm and not drm:
        raise RuntimeError("VirtIO GPU kernel DRM driver did not expose /dev/dri/card*")
    # Device inventory is read-only. A card node alone is not proof that
    # atomic KMS, EGL, GBM or scanout actually works.
    if require_drm:
        cards = list(pathlib.Path("/sys/class/drm").glob("card[0-9]"))
        print(f"MELANIA_QEMU_DRM_CARD_COUNT={len(cards)}", flush=True)
        print("MELANIA_QEMU_DRM_KMS_TESTED=false", flush=True)
        # Real read-only DRM UAPI ioctls, compiled for THIS isolated guest.
        # Unlike a device node existence check, this verifies actual atomic
        # client capability and CRTC/connector enumeration.
        probe = subprocess.run(
            ["/usr/local/sbin/melania-qemu-kms-probe"],
            capture_output=True, text=True, timeout=15, check=False,
        )
        for line in probe.stdout.splitlines():
            print(line, flush=True)
        if probe.returncode != 0:
            print(probe.stderr.strip()[:300], flush=True)
            raise RuntimeError("Read-only atomic KMS probe failed")
    fd = os.open("/dev/tty0", os.O_RDONLY | os.O_CLOEXEC)
    try:
        original = active_vt(fd)
        if not 1 <= original <= 63:
            raise RuntimeError(f"invalid original VT {original}")
        target = 2 if original != 2 else 3
        print(f"MELANIA_QEMU_VT_BEFORE={original}", flush=True)
        print(f"MELANIA_QEMU_VT_TARGET={target}", flush=True)
        try:
            switch_vt(fd, target)
            print("MELANIA_QEMU_VT_SWITCH=true", flush=True)
            time.sleep(1)
        finally:
            # Try restoring VT regardless of a failed activation/validation.
            switch_vt(fd, original)
        if active_vt(fd) != original:
            raise RuntimeError("original VT could not be restored")
        print(f"MELANIA_QEMU_VT_RESTORED={original}", flush=True)
        print("MELANIA_QEMU_VT_PASS=true", flush=True)
    finally:
        os.close(fd)


if __name__ == "__main__":
    try:
        if len(sys.argv) == 3 and sys.argv[1] == "--native-reacquire":
            native_vt_roundtrip(sys.argv[2])
        elif len(sys.argv) == 3 and sys.argv[1] == "--prepared-test-switch":
            if not dmi_is_qemu() or os.geteuid() != 0 or sys.argv[2] not in ("1", "2"):
                raise RuntimeError("prepared switch requires disposable root QEMU and VT1/VT2")
            fd = os.open("/dev/tty0", os.O_RDONLY | os.O_CLOEXEC)
            try:
                switch_vt(fd, int(sys.argv[2]))
            finally:
                os.close(fd)
        elif len(sys.argv) == 1:
            main()
        else:
            raise RuntimeError("unknown guest VT arguments")
    except Exception as exc:
        print(f"MELANIA_QEMU_VT_FAIL={type(exc).__name__}: {exc}", flush=True)
        sys.exit(1)
