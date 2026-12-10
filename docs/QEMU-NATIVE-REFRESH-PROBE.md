# Disposable QEMU refresh-rate coverage seam

Test only: stock QEMU 8.2 virtio-vga `xres=1024,yres=768`, one active
Virtual-1, no other mode profile. A signed existing alternate-boot run proved
1024×768@74993 on Virtual-1, not two same-size options on that connector.
QEMU's preferred detailed timing should coexist with the established mode
1024×768@60004. Never infer that from the EDID generator, separate runs or
rounded sysfs modes. The probe must observe the two kernel offers first.

Inside an already booted disposable guest and before submitting any mode
request, run as root:

```sh
MELANIA_QEMU_NATIVE_REFRESH_PROBE=YES_DISPOSABLE_QEMU \
  python3 qemu-native-refresh-probe.py --phase baseline
```

This checks two stable read-only GETCONNECTOR-current, GETENCODER and GETCRTC
snapshots for the exact primary connector. It fails unless both unique rows
are available simultaneously, the original is active on a nonzero framebuffer,
and raw pixel clock/blanking matches the published calculations. It changes no
EDID, mode, DRM master, timers, Wayland attributes or package. If the stock
guest does not expose both rows, stop; that is not a successful preview.
A guest run of this new observation has not yet been performed.

## Follow-on acceptance, not provided by the observation

1. Reuse the stock single-output alternate-boot lane; adopt a separate
   diagnostic flag, never alter the default dissimilar-size candidate and
   never make synthetic mode labels. Instance must reject absent/ambiguous
   candidate before a modeset.
2. Current single-output TEST_ONLY selector explicitly excludes unchanged
   dimensions (`native_gbm_scanout.rs`). Its existing retained live preview
   hardcodes a 1280×800→1024×768 scene, while the two-head alternative also
   excludes same-size secondary selections in `qemu_fixture_modes`.
   Use the existing exact kernel timing option and implement an explicit
   refresh-only retained plan; do not broaden the other profile's conditions.
3. On the exact original DRM route require real TEST_ONLY with unchanged
   original front, then verified DRM event/front/readback before Wayland
   preview publication. Temporary client check must record the originally
   bound output proxy's CURRENT + DONE (same proxy; 1024×768@74993→60004).
   A fresh application frame and KMS callback must both complete on this route.
   Run the probe again with `--phase candidate` on a quiescent verified front.
4. Send no KEEP/REVERT for the first proof. Require decreasing status on one
   generation (initial remaining ≤50,000ms), actual typed 50s expiry and
   exact restored DRM timing/route/front before publishing recovery.
   `--phase restored` then verifies the original timing again independently.
   On the same still-connected original client/proxy require CURRENT + DONE
   for 74993 again and a fresh frame/callback. Replayed stale KEEP must not
   reopen the control state. Compare all three samples' device+connector+
   encoder+CRTC, both offered fingerprints, and actual phase receipts; a
   transient disconnect or replacement connection is a failure.

Useful upstream references: QEMU v8.2.2
[EDID generation](https://github.com/qemu/qemu/blob/v8.2.2/hw/display/edid-generate.c)
and Linux v6.8 [DRM sysfs connector ID](https://github.com/torvalds/linux/blob/v6.8/drivers/gpu/drm/drm_sysfs.c).
