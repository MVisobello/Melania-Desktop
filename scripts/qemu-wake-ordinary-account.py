#!/usr/bin/env python3
"""Guest-only wrapper for the authenticated suspend/resume fixture."""
import os
from pathlib import Path
import pwd
import re
import stat
import secrets
import socket
import subprocess
import sys

ACCOUNT = "melania-wake-fixture"
PAYLOAD = Path("/mnt/melania-native-sleep")
OPT_IN = "YES_DISPOSABLE_QEMU"
SOCKET = Path("/run/seatd.sock")
CAPTURE = Path("/dev/virtio-ports/org.melania.qemu.sleep-proof")

def check_real_pam_as_guest(account, verifier: Path, token: bytes) -> None:
    command = ["/usr/bin/setpriv", f"--reuid={account.pw_uid}", f"--regid={account.pw_gid}",
               "--clear-groups", str(verifier)]
    accepted_stages = {b"profile", b"start", b"authenticate", b"account",
                       b"identity", b"lookup", b"frame"}
    wrong = bytes([ord("1") if token[0] == ord("0") else ord("0")]) + token[1:]
    for label, credential, expected in (("correct", token, 0), ("wrong", wrong, 1)):
        parent, child = socket.socketpair()
        with parent, child:
            with subprocess.Popen(command, stdin=child, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.PIPE, env={}, cwd="/") as probe:
                child.close()
                parent.settimeout(4)
                parent.sendall(len(credential).to_bytes(2, "big") + credential)
                parent.shutdown(socket.SHUT_WR)
                try:
                    _, diagnostics = probe.communicate(timeout=8)
                except subprocess.TimeoutExpired:
                    probe.kill()
                    probe.communicate()
                    raise
                stages = []
                for line in diagnostics.splitlines():
                    name = line.removeprefix(b"MELANIA_PAM_FIXTURE_STAGE=")
                    if name != line and name in accepted_stages:
                        stages.append(name.decode("ascii"))
                if probe.returncode != expected or (label == "wrong" and stages != ["authenticate"]):
                    # No raw stderr or password is printed.
                    print(f"MELANIA_QEMU_PAM_PREFLIGHT_FAILURE={label} "
                          f"status={probe.returncode} stage={','.join(stages) or 'launch-or-unknown'}",
                          flush=True)
                    raise RuntimeError("real PAM preflight failed")
    print("MELANIA_QEMU_PAM_PREFLIGHT_ACCEPT_AND_DENY=true", flush=True)


def provision() -> None:
    mode = (PAYLOAD / "sleep-auth").read_text().strip()
    dual = mode in ("retained-dual-pam", "retained-dual-replay", "retained-dual-input", "retained-dual-redraw")
    vendor = Path("/sys/class/dmi/id/sys_vendor").read_text()
    model = Path("/sys/class/dmi/id/product_name").read_text()
    if (os.getuid() != 0 or os.environ.get("MELANIA_QEMU_SYSTEM_SLEEP") != OPT_IN
            or not any(marker in vendor + model for marker in ("QEMU", "Bochs"))
            or not (mode == "authenticated" or dual)
            or not SOCKET.is_socket() or not CAPTURE.exists()):
        raise RuntimeError("not a disposable authenticated sleep guest")
    probe = PAYLOAD / "probe"
    if dual:
        if len(sys.argv) != 2 or not re.fullmatch(r"/run/melania-dual-sleep\.[A-Za-z0-9]+", sys.argv[1]):
            raise RuntimeError("dual PAM requires the staged RAM payload")
        folder = Path(sys.argv[1])
        probe = folder / "probe"
        for path, is_kind, mode_bits in ((folder, stat.S_ISDIR, 0o700), (probe, stat.S_ISREG, 0o500)):
            info = path.lstat()
            if info.st_uid != 0 or not is_kind(info.st_mode) or stat.S_IMODE(info.st_mode) != mode_bits:
                raise RuntimeError("unsafe RAM payload ownership or mode")
    elif len(sys.argv) != 1:
        raise RuntimeError("unexpected ordinary account fixture argument")
    verifier = Path("/usr/libexec/melania/pam-verifier")
    profile = Path("/etc/pam.d/melania-native-lock")
    if verifier.exists() or profile.exists():
        raise RuntimeError("refusing to alter an existing PAM configuration")
    useradd = ["/usr/sbin/useradd", "--no-create-home", "--shell", "/usr/sbin/nologin", ACCOUNT]
    subprocess.run(useradd, check=True, timeout=10)
    account = pwd.getpwnam(ACCOUNT)
    gpu_acl = None
    try:
        if os.environ.get("MELANIA_NATIVE_QEMU_DUAL_FRESH_IMPORT") == OPT_IN:
            if (mode != "retained-dual-redraw"
                    or (PAYLOAD / "sleep-image").read_text().strip() != "forky"
                    or (PAYLOAD / "sleep-fresh-import").read_text().strip() != "enabled"):
                raise RuntimeError("fresh import ACL requested outside the isolated guest lane")
            card = Path("/dev/dri/card0")
            driver_paths = [Path("/sys/class/drm/card0/device/driver")]
            driver_paths.extend(Path("/sys/class/drm/card0/device").glob("virtio*/driver"))
            if (not stat.S_ISCHR(card.lstat().st_mode)
                    or not any(link.is_symlink() and link.resolve(strict=True).name == "virtio_gpu"
                               for link in driver_paths)):
                raise RuntimeError("fixture ACL requires the single expected virtio DRM card")
            # Narrow to the ephemeral account and one disposable card; libseat
            # continues to own the KMS lease. Normal guest lanes get no grant.
            gpu_acl = subprocess.check_output(
                ["/usr/bin/getfacl", "-p", "--", str(card)], timeout=5)
            subprocess.run(
                ["/usr/bin/setfacl", "-m", f"u:{account.pw_uid}:rw", "--", str(card)],
                check=True, timeout=5)
            print("MELANIA_QEMU_DUAL_FRESH_IMPORT_GUEST_ACL_ONLY=true", flush=True)
        # Keep the secret in guest memory and the private pipe only.
        secret = secrets.token_hex(32).encode("ascii")
        subprocess.run(["/usr/sbin/chpasswd"], input=ACCOUNT.encode() + b":" + secret + b"\n",
                       check=True, timeout=10, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        # Build against the guest's own loader and PAM, not the runner's.
        import tempfile
        with tempfile.TemporaryDirectory(prefix="melania-pam-build-") as build:
            helper = Path(build) / "pam-verifier"
            subprocess.run(["/usr/bin/cc", "-std=c17", "-Wall", "-Wextra", "-Werror",
                            "-DMELANIA_PAM_FIXTURE_DIAGNOSTICS", str(PAYLOAD/"pam-verifier.c"),
                            "-lpam", "-o", str(helper)], check=True, timeout=20)
            subprocess.run(["/usr/bin/install", "-D", "-m", "0755", str(helper),
                            str(verifier)], check=True, timeout=10)
        fd = os.open(profile, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644)
        with os.fdopen(fd, "wb") as file:
            os.fchmod(file.fileno(), 0o644)
            file.write(b"auth required pam_unix.so\naccount required pam_unix.so\n")
        check_real_pam_as_guest(account, verifier, secret)
        # These device permissions exist only in the throwaway guest.
        for path in (SOCKET, CAPTURE, Path(os.environ["XDG_RUNTIME_DIR"])):
            os.chown(path, account.pw_uid, account.pw_gid)
        if dual:
            # Keep the root-verified directory and binary immutable to the
            # ordinary account, while making only the executable accessible.
            os.chown(folder, 0, account.pw_gid)
            os.chmod(folder, 0o710)
            os.chown(probe, 0, account.pw_gid)
            os.chmod(probe, 0o550)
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
                   "--clear-groups", "/usr/bin/timeout", "--signal=TERM", "--kill-after=3s",
                   "90s" if dual else "65s", str(probe), "--experimental-wayland-seat"]
            result = subprocess.run(cmd, env=env, pass_fds=(rd,), timeout=95 if dual else 70)
        finally:
            os.close(rd)
        if result.returncode:
            raise SystemExit(result.returncode)
    finally:
        try:
            if gpu_acl is not None:
                subprocess.run(["/usr/bin/setfacl", "--restore=-"],
                               input=gpu_acl, check=True, timeout=5)
                restored_acl = subprocess.check_output(
                    ["/usr/bin/getfacl", "-p", "--", str(card)], timeout=5)
                if restored_acl != gpu_acl:
                    raise RuntimeError("fixture did not restore the original DRM ACL")
                print("MELANIA_QEMU_DUAL_FRESH_IMPORT_GUEST_ACL_RESTORED=true", flush=True)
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
