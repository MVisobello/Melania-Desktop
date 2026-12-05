# Independent screen evidence for protected wake

The Debian QEMU bridge test captures the virtual head independently using
the host QMP monitor while the guest is still displaying its protected
buffer. The capture is taken after two kernel acknowledgements and before
the guest can restore its console. The guest waits at the private test
barrier; a capture receipt permits test teardown, not session unlock.

For the Debian bridge artifact verify that the PPM is P6, 1280 × 800,
maximum channel value 255, and exactly 3,072,000 zero-valued RGB bytes.
The QMP log must confirm actual suspend, wake, all-black capture, and
clean teardown. The serial log must include the kernel's ordered deep
sleep receipt and guest exit status. A missing or inactive screen fails
the pixel test even if the guest reports two KMS acknowledgements.

The older Noble graphics run may be invoked manually for comparison.
It is not counted as a graphics pass. The native session remains off by
default, and this one-connector virtual test does not verify physical
outputs, credential-based unlock or resumed applications.
