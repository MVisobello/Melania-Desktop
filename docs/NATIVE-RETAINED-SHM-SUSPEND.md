# Retaining Wayland windows through suspend

The single-output QEMU sleep check stages two live Wayland surfaces and their confirmed immutable SHM backing before releasing the old DRM lease. After real kernel S3, it checks that the same roles, layout and pixels are still available, while an independent QMP capture verifies that the output is completely black.

This test only verifies retention and protected wake. It neither draws ordinary pixels nor authenticates a user or resumes input. A separate authenticated guest run is required for restoration; Labwc remains the default.
