"""Sub-object selection boundary: constants, chord rule, summary, and Rust delegation.

No `bpy`, no `rhino3dm`. Picking math, occlusion, and selection toggle run in `native/selection_core`.
"""
from __future__ import annotations

try:
    from . import native_selection
except ImportError:
    import native_selection

#: Sub-object kinds, spelled as the reference CAD application's Selection Filter spells the object types
#: they belong to (`commands/selectionfilter.htm`).
SEGMENT = "Segment"
FACE = "Face"
EDGE = "Edge"
VERTEX = "Vertex"

#: Kinds this module and its callers can pick: segments, plus faces, edges, and
#: vertices from the exact topology returned by `bridge.subobject_parts`.
IMPLEMENTED = (SEGMENT, FACE, EDGE, VERTEX)

#: Recognised but NOT pickable yet. Empty now; kept so callers can still ask.
NOT_IMPLEMENTED = ()


def pick_part(faces, edges, vertices, cursor, tolerance, occlude=True,
              depth_slack=1e-3):
    """Which part of ONE solid the cursor picks: ``(kind, id)`` or None.

    Delegates projected triangle depth, priority (Vertex > Edge > Face), and
    shaded occlusion (`depth_slack`) to `native/selection_core`.
    """
    return native_selection.subobject_pick_part(
        faces, edges, vertices, cursor, tolerance,
        occlude=occlude, depth_slack=depth_slack,
    )


def is_subobject_chord(shift=False, ctrl=False):
    """True for the one chord the reference CAD application uses: **Ctrl+Shift**.

    Deliberately strict. Ctrl alone is REMOVE and Shift alone is ADD for whole
    objects, and both meanings are documented, so neither may be borrowed here.
    """
    return bool(shift) and bool(ctrl)


def toggle(current, hit):
    """Ctrl+Shift+click on `hit`, applied to the `current` selection.

    Delegates set toggle and sorting to `native/selection_core`.
    """
    return native_selection.subobject_toggle(current, hit)


def distance_to_polyline(cursor, points):
    """Shortest distance from `cursor` to the 2-D polyline through `points`."""
    return native_selection.subobject_distance_to_polyline(cursor, points)


def nearest(candidates, cursor, tolerance):
    """The sub-object whose drawn pixels pass closest to `cursor`, or None."""
    return native_selection.subobject_nearest(candidates, cursor, tolerance)


def describe(selection):
    """A CAD-style one-line summary of a sub-object selection.

    Grouped by object, because "2 segments of Polyline1" is what a user reads,
    not four opaque tuples.
    """
    if not selection:
        return "no sub-objects selected"
    by_object = {}
    for name, kind, index in selection:
        by_object.setdefault((name, kind), []).append(index)
    parts = []
    for (name, kind), idxs in sorted(by_object.items()):
        noun = kind.lower() + ("s" if len(idxs) != 1 else "")
        parts.append(f"{len(idxs)} {noun} of {name}")
    return ", ".join(parts)
