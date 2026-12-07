# Read-only native hardware preflight

This is a **manual, non-presenting preflight**, not a native desktop login
test. Run it only on a dedicated physical Linux test machine and a free
VT, as the logged-in user. Start it only after the user controlling that
machine has agreed to switch to the dedicated VT and run the test.
Nothing changes the Labwc default, selects a mode, or writes GPU buffers
to a display.

Build `melania-native`, switch to a dedicated local VT, and use:

```sh
MELANIA_NATIVE_PHYSICAL_ACK=READ_ONLY_HARDWARE_PREFLIGHT \
  bash scripts/melania-native-physical-preflight.sh
```

The runner refuses virtual or unclassified systems, desktop sessions,
remote or pseudoterminal stdin, root, and a runtime directory owned by
another user. The controlling terminal, foreground kernel VT and
optional session VT number must agree. Keep that VT in the foreground
until the report is complete: the runner checks again immediately before
and after each probe and records a blocked result on disagreement. It
does not switch VTs on your behalf. Only the known local session
variables and experimental read-only seat flag reach the probe binary. It does not inherit desktop,
loader, forced VT, modeset, or QEMU experiment flags. If required for
that host, the only accepted explicit libseat backends are `logind` and
`seatd`.

The new private report contains the exact binary SHA-256, kernel release,
each probe result, and explicit untested gates. It will not reuse an old
directory. Passing verifies only the bounded local seat enumeration,
stable DRM routing, and output-sized offscreen GPU work described in the
manifest. It does **not** certify sustained on-screen GPU rendering,
native login, clipboard or input delivery, hotplug, suspend/resume, or
multiple real modes. Restarting or replacing the binary during the run
invalidates the report. Keep Labwc as the default until the separate
native session acceptance tests pass.
