#!/usr/bin/env python3
"""Positive authentication of a disposable account using the installed package."""
import os
from pathlib import Path
import pwd
import secrets
import subprocess

VERIFIER = "/usr/libexec/melania/pam-verifier"
PROFILE = Path("/etc/pam.d/melania-native-lock")


def main():
    if (os.getuid() != 0 or os.environ.get("GITHUB_ACTIONS") != "true" or
            os.environ.get("MELANIA_TEST_INSTALLED_PAM") != "YES_DISPOSABLE_CONTAINER"):
        raise SystemExit("refusing to provision an account outside the CI container")
    if not PROFILE.is_file() or not Path(VERIFIER).is_file():
        raise SystemExit("the real Melania support package must already be installed")
    name = "melania-lock-ci-" + secrets.token_hex(4)
    try:
        pwd.getpwnam(name)
    except KeyError:
        pass
    else:
        raise SystemExit("refusing to touch an existing account")
    subprocess.run(["useradd", "--no-create-home", "--shell", "/usr/sbin/nologin", name],
                   check=True, timeout=15)
    try:
        password = secrets.token_urlsafe(27).encode("ascii")
        subprocess.run(["chpasswd"], input=name.encode("ascii") + b":" + password + b"\n",
                       check=True, capture_output=True, timeout=15)
        result = subprocess.run(
            ["runuser", "-u", name, "--", "/usr/bin/env", "-i", "PATH=/usr/bin:/bin", VERIFIER],
            input=len(password).to_bytes(2, "big") + password,
            capture_output=True, timeout=15, check=False,
        )
        if result.returncode or result.stdout or result.stderr:
            raise SystemExit("production verifier did not authenticate the disposable account silently")
        print("Installed PAM policy accepted the disposable account's valid password")
    finally:
        subprocess.run(["userdel", name], check=True, timeout=15)


if __name__ == "__main__":
    main()
