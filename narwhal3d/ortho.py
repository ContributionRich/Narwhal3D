"""Thin native-only Ortho adapter over `pure_core/src/pickconstraint.rs`."""
from __future__ import annotations

import math

from . import native_pickconstraint

#: Default Ortho angle in degrees.
DEFAULT_ANGLE = 90.0


def effective(ortho_on, shift_held):
    """Whether Ortho applies to this pick; Shift temporarily inverts its state."""
    return native_pickconstraint.ortho_effective(ortho_on, shift_held)


def constrain(base, point, plane, angle_deg=DEFAULT_ANGLE):
    """`point` restricted to the nearest multiple of `angle_deg` from `base`, in `plane`."""
    if base is None or point is None or plane is None:
        return point
    try:
        angle_deg = float(angle_deg)
    except (TypeError, ValueError):
        return point
    if not (math.isfinite(angle_deg) and angle_deg > 0.0):
        return point
    return native_pickconstraint.ortho(base, point, plane, angle_deg)
