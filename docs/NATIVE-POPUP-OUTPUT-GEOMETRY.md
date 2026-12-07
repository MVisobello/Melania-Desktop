# Native XDG popup output geometry

The managed, single-output XDG path now constrains creation, reconfiguration,
buffer admission and parent-driven movement against the retained scene's
actual extent, not the original 1280 × 800 fixture. Popup dimensions come
from the acknowledged XDG geometry. The parent must still be a mapped visible
role. If a parent move takes a mapped menu entirely off the scene, the menu
and its descendants are dismissed before the caller submits that move.
There is no lingering popup at its old coordinates to receive pointer input.

The model can also choose one already-verified logical output for a menu
anchor. At the seam it prefers the anchor's head when the parent overlaps it;
otherwise it uses the visible parent area, with a stable tie break. Constraint
coordinates are parent-local. A desktop-wide bounding rectangle is not a
substitute for a real logical head when heads have different origins or
leave a gap.

The mixed-density direct GPU fixture still does not display XDG popup roles.
This change does not enable that path, make a release claim, or substitute a
geometry test for real two-head popup presentation.
