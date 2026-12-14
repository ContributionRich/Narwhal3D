"""the reference CAD application's object snaps (Osnap). **No `bpy`, no rhino3dm** -- pure, so testable.

Why this module exists
---------------------
Object snaps are what makes CAD drawing *accurate*. From
``user_interface/object_snaps.htm``:

    "The object snaps constrain the marker to an exact location on an object such
    as the end of a line or the center of a circle." ... "When an object snap is
    active, moving the cursor near a specified point on an object causes the
    marker to jump to that point."

Without them every point is wherever the pixel happened to be, so no two pieces
of geometry ever actually meet. Everything else we build on top of picking rests
on this.

The split
---------
The *decision* -- "given these objects, this cursor, these enabled snap modes and
this construction plane, what point should the marker jump to?" -- is pure
geometry on plain tuples, and lives here so every rule is unit-tested without
launching Blender. `bridge.py` (which owns rhino3dm) reduces real geometry to the
neutral :class:`SnapTarget` records this module consumes, and `ui.py` supplies the
cursor and draws the marker.

The snap radius is in PIXELS
----------------------------
``options/modeling_aids.htm``: *"Snap radius ___ pixels -- Sets the object snap
activation area radius in pixels."* A pure module cannot know about pixels, so
callers pass a **world-space** radius they derived from the view scale, and
:data:`DEFAULT_RADIUS_PX` is offered for that conversion. This matters: a snap
radius in world units would grow and shrink as you zoom, which is not what the reference CAD application
does.

What is implemented, and what is honestly not
---------------------------------------------
:data:`PERSISTENT` is the exact list the help gives as able to persist. Of those,
:data:`IMPLEMENTED` are real; :data:`NOT_IMPLEMENTED` are recognised, reported as
unimplemented, and never silently treated as something else.

Two documented facts recorded here because they constrain future work:

* `Perp` and `Tan` are *"not effective for the first point of a command"* -- they
  need a previous point to be perpendicular/tangent **to**, so they can only ever
  work from the second pick onward. That previous point is passed to
  :func:`best_on_screen` as the keyword-only `base`; with no `base` they
  contribute nothing (they are never silently swapped for another snap).
* `Project` *"projects any object snap to the current construction plane"*.

An INFERENCE, flagged as such
-----------------------------
The help says *"As the cursor passes over an object, the appropriate object snap
displays"* but never gives an explicit priority order for when several snaps are
in range. `Near` snaps to *any* point along a curve, so it is almost always the
closest candidate and would drown out `End`/`Mid`/`Cen` entirely if it competed on
distance. We therefore treat `Near` as a **fallback**: it is only used when no
discrete snap is within the radius. That matches how the reference CAD application behaves in practice but
is **not** quoted from the docs -- see :data:`NEAR_IS_FALLBACK`. If it is ever
shown to be wrong, this is the one line to change.
"""
from __future__ import annotations

import math
import numbers

from . import native_selection

# Library absence and native contract faults are refusals, never fallback cues.
_NATIVE_REFUSALS = (native_selection.SelectionCoreUnavailable,
                    native_selection.SelectionCoreFault)

# ---------------------------------------------------------------------------
# the snap modes, named exactly as the reference CAD application's Osnap control names them
# ---------------------------------------------------------------------------

CEN = "Cen"
END = "End"
INT = "Int"
KNOT = "Knot"
MID = "Mid"
NEAR = "Near"
PERP = "Perp"
POINT = "Point"
QUAD = "Quad"
TAN = "Tan"
VERTEX = "Vertex"

#: The snaps the help lists as able to PERSIST, in its own order: "Only Cen, End,
#: Int, Knot, Mid, Near, Perp, Point, Quad, Tan, and Vertex object snaps can
#: persist." (user_interface/object_snaps.htm)
PERSISTENT = (CEN, END, INT, KNOT, MID, NEAR, PERP, POINT, QUAD, TAN, VERTEX)

#: Snaps this module really computes. `Perp`/`Tan` compute only when a previous
#: point (`base`) is supplied -- they contribute nothing on a command's first
#: point (see :data:`NEEDS_PREVIOUS_POINT` and :func:`candidates`), which is
#: exactly what the help requires.
IMPLEMENTED = (CEN, END, INT, KNOT, MID, NEAR, PERP, POINT, QUAD, TAN)

#: Recognised but not computed. Never silently substituted for something else.
#: `Vertex` needs mesh/SubD objects, which we do not have at all yet, so it is
#: honestly reported as not implemented.
NOT_IMPLEMENTED = (VERTEX,)

#: Snaps that cannot work on a command's FIRST point, per the help.
NEEDS_PREVIOUS_POINT = (PERP, TAN)

#: See the module docstring -- this is an inference, not a documented rule.
NEAR_IS_FALLBACK = True

#: the reference CAD application sets this in Options > Modeling Aids and the help does not state the
#: shipped default, so this value is OURS and is labelled as such rather than
#: presented as the reference CAD application's.
DEFAULT_RADIUS_PX = 10.0

#: Which snaps start enabled. The help does not document the reference CAD application's shipped set, so
#: this is our choice: every implemented DISCRETE snap, with `Near` off because it
#: matches anywhere along a curve and is surprising when unrequested.
DEFAULT_ENABLED = (CEN, END, MID, POINT, QUAD)


def is_implemented(mode: str) -> bool:
    """True when `mode` is a snap we actually compute."""
    return mode in IMPLEMENTED


def normalize(mode: str):
    """Accept any capitalisation of a snap name -> its canonical form, or None.

    the reference CAD application's command line is case-insensitive, so `end`, `END` and `End` are the
    same snap.
    """
    if not mode:
        return None
    low = str(mode).strip().lower()
    for name in PERSISTENT:
        if name.lower() == low:
            return name
    return None


# ---------------------------------------------------------------------------
# what the engine needs to know about one object
# ---------------------------------------------------------------------------

class SnapTarget:
    """One object, reduced to the facts the snap engine needs.

    Deliberately neutral: plain tuples, no rhino3dm. `bridge.snap_targets`
    produces these from real geometry, which keeps every rule in here testable
    against hand-built inputs.

    points
        A dense sample of the curve in WORLD coordinates, in order. Used for
        `Near`, for the arc-length midpoint, and for `Quad`.
    vertices
        The curve's END and CORNER points -- endpoints, interior polyline
        vertices, and the seam of a closed curve. This is exactly what `End`
        snaps to: "the end of a curve ... interior vertices of polylines and
        joined curves, the seam point on closed curves".
    knots
        The WORLD locations of a curve's interior NURBS knots -- what `Knot`
        snaps to: "a knot on a curve or surface". A deliberately NEW field, not
        `vertices`: an interior knot is a point along a smooth curve, not a
        corner, so mixing it into `vertices` would make it an `End` snap too.
        Empty (the default) for objects that expose no knots.
    center
        The analytic centre for a circle/arc/ellipse, or the average of the
        corners of a closed planar polyline -- both documented `Cen` cases. None
        when the object has no meaningful centre.
    closed
        Whether the curve closes on itself.
    is_point
        True for a point object, whose single location is what `Point` snaps to.
    curve
        Optional escape hatch: the real rhino3dm curve, or None. When
        present, `Near` solves the EXACT closest point on it
        (`nearest.closest_point_on_curve`) instead of the nearest point on the
        display `points` polyline, which is wrong by a segment's sagitta and
        worsens as you zoom. Defaults to None so callers that provide no curve keep
        taking the polyline path unchanged. This is the one place rhino3dm may be
        reached, and only lazily, so `osnap` remains importable without rhino3dm.
    locked
        Whether this object is locked. A plain bool, the same shape as
        `curve`: the engine excludes locked targets unless `SnapToLocked` is on
        (`best_on_screen(..., snap_to_locked=True)`). MEASURED default is False -- the reference CAD application
        ships a *setting that turns snapping to locked objects ON*
        (options/modeling_aids.htm), which is proof the default is OFF. Populated
        by `bridge.snap_targets` from the object's Mode; hand-built pure tests
        leave it False and so are unaffected.
    """

    __slots__ = ("points", "vertices", "knots", "center", "closed", "is_point",
                 "name", "curve", "locked", "_near")

    def __init__(self, points=(), vertices=(), knots=(), center=None,
                 closed=False, is_point=False, name="", curve=None, locked=False):
        self.points = tuple(tuple(float(c) for c in p) for p in points)
        self.vertices = tuple(tuple(float(c) for c in p) for p in vertices)
        self.knots = tuple(tuple(float(c) for c in p) for p in knots)
        self.center = None if center is None else tuple(float(c) for c in center)
        self.closed = bool(closed)
        self.is_point = bool(is_point)
        self.name = name
        self.curve = curve
        self.locked = bool(locked)
        self._near = None            # `nearest.NearCache` for the exact Near point

    @classmethod
    def from_floats(cls, points, vertices, center=None, closed=False, name="",
                    curve=None, locked=False):
        """The same target, for a caller whose points are ALREADY tuples of three
        Python floats (`bridge.curve_snap_target`): skips the per-coordinate `float()`
        normalization. On hundreds of targets this avoids tens of thousands of
        generator calls and significant pointer-move latency."""
        t = cls.__new__(cls)
        t.points = tuple(points)
        t.vertices = tuple(vertices)
        t.knots = ()
        t.center = center
        t.closed = bool(closed)
        t.is_point = False
        t.name = name
        t.curve = curve
        t.locked = bool(locked)
        t._near = None
        return t

    @classmethod
    def point(cls, location, name=""):
        """A point object -- the `Point` snap's target."""
        return cls(points=(location,), vertices=(location,), is_point=True,
                   name=name)

    def __repr__(self):  # pragma: no cover - debugging aid
        kind = "point" if self.is_point else "curve"
        return (f"SnapTarget({kind}, {len(self.points)} samples, "
                f"{len(self.vertices)} vertices, {len(self.knots)} knots, "
                f"center={self.center}, closed={self.closed}, name={self.name!r})")


class Snap:
    """A candidate the marker could jump to: a world point plus which snap found it."""

    __slots__ = ("point", "mode", "distance", "target")

    def __init__(self, point, mode, distance, target=None):
        self.point = tuple(float(c) for c in point)
        self.mode = mode
        self.distance = float(distance)
        self.target = target

    def __repr__(self):  # pragma: no cover - debugging aid
        return (f"Snap({self.mode}, "
                f"({self.point[0]:.4f}, {self.point[1]:.4f}, {self.point[2]:.4f}), "
                f"d={self.distance:.4f})")

    def __eq__(self, other):
        return (isinstance(other, Snap) and self.mode == other.mode
                and all(abs(a - b) < 1e-9 for a, b in zip(self.point, other.point)))


# ---------------------------------------------------------------------------
# persistent settings -- the Osnap control
# ---------------------------------------------------------------------------

class SnapSettings:
    """The state of the reference CAD application's Osnap control: which snaps are on, and Disable.

    Pure state + the documented rules for reading it, so the "which snaps apply
    right now" question has exactly one answer that tests can pin.
    """

    def __init__(self, enabled=DEFAULT_ENABLED, disabled=False, project=False,
                 radius_px=DEFAULT_RADIUS_PX, snap_to_locked=False):
        self.enabled = set()
        for mode in enabled or ():
            name = normalize(mode)
            if name:
                self.enabled.add(name)
        #: the Osnap control's `Disable` button: "Clicking Disable suspends all
        #: enabled persistent object snaps temporarily."
        self.disabled = bool(disabled)
        #: "The Project checkbox ... projects any object snap to the current
        #: construction plane."
        self.project = bool(project)
        self.radius_px = float(radius_px)
        #: Whether `SnapToLocked` allows object snaps to use locked objects.
        #: MEASURED default is OFF -- the reference CAD application ships a setting "Snap to locked
        #: objects" that turns this ON (options/modeling_aids.htm), and a setting
        #: that enables a behaviour is proof the behaviour is off by default. So
        #: today's engine must EXCLUDE locked targets unless this is set.
        self.snap_to_locked = bool(snap_to_locked)

    def set(self, mode, on=True):
        """Turn one snap on or off. Returns the canonical name, or None if unknown."""
        name = normalize(mode)
        if name is None:
            return None
        if on:
            self.enabled.add(name)
        else:
            self.enabled.discard(name)
        return name

    def toggle(self, mode):
        """Flip one snap. Returns (name, is_now_on) or (None, False)."""
        name = normalize(mode)
        if name is None:
            return None, False
        if name in self.enabled:
            self.enabled.discard(name)
            return name, False
        self.enabled.add(name)
        return name, True

    def only(self, mode):
        """Enable just this snap, disabling the rest.

        The help's right-click behaviour: "Right-click an object snap. The object
        snap is enabled and all the recently enabled object snaps are disabled."
        """
        name = normalize(mode)
        if name is None:
            return None
        self.enabled = {name}
        return name

    def active(self, suspend=False, first_point=False):
        """The snaps that apply to THIS pick, as a sorted tuple.

        `suspend` is the Alt key, whose documented behaviour is to INVERT
        `Disable` rather than simply to turn snaps off: "Press Alt when a command
        prompts to pick a point. When Disable is on, checked object snaps are
        enabled temporarily. When Disable is off, checked object snaps are
        disabled temporarily."

        `first_point` drops `Perp`/`Tan`, which the help says are "not effective
        for the first point of a command".

        Unimplemented snaps are filtered out here, so a caller can never be handed
        a mode this module would silently fail to compute.
        """
        off = self.disabled
        if suspend:
            off = not off           # Alt inverts it, per the help
        if off:
            return ()
        modes = {m for m in self.enabled if is_implemented(m)}
        if first_point:
            modes -= set(NEEDS_PREVIOUS_POINT)
        return tuple(sorted(modes))

    def unimplemented_enabled(self):
        """Enabled snaps we do not compute -- so the UI can say so honestly."""
        return tuple(sorted(m for m in self.enabled if not is_implemented(m)))


# ---------------------------------------------------------------------------
# geometry helpers
# ---------------------------------------------------------------------------

def _dist(a, b):
    return math.dist(a, b)


def nearest_on_polyline(points, cursor):
    """The closest point to `cursor` ON the sampled curve, or None.

    This is the `Near` snap: "Snap onto a curve ... at the cursor location." It
    projects onto each segment rather than just taking the closest sample, so the
    result really lies on the curve instead of on the sampling grid.
    """
    pts = tuple(points or ())
    if not pts:
        return None
    if len(pts) == 1:
        return pts[0]
    best = None
    best_d = math.inf
    for i in range(len(pts) - 1):
        p = _project_on_segment(pts[i], pts[i + 1], cursor)
        d = _dist(p, cursor)
        if d < best_d:
            best_d = d
            best = p
    return best


def _nearest_on_target(target, cursor):
    """The `Near` point on a target: EXACT on the real curve when the target
    carries one, else the nearest point on the display polyline.

    The exact path solves `nearest.closest_point_on_curve`, which is right on the
    true NURBS curve to machine precision -- the polyline answer is off by a
    segment's sagitta and worsens on zoom. `nearest` is imported LAZILY so
    `osnap` still imports without rhino3dm for the hand-built pure tests, which
    carry no curve and therefore take the polyline path exactly as before.
    """
    curve = getattr(target, "curve", None)
    if curve is not None:
        try:
            return _exact_near(target, curve, cursor)
        except Exception:  # noqa: BLE001
            pass  # any trouble -> fall back to the polyline, never silently fail
    return nearest_on_polyline(target.points, cursor)


def _exact_near(target, curve, point):
    """The exact Near point on `curve`: `nearest.near_point` (the search in Rust, on a
    NURBS form cached on the target) or, without the library, the Python
    `closest_point_on_curve`. Both return the same point, bit for bit.

    The cache lives on the target: targets are rebuilt from
    the document whenever an edit invalidates the snap cache, so it never outlives
    the curve it was packed from.
    """
    try:
        from . import nearest
    except ImportError:  # loaded directly, without a package
        import nearest
    cache = getattr(target, "_near", None)
    if cache is None:
        cache = nearest.NearCache(curve)
        try:
            target._near = cache
        except AttributeError:  # a duck-typed target without the slot: no reuse
            pass
    point_on_curve = nearest.near_point(curve, point, cache)
    if point_on_curve is not None:
        return point_on_curve
    return nearest.closest_point_on_curve(curve, point).point


def _project_on_segment(a, b, p):
    """The point on segment a-b closest to p (clamped to the segment)."""
    ax, ay, az = a
    bx, by, bz = b
    dx, dy, dz = bx - ax, by - ay, bz - az
    denom = dx * dx + dy * dy + dz * dz
    if denom <= 0.0:
        return a
    t = ((p[0] - ax) * dx + (p[1] - ay) * dy + (p[2] - az) * dz) / denom
    t = max(0.0, min(1.0, t))
    return (ax + dx * t, ay + dy * t, az + dz * t)


# -- `Perp` and `Tan`: both need the PREVIOUS picked point (`base`) -----------
#
# The help: "Perpendicular (Perp) -- Snap perpendicular to a curve, mesh wire, or
# surface edge" and "Tangent (Tan) -- Snap tangent to a curve", both "not
# effective for the first point of a command". So each is computed relative to
# `base`, the point already picked, and yields nothing when `base` is None.
#
# Both work on `SnapTarget.points` -- the dense ordered world-space sample -- so
# both are NUMERICAL and APPROXIMATE (accuracy scales with sample density), and
# the method is OURS: the help states what the snaps mean, not how to compute
# them off a sample. Each function says what its error depends on.

# -- `Int`: where two curves cross -------------------------------------------

def _int_targets(targets):
    """The targets `Int` intersects: curves with at least one segment."""
    return [t for t in targets or () if not t.is_point and len(t.points) >= 2]


def _native_intersections(curve_targets, tol=1e-6):
    """`Int`'s ``(point, target)`` rows from the required selection_core.

    Rows keep the native order: target pairs, then segment pairs, first-seen
    deduplicated. Each sampled segment pair is tested by its closest points, so a
    crossing is accepted within `tol`. A declined input (non-finite display samples)
    offers no `Int`; there is no Python intersection pipeline to fall back to.
    """
    native = native_selection.intersection_points(
        tuple(target.points for target in curve_targets), tol)
    if native is None:
        return []
    rows = []
    for point, target_index in native:
        if (not isinstance(target_index, numbers.Integral)
                or not 0 <= int(target_index) < len(curve_targets)
                or len(point) != 3
                or not all(math.isfinite(float(value)) for value in point)):
            raise native_selection.SelectionCoreFault("invalid native intersection row")
        rows.append((point, curve_targets[int(target_index)]))
    return rows


def _native_perp_tan(targets, wanted, base):
    """`Perp`/`Tan` points from the required selection_core, one
    ``{PERP: [...], TAN: [...]}`` per target.

    APPROXIMATE and OURS, as the sampled display polyline is: `Perp` keeps feet of
    the perpendicular from `base` strictly inside a sample segment; `Tan` brackets
    sign changes of ``(sample - base) x tangent`` against a stable reference normal
    and refines linearly. A declined input (non-finite samples or base) offers
    neither; there is no Python pipeline to fall back to.
    """
    by_target = [{PERP: [], TAN: []} for _target in targets]
    dynamic = native_selection.perpendicular_tangent_points(
        tuple(target.points for target in targets),
        tuple(target.closed for target in targets), base,
        perp=PERP in wanted, tan=TAN in wanted)
    if dynamic is None:
        return by_target
    for point, target_index, mode in dynamic:
        if (not isinstance(target_index, numbers.Integral)
                or not 0 <= int(target_index) < len(targets)
                or mode not in (PERP, TAN) or mode not in wanted
                or len(point) != 3
                or not all(math.isfinite(float(value)) for value in point)):
            raise native_selection.SelectionCoreFault("invalid native Perp/Tan row")
        by_target[int(target_index)][mode].append(point)
    return by_target


# ---------------------------------------------------------------------------
# Snapping is measured on screen, in pixels
# ---------------------------------------------------------------------------
#
# World-distance snapping fails when target geometry is away from the construction plane.
# In the Top pane, a cursor 2 px from a line end at z=5 or a box corner at z=10 found no snap,
# while Front/Right snapped the same targets. The retired world-space `best` measured
# the WORLD distance from the cursor's point ON THE CPLANE (z=0) to each target, so
# anything above or below the CPlane -- a box's top, a raised curve -- lay 5 or 10
# units "away" and was out of range however close it looked.
#
# the reference CAD application's radius is in PIXELS ("Osnap cursor sensitivity ... in pixels",
# options/modeling_aids.htm), i.e. it is measured where the user is looking: on the
# screen. So the snap distance is the pixel distance between the mouse and each
# candidate's projection. That is also what makes perspective right: a near and a far
# target are judged by how close they LOOK, not by their depth.


def _refine_near(target, point):
    """Refine one coarse display-polyline point on the target's exact curve."""
    curve = getattr(target, "curve", None)
    if curve is not None:
        try:
            return _exact_near(target, curve, point)
        except Exception:  # noqa: BLE001
            pass
    return point


def _scored_rows(indices, distances, world, radius_px):
    """`project_distance_batch`'s survivors as :class:`Snap`, contract-checked.

    `world` holds ``(point, mode, target)`` rows; a malformed answer is a named
    :class:`native_selection.SelectionCoreFault`, never a Python rescore."""
    if len(indices) != len(distances) or len(indices) > len(world):
        raise native_selection.SelectionCoreFault(
            "projected snap-distance survivor lengths differ")
    scored = []
    previous = -1
    for raw_index, raw_distance in zip(indices, distances):
        if not isinstance(raw_index, numbers.Integral):
            raise native_selection.SelectionCoreFault(
                "snap-distance candidate index must be integral")
        index = int(raw_index)
        distance = float(raw_distance)
        if (index <= previous or index >= len(world)
                or not math.isfinite(distance) or not 0.0 <= distance <= radius_px):
            raise native_selection.SelectionCoreFault(
                "projected snap-distance survivor is invalid")
        point, mode, target = world[index]
        scored.append(Snap(point, mode, distance, target))
        previous = index
    return scored


def _project_distances(project_distance_batch, world, mouse, radius_px):
    """Score ``(point, mode, target)`` rows in pixels through the selection core."""
    if not world:
        return []
    if project_distance_batch is None:
        raise native_selection.SelectionCoreUnavailable(
            "screen Osnap requires project_distance_batch (native selection core)")
    answer = project_distance_batch(
        tuple(point for point, _mode, _target in world), mouse, radius_px)
    if answer is None:
        raise native_selection.SelectionCoreUnavailable(
            "native projected snap-distance batch unavailable")
    try:
        indices, distances = answer
    except (TypeError, ValueError):
        raise native_selection.SelectionCoreFault(
            "projected snap-distance batch must be (indices, distances)") from None
    return _scored_rows(indices, distances, world, radius_px)


def _native_dynamic_world(targets, wanted, base):
    """The `Perp`, `Tan` and `Int` candidates from selection_core, as
    ``(point, mode, target)`` rows in a stable order (Perp, then Tan, by target;
    then Int), which is the order an exact distance tie is broken in."""
    world = []
    if base is not None and (PERP in wanted or TAN in wanted):
        by_target = _native_perp_tan(targets, wanted, base)
        for mode in (PERP, TAN):
            if mode in wanted:
                for target, points in zip(targets, by_target):
                    world.extend((point, mode, target) for point in points[mode])
    if INT in wanted:
        curve_targets = _int_targets(targets)
        if len(curve_targets) >= 2:
            world.extend((point, INT, target)
                         for point, target in _native_intersections(curve_targets))
    return world


def _native_dynamic_scored(targets, wanted, base, mouse, radius_px,
                           project_distance_batch):
    """The `Perp`, `Tan` and `Int` snaps within `radius_px`, scored in pixels by
    `project_distance_batch`, all from selection_core."""
    return _project_distances(project_distance_batch,
                              _native_dynamic_world(targets, wanted, base),
                              mouse, radius_px)


def _native_static_rows(discrete_batch, targets, static_wanted, plane, mouse, radius_px):
    """End/Mid/Cen/Quad/Point/Knot survivors from selection_core, as :class:`Snap`."""
    if discrete_batch is None:
        raise native_selection.SelectionCoreUnavailable(
            "screen Osnap requires discrete_batch (native selection core)")
    rows = discrete_batch(targets, static_wanted, plane, mouse, radius_px)
    if rows is None:
        raise native_selection.SelectionCoreUnavailable(
            "native discrete Osnap batch unavailable")
    found = []
    for row in rows:
        try:
            point, target_index, mode, distance = row
            valid = (isinstance(target_index, numbers.Integral)
                     and 0 <= int(target_index) < len(targets)
                     and mode in static_wanted
                     and len(point) == 3
                     and all(math.isfinite(float(value)) for value in point)
                     and math.isfinite(float(distance))
                     and 0.0 <= float(distance) <= radius_px)
        except (TypeError, ValueError):
            valid = False
        if not valid:
            raise native_selection.SelectionCoreFault("invalid native discrete snap row")
        found.append(Snap(point, mode, distance, targets[int(target_index)]))
    return found


def _choose(scored):
    """`Near` as a fallback, then ties broken by :data:`PERSISTENT` order."""
    if not scored:
        return None
    discrete = [s for s in scored if s.mode != NEAR]
    pool = discrete if (discrete and NEAR_IS_FALLBACK) else scored
    order = {name: i for i, name in enumerate(PERSISTENT)}
    return min(pool, key=lambda s: (round(s.distance, 9),
                                    order.get(s.mode, len(order))))


def best_on_screen(targets, cursor, modes, project, radius_px, plane=None, *,
                   base=None, snap_to_locked=False, project_near_batch=None,
                   project_distance_batch=None, discrete_batch=None, mouse=None):
    """The snap the marker should jump to, or None, with distance measured in
    SCREEN PIXELS. See the block comment.

    `project` maps a world point to ``(x, y)`` pixels, or None when it cannot be
    seen; it is used only to place the mouse when no `mouse` is supplied. `mouse`,
    when supplied by the actual input event, is authoritative. This avoids
    reprojecting an ill-conditioned CPlane hit at a perspective horizon.

    Every candidate and every pixel distance comes from the selection core through
    the batch hooks `ui.snap_at` supplies: `discrete_batch` (End, Mid, Cen, Quad,
    Point, Knot), `project_distance_batch` (Perp, Tan, Int and Near scoring) and
    `project_near_batch` (Near). The Python candidate pipeline and its scalar and
    packed projected-pixel scoring are retired (ledger:
    osnap-screen-static-scoring-fallback): a missing hook, or a hook answering
    None, raises :class:`native_selection.SelectionCoreUnavailable`, and malformed
    rows raise :class:`native_selection.SelectionCoreFault`.

    `Near` is a FALLBACK (:data:`NEAR_IS_FALLBACK`), ties break on the mode's order
    in :data:`PERSISTENT`, and locked targets are dropped unless `snap_to_locked`.
    """
    mouse = mouse if mouse is not None else project(cursor) if cursor is not None else None
    if mouse is None:
        return None
    targets = tuple(targets or ())
    if not snap_to_locked:
        targets = tuple(t for t in targets if not getattr(t, "locked", False))
    wanted = tuple(m for m in (modes or ()) if is_implemented(m))
    if not wanted:
        return None
    if radius_px is None or not math.isfinite(float(radius_px)) or radius_px < 0.0:
        raise ValueError("screen Osnap needs a finite non-negative pixel radius")
    radius_px = float(radius_px)
    dynamic_modes = {INT, NEAR, PERP, TAN}
    static_wanted = tuple(mode for mode in wanted if mode not in dynamic_modes)
    found = []
    if static_wanted:
        if plane is None:
            raise ValueError("screen Osnap needs the active construction plane")
        found = _native_static_rows(discrete_batch, targets, static_wanted, plane,
                                    mouse, radius_px)
    if set(wanted) & {INT, PERP, TAN}:
        found += _native_dynamic_scored(targets, wanted, base, mouse, radius_px,
                                        project_distance_batch)
    if found and NEAR_IS_FALLBACK:
        # A discrete snap in reach always wins; Near is not even computed.
        return _choose(found)
    if NEAR in wanted:
        near_targets = [target for target in targets if not target.is_point]
        near_world = []
        if near_targets:
            # Near is measured on screen by the selection core only. The scalar
            # Python twin was retired (ledger: osnap-near-scalar); a caller without
            # the batch, or a batch that fails its contract, is refused by name.
            if project_near_batch is None:
                raise native_selection.SelectionCoreUnavailable(
                    "Near osnap requires project_near_batch (native selection core)")
            coarse = project_near_batch(
                tuple(target.points for target in near_targets), mouse)
            if coarse is None:
                raise native_selection.SelectionCoreUnavailable(
                    "native projected Near batch unavailable")
            coarse = tuple(coarse)
            if len(coarse) != len(near_targets):
                raise native_selection.SelectionCoreFault(
                    "projected Near batch length mismatch")
            for point in coarse:
                if point is not None and (len(point) != 3
                                          or not all(math.isfinite(float(value))
                                                     for value in point)):
                    raise native_selection.SelectionCoreFault(
                        "projected Near points must be finite XYZ")
            for point, target in zip(coarse, near_targets):
                # A coarse chord can be far from a detailed imported curve. Refining
                # toward that chord, rather than the cursor, can miss even a cursor
                # exactly ON the curve. Keep the projected candidate for off-plane
                # views, but also score the Rust-backed exact cursor query.
                if getattr(target, "curve", None) is not None:
                    exact = _nearest_on_target(target, cursor)
                    if exact is not None:
                        near_world.append((exact, NEAR, target))
                if point is not None:
                    near_world.append((_refine_near(target, point), NEAR, target))
        found += _project_distances(project_distance_batch, near_world, mouse, radius_px)
    return _choose(found)


# ---------------------------------------------------------------------------
# Culling by SCREEN RECTANGLE -- the gumball-drag performance fix
# ---------------------------------------------------------------------------
#
# With thousands of objects and snap targets, every mouse move of a Snappy Gumball drag
# can spend over a second in `candidates`, computing every
# mode's points for EVERY target before `best_on_screen` threw away all but the few
# within the pixel radius. A target can only offer a snap within `radius_px` of the
# mouse if its WORLD bounding box projects to within `radius_px` of it, so the caller
# drops the rest first. That is exact, not a heuristic:
#
# * every point any mode can return for a target lies inside the target's world box
#   (samples, vertices, centres, midpoints, quadrants, Near/Perp/Tan points on the
#   curve; an `Int` point lies inside BOTH boxes) -- `bridge.snap_extent` builds the
#   box so this holds, including an arc's centre, which lies OUTSIDE the arc;
# * with every corner in front of the eye (w > 0), the projection of a box is the
#   convex hull of its eight projected corners, so it is inside their 2-D rectangle;
# * a box with a corner at or behind the eye cannot be bounded this way, so it is
#   NEVER culled (`box_screen_rect` returns None).
#
# `RECT_MARGIN_PX` widens the test: `best_on_screen` measures with Blender's
# single-precision projection, these rectangles are computed in double precision.

#: Slack (pixels) added to the radius when culling, so float32-vs-float64 projection
#: noise can never cull a target that is really in range. Only ever makes the cull
#: keep MORE, so it cannot change which snap wins.
RECT_MARGIN_PX = 4.0

#: `box_screen_rect`'s answer for a box ENTIRELY behind the eye. Blender's projection
#: returns None for every point with ``w <= 0`` and `best_on_screen` skips those, so
#: nothing in such a box can ever snap. Large scenes may have thousands of objects
#: behind the camera, so retaining them adds significant cost to every move.
BEHIND_EYE = ()

#: How far below zero (relative to the size of the terms summed) a corner's `w` must
#: be to count as behind the eye -- float32 noise must never cull a visible corner.
_BEHIND_REL = 1e-5


def box_screen_rect(lo, hi, matrix, width, height):
    """The screen rectangle ``(xmin, ymin, xmax, ymax)`` containing the projection of
    the world box `lo`..`hi`, or None when it cannot be bounded.

    `matrix` is the pane's 4x4 perspective matrix as four row tuples, and the mapping
    is exactly `bpy_extras.view3d_utils.location_3d_to_region_2d`'s:
    ``prj = M @ (x, y, z, 1)``; visible only when ``prj.w > 0``; pixel =
    ``half + half * prj / prj.w``. None ("keep this target") when some corner is at
    or behind the eye and some in front: the visible part's image is unbounded.
    `BEHIND_EYE` when every corner is clearly behind it (w is affine, so then every
    point of the box is too, and none of them projects).
    """
    r0, r1, r2, r3 = matrix
    wh = width / 2.0
    hh = height / 2.0
    xmin = ymin = math.inf
    xmax = ymax = -math.inf
    behind = 0
    straddle = False
    for x in (lo[0], hi[0]):
        for y in (lo[1], hi[1]):
            for z in (lo[2], hi[2]):
                w = r3[0] * x + r3[1] * y + r3[2] * z + r3[3]
                if not w > 0.0:
                    scale = (abs(r3[0] * x) + abs(r3[1] * y) + abs(r3[2] * z)
                             + abs(r3[3]))
                    if w < -_BEHIND_REL * scale:
                        behind += 1
                    else:
                        straddle = True     # on the eye plane, within noise
                    continue
                px = wh + wh * ((r0[0] * x + r0[1] * y + r0[2] * z + r0[3]) / w)
                py = hh + hh * ((r1[0] * x + r1[1] * y + r1[2] * z + r1[3]) / w)
                if px < xmin:
                    xmin = px
                if px > xmax:
                    xmax = px
                if py < ymin:
                    ymin = py
                if py > ymax:
                    ymax = py
    if behind == 8:
        return BEHIND_EYE
    if behind or straddle:
        return None
    if not (math.isfinite(xmin) and math.isfinite(xmax)
            and math.isfinite(ymin) and math.isfinite(ymax)):
        return None
    return (xmin, ymin, xmax, ymax)


def rect_reaches(rect, mouse, radius_px, margin=RECT_MARGIN_PX):
    """Can anything inside screen rectangle `rect` lie within `radius_px` of `mouse`?

    True for an unknown rectangle (None) or an unknown radius -- this answers
    "may I skip it", and the only safe answer without facts is "no".
    """
    if rect is None or radius_px is None or mouse is None:
        return True
    if rect == BEHIND_EYE:
        return False
    x0, y0, x1, y1 = rect
    mx, my = mouse
    dx = x0 - mx if mx < x0 else (mx - x1 if mx > x1 else 0.0)
    dy = y0 - my if my < y0 else (my - y1 if my > y1 else 0.0)
    r = float(radius_px) + float(margin)
    return dx * dx + dy * dy <= r * r


def apply_projection(snap, plane, project):
    """`Project`: drop a snap onto the construction plane, per the Osnap control.

    "The Project checkbox on the Osnap control projects any object snap to the
    current construction plane." Returns a new :class:`Snap` (or the original when
    projection is off), never mutating the input.
    """
    if snap is None or not project or plane is None:
        return snap
    u, v, _w = plane.from_world(snap.point)
    return Snap(plane.to_world(u, v, 0.0), snap.mode, snap.distance, snap.target)

