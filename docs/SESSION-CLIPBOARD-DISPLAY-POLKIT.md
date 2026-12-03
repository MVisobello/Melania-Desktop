# Session integration: clipboard, monitors and Polkit

This revision shares the Settings and panel frontend between Labwc and
Smithay. Backend capabilities are explicitly gated.

- **Clipboard:** optional configurable panel item, manual capture of offered
  UTF-8 text, maximum 20 entries / 8 KiB per entry, 3-second cancellation,
  deduplication, restore, remove and clear. No persistent or automatic
  history; read may fail if the compositor does not grant selection access.
  A global data-control implementation would require separate compositor
  work and opt-in privacy controls. Clearing history does not clear the
  current clipboard.
- **Displays:** live GDK monitor inventory on both backends. Labwc's
  wlr-output-management path can inspect advertised resolutions, refresh
  rates and scales using wlr-randr 0.3-compatible text output. Dry-run
  checks are read-only. Actual changes to enabled output mode, orientation,
  scale and position are restricted to the authorized standalone Labwc login. A
  worker restores the original mode unless the user confirms within
  50 seconds. The dialog offers Keep and Restore and displays the
  remaining time; closing it or not confirming restores the previous
  resolution and orientation as well as scale and position. Theme changes
  do not use this dialog. The rollback is not crash-proof if the Settings process
  or compositor is killed. No output disable, persistent display
  profile or equivalent Smithay output-management API yet.
- **Polkit:** use one installed, executable, root-owned whitelisted
  authentication agent in the supervised standalone Labwc session, no
  preview agent, no sudo/pkexec wrapping, no credential handling by
  Melania. Avoid duplicate known agents from XDG autostart when a managed
  agent was started. Agent process start is not proof of successful
  registration; test an actual authorized operation and the denied path.

For the Labwc path optional Linux packages include wlr-randr, mate-polkit
(with its executable wrapper), lxqt-policykit or an existing GNOME agent.
The nested preview does not require installing them. Upstream reference:
https://manpages.ubuntu.com/manpages/noble/man1/wlr-randr.1.html

Required acceptance: actual copy/restore from another Wayland client on
both backends, UTF-8 and oversized input; monitor hotplug and valid/invalid
mode tests, timed rollback, and real Polkit authentication. Do not treat
source tests or a green nested preview as proof of physical-device or
standalone-login behavior.
