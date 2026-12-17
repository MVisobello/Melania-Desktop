# Packaged native XWayland preview

This is an experimental installed-session path. Labwc is still the default, and the normal build does not expose the XWayland preview entry even with all Cargo features. This does not install a session or change the launch environment for desktop apps.

The opt-in build uses the repository's pinned Smithay 0.7.0 staging helper and the explicit `melania_staged_xwayland` Rust configuration together with `installed-session-preview`. See [the opt-in build workflow](../.github/workflows/native-xwayland-opt-in.yml) for the exact commands and the stock-versus-staged checks.

The preview starts only after the installed native desktop is ready. It requires the authenticated non-root native session and uses a private, local-only X authority; it does not export X11 credentials globally. On exit it retires the X11 source and private authority.

The [separate installed QEMU test](https://github.com/MVisobello/Melania-Desktop/actions/runs/50092528996) verified that the original X11 window survives protected S3, accepts an actual QEMU mouse click, and produces a fresh visible frame while Wayland continues to work, before returning to Labwc. It does not certify physical hardware, X11 clipboard or every window-management operation, or the stock Debian/Mint login chooser.
