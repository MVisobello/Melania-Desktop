#!/usr/bin/env python3
"""Guest-only wrapper for the authenticated suspend/resume fixture."""
import os
from pathlib import Path
import pwd
import secrets
import subprocess
import sys

ACCOUNT = "melania-wake-fixture"
PAYLOAD = Path("/mnt/melania-native-sleep")
OPT_IN = "YES_DISPOSABLE_QEMU"
SOCKET = Path("/run/seatd.sock")
CAPTURE = Path("/dev/virtio-ports/org.melania.qemu.sleep-proof")

def provision() -> None:
    vendor = Path("/sys/class/dmi/id/sys_vendor").read_text()
    model = Path("/sys/class/dmi/id/product_name").read_text()
    if (os.getuid() != 0 or os.environ.get("MELANIA_QEMU_SYSTEM_SLEEP") != OPT_IN
            or not any(marker in vendor + model for marker in ("QEMU", "Bochs"))
            or (PAYLOAD / "sleep-auth").read_text().strip() != "authenticated"
            or not SOCKET.is_socket() or not CAPTURE.exists()):
        raise RuntimeError("not a disposable authenticated sleep guest")
    verifier = Path("/usr/libexec/melania/pam-verifier")
    profile = Path("/etc/pam.d/melania-native-lock")
    if verifier.exists() or profile.exists():
        raise RuntimeError("refusing to alter an existing PAM configuration")
    useradd = ["/usr/sbin/useradd", "--no-create-home", "--shell", "/usr/sbin/nologin", ACCOUNT]
    subprocess.run(useradd, check=True, timeout=10)
    account = pwd.getpwnam(ACCOUNT)
    try:
        # Keep the secret in guest memory and the private pipe only.
        secret = secrets.token_hex(32).encode("ascii")
        subprocess.run(["/usr/sbin/chpasswd"], input=ACCOUNT.encode() + b":" + secret + b"\n",
                       check=True, timeout=10, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subprocess.run(["/usr/bin/install", "-D", "-m", "0755", str(PAYLOAD/"pam-verifier"),
                        str(verifier)], check=True, timeout=10)
        fd = os.open(profile, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644)
        with os.fdopen(fd, "wb") as file:
            os.fchmod(file.fileno(), 0o644)
            file.write(b"auth required pam_unix.so\naccount required pam_unix.so\n")
        # These device permissions exist only in the throwaway guest.
        for path in (SOCKET, CAPTURE, Path(os.environ["XDG_RUNTIME_DIR"])):
            os.chown(path, account.pw_uid, account.pw_gid)
        rd, wr = os.pipe()
        try:
            written = os.write(wr, secret)
            if written != len(secret):
                raise RuntimeError("short private credential frame")
        finally:
            os.close(wr)
        try:
            env = dict(os.environ, MELANIA_NATIVE_QEMU_SLEEP_AUTH_FD=str(rd))
            cmd = ["/usr/bin/setpriv", f"--reuid={account.pw_uid}", f"--regid={account.pw_gid}",
                   "--clear-groups", "/usr/bin/timeout", "--signal=TERM", "--kill-after=3s", "65s",
                   str(PAYLOAD/"probe"), "--experimental-wayland-seat"]
            result = subprocess.run(cmd, env=env, pass_fds=(rd,), timeout=70)
        finally:
            os.close(rd)
        if result.returncode:
            raise SystemExit(result.returncode)
    finally:
        subprocess.run(["/usr/sbin/userdel", ACCOUNT], check=True, timeout=10)
        profile.unlink(missing_ok=True)
        verifier.unlink(missing_ok=True)

if __name__ == "__main__":
    try:
        provision()
    except (OSError, RuntimeError, subprocess.SubprocessError):
        print("MELANIA_QEMU_WAKE_ACCOUNT_SETUP_FAILED=true", file=sys.stderr, flush=True)
        raise SystemExit(1)
