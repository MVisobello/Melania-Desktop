# Aero Glass: current capability and acceptance

Aero, Light and Dark remain separate appearances. Aero uses real client-buffer
alpha and reflective frame gradients; it does not lower whole-window opacity,
so the file list and text stay readable. The saved intensity selects glass
bands for Files (including live intensity changes in already-open Aero windows), Settings and the live panel. High
contrast disables glass. The existing `blur_strength` key is retained for
configuration compatibility; on Labwc it controls translucency only.

The shared frame uses a gradual reflection instead of a hard mid-height break;
stronger bands transmit more of the backdrop and retain local light backing for title text. The paired real GTK backdrop-window test measures transferred colored edges, not merely a different gray tint. Files and Settings share a lighter
body tint, while the taskbar/popup reflection is dark enough for white glyphs.
The approved Start appearance is unchanged. For a full theme or icon change,
reopen Files. High contrast preserves an opaque fallback.

## Backdrop sampling (experimental nested Smithay renderer)

The Mint 22.3 Labwc package has no real background blur. It retains the
translucency fallback, including on VirtualBox. The nested Smithay executable
has a new opt-in GLES texture pass:
`MELANIA_EXPERIMENTAL_AERO_BLUR=1`. Start the **native nested** test session,
not the Labwc launcher, with this flag. The effect samples the composed
scene behind Melania's own top/overlay surfaces, then paints their original
foregrounds. It uses no screenshots or CPU readback; it is bounded to
1920x1080 pixels of output area, skips explicitly requested software
renderers, and falls back on GL errors. The experiment reads Aero preferences
at compositor startup. It does not yet support blur behind arbitrary app
titlebars, native DRM/KMS, rounded mask clipping, or the Labwc backend.

The diagnostic `MELANIA_AERO_BLUR_GPU_PASS_RENDERED=true` only proves a pass
was submitted, not that the resulting pixels are correct. Do not enable by
default until a patterned moving backdrop verifies orientation, locality,
blur radius and crisp foreground text. Test light/dark/high-contrast and
zero-strength paths; test resizing and GPU error fallback. Measure frame
time, idle CPU/GPU, and recovery on hardware and VM. Native KMS requires
separate integration and validation. No fake screenshot blur is used.
