# Protected wake receipt

The protected wake fixture observes a real KMS page flip while the new black framebuffer is still active, then consumes exactly one receipt bound to this sleep epoch and connector. The QMP screenshot must come after that consumption. A modeset, client callback or a screenshot alone cannot act as the receipt.

This test only protects the display after a kernel suspend in the disposable single-output QEMU guest. It never authenticates the user, restores the normal scene, or reopens input. Verify the complete kernel suspend/resume and the all-black scanout independently. Labwc remains the default.
