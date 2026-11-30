# Bluetooth pairing and native session safety

The Settings Bluetooth page now offers explicit pairing of a discovered
device. The agent uses BlueZ AgentManager1 and Device1 on one GIO system
D-Bus connection, pins the unique BlueZ bus owner, and matches the actual
unpaired device by Address. Ambiguity across controllers is rejected.

The temporary KeyboardDisplay Agent1 handles PIN, passkey entry/display,
numeric comparison and explicit authorization. Requests from other peers
or for other devices are rejected. No default-agent request, trust flag,
persistent PIN, automatic service authorization or root command is used.
The Pair method has a bounded timeout; its result is verified against
Device1.Paired. The agent is unregistered and any pending prompt dismissed
on completion. Only an authorized independent Labwc login enables the
feature. Preview and native experimental sessions remain read-only for
this operation; previously implemented discovery and paired controls
are separate.

Acceptance requires actual BlueZ pairing (legacy PIN and numeric comparison),
rejection, timeout, adapter removal, BlueZ restart, and stale/spoofed sender
tests. Rust tests cover typed inventory decoding and validation, not a real
radio. References:
https://bluez.readthedocs.io/en/latest/agent-api/
https://bluez.readthedocs.io/en/latest/device-api/

The native SessionLock reducer is not a real ext-session-lock server.
Before exposing native lock, implement Wayland lock surfaces, black
fallback on every output, input isolation, KMS presentation evidence before
locked(), fail-closed client death, secure unlock, VT/hotplug tests.
For screen sharing, implement compositor-scoped capture and consent,
then validate real PipeWire streams and cancellation. The existing nested
preview capture IPC is not a portal screen share. The Start-menu sleep
path now reuses the same verified lock-before-sleep service as Settings;
native power actions must not imply a functioning native lock.
