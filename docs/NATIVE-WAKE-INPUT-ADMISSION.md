# Keeping ordinary input closed across wake

A newly opened seat/DRM lease and protected scanout establish the
graphics and output generation. Neither establishes user identity.
The native sleep gate must not restore ordinary input after a mode
readback, a frame acknowledgement, a duplicate wake event or merely
obtaining a new lease.

Repeating sleep while the session is still protected starts a new
sleep generation. The old display receipts cannot cover any of the
newly active outputs, even if a connector ID is reused. The unit test
repeats sleep with a changed set of outputs to verify that distinction.

A later authenticated transition requires independent credential
verification and a new normal-scene presentation on every active
output before re-enabling ordinary input. This change does not add
that transition or enable the native compositor by default.
