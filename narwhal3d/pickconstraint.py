"""Pick constraints (distance, angle, Tab direction/circle lock): thin host glue.

All parsing, constraint solving, formatting, and prompt/size-cursor policy live in
Rust (`native/pure_core/src/pickconstraint.rs`). Python retains only the per-prompt
state container and CPlane/command-token glue.
"""
from __future__ import annotations

from . import coords, native_pickconstraint

#: lock states, in the order successive Tab taps step through them
LOCK_NONE = None
LOCK_DIRECTION = "direction"
LOCK_CIRCLE = "circle"

_LOCK_CODES = {LOCK_NONE: 0, LOCK_DIRECTION: 1, LOCK_CIRCLE: 2}


def parse(text):
    """Parse typed constraint text via pure_core: ``(kind, value)`` or None."""
    return native_pickconstraint.parse(text, coords.MODEL_UNIT)


def prompt_eligible(has_cmd, has_pending_option, variable_points, step_index,
                    step_count, step_is_point, has_base, has_token):
    flags = (
        (1 if has_cmd else 0)
        | (2 if has_pending_option else 0)
        | (4 if variable_points else 0)
        | (8 if step_is_point else 0)
        | (16 if has_base else 0)
        | (32 if has_token else 0)
    )
    return native_pickconstraint.prompt_policy(0, flags, step_index, step_count)


def size_cursor_eligible(has_cmd, has_cursor, has_pending_option, has_subcrv,
                         step_index, step_count, step_is_distance):
    flags = (
        (1 if has_cmd else 0)
        | (2 if has_cursor else 0)
        | (4 if has_pending_option else 0)
        | (8 if has_subcrv else 0)
        | (16 if step_is_distance else 0)
    )
    return native_pickconstraint.prompt_policy(1, flags, step_index, step_count)


def size_cursor_axis(origin, axis, value):
    return native_pickconstraint.size_cursor_axis(origin, axis, value)


def size_cursor_radial(base, cursor, plane, value):
    return native_pickconstraint.size_cursor_radial(base, cursor, plane, value)


def toggle_state(current_on):
    return native_pickconstraint.prompt_policy(3, 1 if current_on else 0)


class PickConstraint:
    """Host state container for the constraint armed for ONE point prompt."""

    def __init__(self):
        self.reset()

    def reset(self):
        self._native_solver = None
        self.key = None            # which prompt this was armed for
        self.base = None           # the last picked point (world)
        self.plane = None          # the active CPlane when armed
        self.distance = None       # abs value; see `incremental`
        self.incremental = False
        self.angle = None          # degrees in the CPlane
        self.angle_first = False   # "<a" typed before the distance
        self.lock = LOCK_NONE
        self.lock_dir = None       # unit vector (direction lock)
        self.lock_radius = None    # circle lock

    def active_for(self, key):
        """True while armed for the prompt identified by `key`. Lapses otherwise."""
        if self.key is not None and self.key != key:
            self.reset()
        return self.key is not None and self.is_constraining()

    def is_constraining(self):
        return (self.distance is not None or self.angle is not None
                or self.lock is not LOCK_NONE)

    def _arm(self, key, base, plane):
        if self.key != key:
            self.reset()
        self.key = key
        self.base = tuple(base)
        self.plane = plane

    def set_distance(self, key, base, plane, value):
        """Arm a distance; returns fixed world point when angle was typed first."""
        self._arm(key, base, plane)
        self.distance = abs(float(value))
        self.incremental = value < 0
        if self.angle is not None and self.angle_first and not self.incremental:
            return self.fixed_point()
        return None

    def set_angle(self, key, base, plane, degrees):
        self._arm(key, base, plane)
        self.angle = float(degrees)
        self.angle_first = self.distance is None

    def tab(self, key, base, plane, marker):
        """One Tab tap at `marker`: direction lock -> circle lock -> release."""
        if self.key != key or self.lock is LOCK_NONE:
            self._arm(key, base, plane)
            d = native_pickconstraint.constraint(self, 2, marker)
            if d is None:
                return self.lock
            self.lock, self.lock_dir = LOCK_DIRECTION, d
        elif self.lock == LOCK_DIRECTION:
            r = native_pickconstraint.constraint(self, 3, marker)
            if r is None:
                return self.lock
            self.lock, self.lock_radius = LOCK_CIRCLE, r
        else:
            # OURS: the third tap releases
            self.lock, self.lock_dir, self.lock_radius = LOCK_NONE, None, None
        return self.lock

    def fixed_point(self):
        """The one point the constraints pin down, or None when they leave freedom."""
        if self.distance is None or self.incremental or (self.angle is None and self.lock != LOCK_DIRECTION):
            return None
        return native_pickconstraint.constraint(self, 1)

    def apply(self, cursor):
        """Constrain a world `cursor` point via pure_core."""
        if cursor is None or self.base is None:
            return cursor
        return native_pickconstraint.constraint(self, 0, cursor)

    def describe(self):
        """Short command-line note formatted by pure_core."""
        return native_pickconstraint.describe(
            self.angle is not None, 0.0 if self.angle is None else self.angle,
            self.distance is not None, 0.0 if self.distance is None else self.distance,
            self.incremental, _LOCK_CODES[self.lock],
            0.0 if self.lock_radius is None else self.lock_radius,
        )
