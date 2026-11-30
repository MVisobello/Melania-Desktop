# Accounts and XDG portals

Accounts uses the system AccountsService object for the current effective UID,
and reads UserName, RealName, AccountType and Locked. Only the display name
can be changed, by explicit request in the authorized independent Labwc login.
No user creation/deletion, password or privilege changes. D-Bus and Polkit
enforce the actual permissions.

The existing staged melania-portals.conf selects GTK by default and wlr for
Screenshot and ScreenCast. The session bootstrap now propagates XDG_DATA_DIRS
alongside its Wayland environment to D-Bus activation and, only in standalone
login, the systemd user activation environment. No global portals.conf is
rewritten. Requires installed xdg-desktop-portal, xdg-desktop-portal-gtk,
xdg-desktop-portal-wlr and functional PipeWire as appropriate.

Settings checks ownership of org.freedesktop.portal.Desktop on the current bus,
and queries version properties of five interfaces without making capture
requests. A version is not proof of working screenshot or PipeWire streaming.
Explicit activation is limited to authorized standalone Labwc; a nested
private bus is not started merely by opening Settings. On Smithay the current
readiness page remains useful but no claim is made of wlr backend compatibility.

Required acceptance: actual authorized display-name change and denied action;
sandboxed file picker; interactive screenshot and screen-share with explicit
user consent; verify cancellation and session cleanup; native Smithay capture
protocol and PipeWire integration separately. No capture is requested by CI
or by this status page. Existing Bluetooth PIN and native secure lock
remain outstanding.

Reference: https://flatpak.github.io/xdg-desktop-portal/docs/portals.conf.html
