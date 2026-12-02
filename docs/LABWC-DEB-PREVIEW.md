# Melania Desktop Debian preview (experimental)

The Debian package is a **nested labwc development preview**, not a
certified login session. It targets Ubuntu 26.04 amd64 and compatible
systems only. The build obtains versioned shared-library dependencies
from dpkg-shlibdeps. Linux Mint 27 compatibility still requires a real VM test.

A separate **Mint 22.x / 22.3 Zena amd64** package is built on Ubuntu
24.04 with the pinned GTK4 layer-shell 1.0.4 bridge in Melania's own
private directory. It does not depend on Ubuntu 26.04's
libgtk4-layer-shell0 package or replace any system libraries. Obtain the
artifact named melania-labwc-deb-mint22-zena-amd64 from the dedicated
successful workflow. Actual Mint hardware/VM acceptance is still separate
from CI on Ubuntu 24.04.

Build with the ten labwc binaries (including melania-notifyctl) compiled in target/debug:

    python3 scripts/package-labwc-deb.py --commit "$(git rev-parse HEAD)" --output reports/labwc-deb

Download the CI package and SHA256SUMS from the successful Debian preview
workflow. On a disposable compatible VM, verify the checksum before
installing:

    sha256sum -c SHA256SUMS
    sudo apt install ./melania-desktop-preview_*.deb

Open **Melania Desktop (Preview)** from the application menu or run
melania-desktop-preview in the existing desktop. No Git checkout or
Rust compiler is required. The session runs inside labwc, with private
D-Bus; its read-only assets and stage entries belong to dpkg.

Remove the package:

    sudo apt remove melania-desktop-preview

User preferences are not deleted. The package does not register a
display-manager choice, change the default desktop, start host services
or claim native Rust compositor readiness. The CI package installation
test runs the installed menu launcher on a disposable nested Xvfb/labwc session. It requires real Melania Wayland windows, real XWayland xterm taskbar registration and close, shell recovery, screenshot evidence and clean logout before removal. This is not a graphical login or real hardware compatibility proof. No automatic updates or APT repository
are enabled yet.
