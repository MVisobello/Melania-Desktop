#!/usr/bin/env python3
"""CI-container only: real pam_unix with a newly provisioned throwaway account."""
import os
from pathlib import Path
import secrets
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ACCOUNT = "melania-pam-ci-fixture"


def run(*args, **kwargs):
    return subprocess.run(args, check=True, timeout=30, **kwargs)


def main():
    if (os.getuid() != 0 or os.environ.get("GITHUB_ACTIONS") != "true" or
            os.environ.get("MELANIA_DISPOSABLE_PAM_UNIX") != "YES_CONTAINER"):
        raise SystemExit("refusing to create an account outside the CI container fixture")
    # Refuse to alter a pre-existing account even if the runner has been customized.
    import pwd
    try:
        pwd.getpwnam(ACCOUNT)
    except KeyError:
        pass
    else:
        raise SystemExit("fixture account already exists")

    with tempfile.TemporaryDirectory(prefix="melania-pam-unix-") as work:
        base = Path(work)
        base.chmod(0o755)
        conf = base / "pam"
        conf.mkdir(mode=0o755)
        (conf / "melania-native-lock").write_text(
            "auth required pam_unix.so\naccount required pam_unix.so\n", encoding="utf-8")
        verifier = base / "verifier"
        supervisor = base / "supervisor-test"
        run("cc", "-std=c17", "-Wall", "-Wextra", "-Werror",
            f'-DMELANIA_PAM_TEST_CONFDIR="{conf}"', str(HERE / "pam-verifier.c"),
            "-lpam", "-o", str(verifier))
        run("rustc", "--edition", "2021", "-D", "warnings", "--test",
            str(HERE / "supervisor.rs"), "-o", str(supervisor))
        run("useradd", "--no-create-home", "--shell", "/usr/sbin/nologin", ACCOUNT)
        try:
            token = secrets.token_urlsafe(27).encode("ascii")
            # No real credential or existing system account is involved.
            run("chpasswd", input=ACCOUNT.encode("ascii") + b":" + token + b"\n")

            def assert_case(locked):
                cmd = ["runuser", "-u", ACCOUNT, "--", "/usr/bin/env", "-i", "PATH=/usr/bin:/bin",
                       f"MELANIA_PAM_FIXTURE_BINARY={verifier}"]
                if locked:
                    cmd.append("MELANIA_EXPECT_LOCKED_ACCOUNT=1")
                cmd += [str(supervisor), "--ignored", "--exact", "tests::real_unix_account_worker"]
                result = subprocess.run(cmd, input=token, capture_output=True, timeout=25)
                if result.returncode or b"1 passed; 0 failed" not in result.stdout:
                    # Rust's fixture only prints state labels, never the credential.
                    print(result.stdout.decode("utf-8", "replace"), end="")
                    raise SystemExit("PAM Unix fixture failed")
                print("Correct credential denied after account lock" if locked else
                      "Real pam_unix accepted the correct credential and rejected the wrong one",
                      flush=True)

            assert_case(locked=False)
            run("usermod", "-L", ACCOUNT)
            assert_case(locked=True)
        finally:
            run("userdel", ACCOUNT)


if __name__ == "__main__":
    main()
