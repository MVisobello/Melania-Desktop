#!/usr/bin/env python3
"""Root provisioning for one ordinary PAM account in the disposable lock VM."""
import os
from pathlib import Path
import pwd
import secrets
import signal
import stat
import subprocess
import tempfile

PAYLOAD = Path("/mnt/melania-native")
RUNTIME = Path("/run/melania-native-qemu")
SEAT = Path("/run/seatd.sock")
CARD = Path("/dev/dri/card0")
PORT = Path("/dev/virtio-ports/org.melania.lock-hold")
VERIFIER = Path("/usr/libexec/melania/pam-verifier")
PROFILE = Path("/etc/pam.d/melania-native-lock")
ACCOUNT = "melania-lock-fixture"


def run(arguments, **keywords):
    return subprocess.run(arguments, check=True, timeout=20, **keywords)


def provision():
    vendor = Path("/sys/class/dmi/id/sys_vendor").read_text()
    model = Path("/sys/class/dmi/id/product_name").read_text()
    drivers = [Path("/sys/class/drm/card0/device/driver")]
    drivers.extend(Path("/sys/class/drm/card0/device").glob("virtio*/driver"))
    if (os.getuid() != 0
            or os.environ.get("MELANIA_QEMU_LIVE_AUTH_ACCOUNT") != "YES_DISPOSABLE_QEMU"
            or os.environ.get("MELANIA_NATIVE_QEMU_LIVE_LOCK_HOLD") != "YES_DISPOSABLE_QEMU"
            or ("QEMU" not in vendor + model and "Bochs" not in vendor + model)
            or not PORT.exists() or not SEAT.is_socket()
            or os.environ.get("XDG_RUNTIME_DIR") != str(RUNTIME)
            or not stat.S_ISDIR(RUNTIME.lstat().st_mode)
            or not stat.S_ISCHR(CARD.lstat().st_mode)
            or not any(link.is_symlink() and link.resolve(strict=True).name == "virtio_gpu" for link in drivers)
            or VERIFIER.exists() or PROFILE.exists()):
        raise RuntimeError("live lock requires the isolated disposable guest")
    graphical = os.environ.get("MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL") == "AUTH_DISPOSABLE_QEMU"
    if graphical and ("MELANIA_NATIVE_QEMU_LIVE_AUTH_FDS" in os.environ
                      or "MELANIA_NATIVE_QEMU_SLEEP_AUTH_FD" in os.environ):
        raise RuntimeError("graphical mode forbids inherited credential channels")
    originals = [(p, p.lstat().st_uid, p.lstat().st_gid) for p in (SEAT, RUNTIME)]
    acl = subprocess.check_output(["/usr/bin/getfacl", "-p", "--", str(CARD)], timeout=5)
    run(["/usr/sbin/useradd", "--no-create-home", "--shell", "/usr/sbin/nologin", ACCOUNT])
    installed_verifier = installed_profile = False
    pipes = []
    child = None
    shader_cache = None
    try:
        account = pwd.getpwnam(ACCOUNT)
        credentials = ()
        if graphical:
            from qemu_live_lock_graphical_credential import validate_shadow_entry
            with (PAYLOAD / "guest-shadow-entry").open("rb") as stream:
                shadow = validate_shadow_entry(stream.read(128))
            run(["/usr/sbin/chpasswd", "-e"], input=ACCOUNT.encode() + b":" + shadow,
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        else:
            secret = secrets.token_hex(32).encode("ascii")
            wrong = bytes([ord("1") if secret[0] == ord("0") else ord("0")]) + secret[1:]
            credentials = (wrong, secret)
            run(["/usr/sbin/chpasswd"], input=ACCOUNT.encode() + b":" + secret + b"\n",
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        with tempfile.TemporaryDirectory(prefix="melania-lock-pam-") as directory:
            helper = Path(directory) / "pam-verifier"
            run(["/usr/bin/cc", "-std=c17", "-Wall", "-Wextra", "-Werror",
                 str(PAYLOAD / "pam-verifier.c"), "-lpam", "-o", str(helper)])
            run(["/usr/bin/install", "-D", "-m", "0755", str(helper), str(VERIFIER)])
            installed_verifier = True
        fd = os.open(PROFILE, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644)
        installed_profile = True
        with os.fdopen(fd, "wb") as file:
            os.fchmod(file.fileno(), 0o644)
            file.write(b"auth required pam_unix.so\naccount required pam_unix.so\n")
        for path, _, _ in originals:
            os.chown(path, account.pw_uid, account.pw_gid)
        run(["/usr/bin/setfacl", "-m", f"u:{account.pw_uid}:rw", "--", str(CARD)])
        for credential in credentials:
            reader, writer = os.pipe()
            pipes.append(reader)
            try:
                if os.write(writer, credential) != len(credential):
                    raise RuntimeError("incomplete disposable credential pipe")
            finally:
                os.close(writer)
        environment = dict(os.environ)
        # This fixture deliberately has no HOME. Give Mesa a per-guest,
        # disposable cache writable only by the authenticated test account;
        # do not change the renderer deadline or any presentation checks.
        shader_cache = tempfile.TemporaryDirectory(prefix="melania-lock-shaders-", dir="/tmp")
        os.chown(shader_cache.name, account.pw_uid, account.pw_gid)
        environment["MESA_SHADER_CACHE_DIR"] = shader_cache.name
        environment["XDG_CACHE_HOME"] = shader_cache.name
        print("MELANIA_QEMU_LIVE_LOCK_PRIVATE_SHADER_CACHE=true", flush=True)
        if not graphical:
            environment["MELANIA_NATIVE_QEMU_LIVE_AUTH_FDS"] = ",".join(map(str, pipes))
        child = subprocess.Popen(
            ["/usr/bin/setpriv", f"--reuid={account.pw_uid}", f"--regid={account.pw_gid}",
             "--clear-groups", str(PAYLOAD / "melania-native"), "--experimental-wayland-seat"],
            pass_fds=pipes, env=environment)
        for fd in pipes:
            os.close(fd)
        pipes.clear()

        def forward(signum, _frame):
            if child.poll() is None:
                child.send_signal(signum)

        for signum in (signal.SIGUSR1, signal.SIGUSR2, signal.SIGTERM):
            signal.signal(signum, forward)
        return child.wait(timeout=135)
    finally:
        if child is not None and child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=5)
        for fd in pipes:
            os.close(fd)
        run(["/usr/bin/setfacl", "--restore=-"], input=acl)
        if subprocess.check_output(["/usr/bin/getfacl", "-p", "--", str(CARD)], timeout=5) != acl:
            raise RuntimeError("DRM access not restored")
        for path, uid, gid in originals:
            os.chown(path, uid, gid)
        if installed_profile:
            PROFILE.unlink()
        if installed_verifier:
            VERIFIER.unlink()
        run(["/usr/sbin/userdel", ACCOUNT])
        if shader_cache is not None:
            shader_cache.cleanup()
        print("MELANIA_QEMU_LIVE_LOCK_ACCOUNT_RETIRED=true", flush=True)


if __name__ == "__main__":
    try:
        raise SystemExit(provision())
    except (OSError, RuntimeError, ValueError, ImportError, subprocess.SubprocessError):
        print("MELANIA_QEMU_LIVE_LOCK_ACCOUNT_SETUP_OR_CLEANUP_FAILED=true", flush=True)
        raise SystemExit(1)
