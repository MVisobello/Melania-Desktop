# Native wake: first authenticated KMS presentation

This layer consumes the prepared scene only after the current DRM lease's protected front and authenticated replay admission have been verified. A routed kernel page-flip event and a complete connector/encoder/CRTC/mode/front readback are both required. Neither the submission alone nor client-side pixels complete this boundary.

The diagnostic is restricted to QEMU. It does not activate the ordinary compositor input loop, enable the native login, or qualify physical or multi-monitor suspend/resume. A later integration layer is responsible for submitting the recovered application scene and observing it independently.
