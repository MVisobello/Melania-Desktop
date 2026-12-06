# Experimental separate PAM verification

This is an uninstalled worker, not a locker or a desktop unlock command.
It translates one bounded password request into a PAM authentication and
account-policy check for the worker's own unprivileged user. It never uses
ambient Wayland, a user-supplied account, a command-line password, or a
general-purpose shell. It accepts a two-byte big-endian byte count followed
by that many non-NUL bytes, then EOF. It does not emit a password, a prompt,
or a detailed PAM result.

No PAM profile, executable, or change to the session selection is installed.
Only the private test fixture supplies a policy. See the upstream
[Linux-PAM application guide](https://github.com/linux-pam/linux-pam/blob/master/doc/adg/Linux-PAM_ADG.xml).

The isolated Rust supervisor owns a private socket and an exact child
process. It enforces an eight-second deadline off the compositor reactor,
denies stale results, and issues a single-use receipt bound to the current
sleep, lock, DRM lease and topology generations. No real session calls it yet. A
future integration must invalidate this scope on any seat or output
change, rate-limit retries, and confirm fresh desktop presentation
before re-enabling ordinary input. A caller-reported exit status or a
Wayland request is not an authentication receipt.

Run the fixture as an ordinary Linux user with a C compiler and Linux-PAM
development files: `python3 melania-native/auth/test-pam-verifier.py`.
It uses a synthetic password with a private test module and directory; it
does not authenticate a host account or alter host PAM configuration.

CI also runs the actual Rust supervisor against the same isolated PAM
fixture with both a wrong and the correct synthetic password.

The first-frame replay gate consumes that receipt but does not restore input
until the KMS-side fixture confirms the expected front buffer and flip for
every route. Wrong or foreign receipts and topology changes fail closed.
Combined CI uses PAM and two synthetic output receipts. It is not a live
KMS repaint or an end-to-end wake and unlock test.

A separate disposable CI-container check uses the stock Linux-PAM
[pam_unix module](https://github.com/linux-pam/linux-pam/blob/master/modules/pam_unix/pam_unix.8.xml)
and a new throwaway Linux account. The randomly generated credential
is passed via pipes only. The test verifies incorrect credentials,
correct credentials, and denial after that account is locked. No host
PAM profile is modified. Display acknowledgements are still synthetic.

The separate native sleep state now offers an explicit replay-capable
lease registration. It waits for protected coverage on every head before
issuing the authentication scope. A black-only diagnostic lease cannot
use that path. After authentication, each candidate first frame still
requires a matching KMS-side readback. The resulting input permission
must be checked against the same active seat and topology. The Wayland
reactor does not consume this permission yet.

## Boundary for later integration

The real launch path is pinned to the installed absolute helper. The
supervisor rejects a helper or path component that is not root-owned, may
be changed by group or other users, or is a symbolic link. The worker
rejects set-ID execution and a missing private PAM service. A hanging or
cancelled attempt is reaped off the compositor reactor; it does not free
the one-attempt slot while its child may still be alive. These checks do
not install the helper, authorize default PAM policy, or prove that a
screen lock has safely presented on any output.
