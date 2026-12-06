# First authenticated frame after system sleep

The replay gate accepts a first ordinary frame only through the DRM
presenter's one-shot receipt. Submission requires an authenticated scene already
handed to the renderer, an unchanged seat/topology scope, and a distinct target
buffer on the exact protected route. A pending DRM event cannot be reused as
the receipt. The presenter waits for the real routed page-flip and reads the
active framebuffer, full mode, connector, encoder and CRTC back while it owns
DRM master. On an error it revokes both the event router and the wake gate.

This is an integration boundary. The caller must own the GPU fence, buffer
lifetime and protected rollback. The black-only QEMU sleep check does not
exercise normal-scene presentation. The follow-up integrated test must use
disposable PAM credentials, compare pixels presented after resume against
the retained scene, check the still-protected state before authentication,
and cleanly restore the console. Native session readiness is unchanged.
