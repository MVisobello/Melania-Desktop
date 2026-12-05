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

A future compositor supervisor must own the child and private transport, set
a bounded timeout outside the worker, reject stale results after a lock or
seat change, and confirm fresh desktop presentation before re-enabling
ordinary input. A caller-reported exit status or a Wayland protocol request
is not an authentication receipt.

Run the fixture as an ordinary Linux user with a C compiler and Linux-PAM
development files: `python3 melania-native/auth/test-pam-verifier.py`.
It uses a synthetic password with a private test module and directory; it
does not authenticate a host account or alter host PAM configuration.
