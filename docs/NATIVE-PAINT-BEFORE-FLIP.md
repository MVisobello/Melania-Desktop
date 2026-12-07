# A render failure cannot submit half of a multi-output scene

The native DRM dispatcher paints and fences every dirty back buffer in an
eligible cohort before scheduling any of its flips. Previously an error
drawing the second output could leave an already submitted flip on the first
output, even though no client callback could be issued. A failed paint now
revokes the epoch before any flip of that cohort is submitted. The dispatcher
keeps ownership of the old fronts for the existing verified rollback.

For a new multi-head cohort that starts quiescent, the dispatcher checks the
kernel topology again after rendering and before the submissions. The per-CRTC
queues still verify each exact original front and retain the existing failure
handling, because a DRM ioctl failure is different from a render failure.
This does not claim that individual EVENT flips constitute a combined atomic
KMS commit or that Melania already recovers from a physical GPU reset.
