# Native secure-lock groundwork: input isolation

This extends the existing real QEMU Wayland seat smoke, not a production
lockscreen. The test begins with an ordinary client that owns keyboard and
pointer focus. QMP supplies a key press/release and a pointer button
press/release; both must reach the client through libinput and Smithay.

The compositor enters LockRequested, reuses its seat focus/clipboard
revocation path, cancels interaction state, and blocks registered input
before shortcuts or normal forwarding. During this isolated headless
probe, ordinary surface commits and control commands cannot regain focus.
The client must receive real keyboard and pointer leave events, then commit
a new ordinary surface and the old one without restoring focus. It signals
the host QMP watcher, which supplies a second key/button pair. The server
counts two physical edges each on registered devices and the client observes
the actual Wayland socket for two seconds without new events or focus.
Both independent receipts are required by the host harness.

This headless probe never reaches Locked: it does not own the GPU scanout.
The preceding blackout probe uses actual KMS but runs separately with
synthetic fixtures. Neither alone nor together is proof of secure live
desktop locking. No ext-session-lock global, lock-surface rendering,
trusted locker focus, PAM authentication, unlock, touch/IME lock-client
routing, multi-output hotplug or VT recovery has been implemented here.
Ordinary surface commits are deliberately discarded only in this test
mode; a production lock must retain ordinary application state safely.
The existing QEMU DMI/VT/explicit consent guards remain mandatory.

Next: integrate the existing KMS coverage ledger into the live compositor,
provide protocol lock surfaces with protected rendering and isolated
seat routing, and add real adversarial tests for locker death, output
changes, grab cancellation and authenticated unlock. Keep native login
and sleep disabled until the complete end-to-end invariant holds.
