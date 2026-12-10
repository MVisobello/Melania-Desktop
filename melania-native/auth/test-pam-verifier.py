#!/usr/bin/env python3
"""Real libpam, isolated policies, synthetic credential. Never uses system PAM."""
import os
from pathlib import Path
import shlex
import struct
import subprocess
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
TOKEN = b"melania-ci-only"

PAM_MODULE = r"""
#include <security/pam_modules.h>
#include <security/pam_ext.h>
#include <string.h>

int pam_sm_authenticate(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)flags;
    if (argc == 1 && strcmp(argv[0], "no-prompt") == 0) return PAM_SUCCESS;
    const char *secret = NULL;
    int status = pam_get_authtok(pamh, PAM_AUTHTOK, &secret, NULL);
    if (status != PAM_SUCCESS || secret == NULL || strcmp(secret, "melania-ci-only") != 0)
        return PAM_AUTH_ERR;
    return argc == 1 && strcmp(argv[0], "change-user") == 0 ?
        pam_set_item(pamh, PAM_USER, "melania-test-other-account") : PAM_SUCCESS;
}
int pam_sm_setcred(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)pamh; (void)flags; (void)argc; (void)argv; return PAM_SUCCESS;
}
int pam_sm_acct_mgmt(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)pamh; (void)flags;
    return argc == 1 && strcmp(argv[0], "deny") == 0 ? PAM_PERM_DENIED : PAM_SUCCESS;
}
"""


def framed(secret):
    return struct.pack(">H", len(secret)) + secret


@unittest.skipIf(os.getuid() == 0, "verifier intentionally rejects root")
class PamVerifier(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory(prefix="melania-pam-fixture-")
        cls.addClassCleanup(temp.cleanup)
        cls.root = Path(temp.name)
        cls.policy = cls.root / "melania-native-lock"
        cls.exe = cls.root / "verifier"
        cls.module = cls.root / "auth-fixture.so"
        source = cls.root / "module.c"
        source.write_text(PAM_MODULE, encoding="utf-8")
        cc = shlex.split(os.environ.get("CC", "cc"))
        flags = shlex.split(os.environ.get("PAM_TEST_CFLAGS", ""))
        ldflags = shlex.split(os.environ.get("PAM_TEST_LDFLAGS", "-lpam"))
        common = [*cc, "-std=c17", "-Wall", "-Wextra", "-Werror", *flags]
        subprocess.run([*common, "-fPIC", "-shared", str(source), *ldflags,
                        "-o", str(cls.module)], check=True)
        subprocess.run([*common, f'-DMELANIA_PAM_TEST_CONFDIR="{cls.root}"',
                        str(HERE / "pam-verifier.c"), *ldflags, "-o", str(cls.exe)], check=True)
        cls.diagnostic = cls.root / "diagnostic-verifier"
        subprocess.run([*common, f'-DMELANIA_PAM_TEST_CONFDIR="{cls.root}"',
                        "-DMELANIA_PAM_DIAGNOSTIC_DISTINCT_REJECTION", str(HERE / "pam-verifier.c"),
                        *ldflags, "-o", str(cls.diagnostic)], check=True)
        # Also compile the non-fixture variant; never invoke it on this host.
        subprocess.run([*common, str(HERE / "pam-verifier.c"), *ldflags,
                        "-o", str(cls.root / "uninstalled-verifier")], check=True)

    def setUp(self):
        self.write_policy()

    def write_policy(self, auth="", account=""):
        self.policy.write_text(
            f"auth required {self.module} {auth}\n"
            f"account required {self.module} {account}\n", encoding="utf-8")

    def verify(self, expected, wire, *args, executable=None):
        r = subprocess.run([executable or self.exe, *args], input=wire, capture_output=True, timeout=10)
        self.assertEqual(r.returncode, expected)
        self.assertEqual((r.stdout, r.stderr), (b"", b""))

    def test_correct_password(self):
        self.verify(0, framed(TOKEN))

    def test_wrong_password(self):
        self.verify(1, framed(b"incorrect"))

    def test_success_without_password_prompt_is_not_authentication(self):
        self.write_policy(auth="no-prompt")
        self.verify(1, framed(TOKEN))

    def test_pam_account_denial(self):
        self.write_policy(account="deny")
        self.verify(1, framed(TOKEN))

    def test_pam_cannot_substitute_username(self):
        self.write_policy(auth="change-user")
        self.verify(1, framed(TOKEN))

    def test_missing_service(self):
        self.policy.unlink()
        self.verify(1, framed(TOKEN))

    def test_malformed_frames(self):
        for wire in (b"", b"\0", framed(b""), framed(b"x" * 513),
                     framed(TOKEN)[:-1], framed(TOKEN) + b"x",
                     framed(TOKEN + b"\0suffix")):
            with self.subTest(wire_length=len(wire)):
                self.verify(1, wire)

    @unittest.skipUnless(os.environ.get("MELANIA_SUPERVISOR_TEST_BINARY"),
                         "the Rust supervisor test binary is optional for local PAM-only runs")
    def test_owned_supervisor_positive_and_negative(self):
        env = dict(os.environ, MELANIA_PAM_FIXTURE_BINARY=str(self.exe))
        result = subprocess.run(
            [os.environ["MELANIA_SUPERVISOR_TEST_BINARY"], "--ignored", "--exact",
             "tests::real_pam_worker_with_private_fixture"],
            env=env, check=True, capture_output=True, text=True, timeout=15)
        self.assertIn("1 passed; 0 failed", result.stdout)

    def test_diagnostic_proves_explicit_denial_only_after_real_pam_prompt(self):
        self.verify(17, framed(b"incorrect"), executable=self.diagnostic)
        self.verify(0, framed(TOKEN), executable=self.diagnostic)
        for auth, account in (("no-prompt", ""), ("change-user", ""), ("", "deny")):
            with self.subTest(auth=auth, account=account):
                self.write_policy(auth=auth, account=account)
                self.verify(1, framed(TOKEN), executable=self.diagnostic)
        self.verify(1, b"", executable=self.diagnostic)
        self.policy.unlink()
        self.verify(1, framed(TOKEN), executable=self.diagnostic)

    def test_command_line_cannot_choose_identity(self):
        self.verify(1, framed(TOKEN), "fake-user")


if __name__ == "__main__":
    unittest.main(verbosity=2)
