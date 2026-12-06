# Native wake: USB device readiness in QEMU

The isolated suspend fixture resumes its real libinput context only after scoped authentication, a routed DRM presentation of the retained scene, and independent QMP pixel capture. It drains old device events and waits for fresh USB tablet and keyboard signals. The fixture then suspends its scoped input context again before teardown.

This checkpoint proves device readiness, not delivery to a Wayland application or activation of ordinary native input. Those are separate integration steps.
